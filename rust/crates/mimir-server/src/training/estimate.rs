// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! How long a run would take, what it would cost on a rented GPU and whether
//! it fits the memory here.
//!
//! Each finished run gives a pace: the time it learned for, per example
//! and pass. A new run's guess in a place is the middle pace of the latest
//! runs of the same model type there, times its examples and passes. A
//! place with no run of that type is guessed from a place that has one,
//! scaled by how the two compare on the types both have run (marked
//! rough), or by their hardware; with nothing to compare, it has no guess.

use std::collections::{BTreeMap, HashMap, VecDeque};

use chrono::{DateTime, Utc};
use kakarot::{Ctx, Result};
use mimir_api::mimir::v1 as pb;
use mimir_arch::gpu::learns_on_gpu;
use mimir_arch::Architecture;
use mimir_cluster::gpu;
use mimir_cluster::Status;
use mimir_os::cpus;
use mimir_store as tables;
use mimir_training::foresee;
use mimir_training::group::{share_from, speedup_at, split_share, splittable};
use mimir_training::memory::budget_of;
use mimir_training::narrow::Picked;
use mimir_training::{memory_of, DatasetKind, Settings};
use stormbreaker::driver::postgres::AsyncPgDb;

use super::calls::Training;
use super::foresight::Ahead;
use super::setting::MAX_GROUP_WORKERS;
use crate::asking;
use crate::datasets::service::learners;
use crate::datasets::store as datasets;
use crate::models::ended::Run;
use crate::models::passes::Passes;
use crate::models::service::caller;
use crate::models::store::{self, Timed, JOB_SUCCEEDED};
use crate::workers::gpu::joins_as;
use crate::workers::store::list as list_workers;

/// How many of the latest runs a pace is taken from.
const PACE_RUNS: usize = 10;

/// About how long a rented GPU takes to start and join, in seconds, which
/// is paid for too.
const CLOUD_START: f64 = 4.0 * 60.0;

/// The time a run takes is scaled by cores to this power: a run on 4 cores
/// took 34 s where one on 2 took 48 s (number-boost, 300,000 rows), as
/// reading the table and some steps use one core.
const CORE_SCALING: f64 = 0.5;

/// About how much slower a run is on an arm64 core than on an amd64 one of
/// the same count.
const ARM_SLOWER: f64 = 1.6;

const ARM: &str = "arm64";

/// Between the names of the workers that shared a run, where a run keeps
/// the one it was on.
const TOGETHER: &str = ", ";

/// A finished run, whose speed takes its passes to tell.
struct Done {
    id: String,
    end: Option<DateTime<Utc>>,
    place: String,
    kind: String,
    /// The examples it learned from.
    rows: i64,
    /// From its start to its end, in milliseconds.
    took: Option<i64>,
}

impl Done {
    /// How long it learned for, in milliseconds for each example and pass.
    /// None when it doesn't say.
    fn pace(&self, passes: &Passes) -> Option<f64> {
        let millis = match passes.millis {
            n if n > 0 => n,
            _ => self.took?,
        };
        let told = passes.count > 0 && millis > 0;
        told.then_some(millis as f64 / self.rows as f64 / passes.count as f64)
    }
}

/// The finished runs whose examples were counted, latest first. `rows` has
/// each dataset's examples, by id.
fn finished(mut runs: Vec<Timed>, rows: &HashMap<&str, i64>) -> Vec<Done> {
    runs.sort_by_key(|j| std::cmp::Reverse(j.end_time));
    runs.into_iter()
        .filter(|j| j.status == JOB_SUCCEEDED)
        .filter_map(|j| {
            let n = match j.trained_rows {
                n if n > 0 => n,
                _ => *rows.get(j.dataset_id.as_str())?,
            };
            let from = j.start_time;
            let took = j.end_time.and_then(|end| Some(end - from?));
            (n > 0).then_some(Done {
                id: j.id,
                end: j.end_time,
                place: j.worker,
                kind: j.architecture,
                rows: n,
                took: took.map(|t| t.num_milliseconds()),
            })
        })
        .collect()
}

/// How many passes a run of this type usually makes: the middle number of
/// all of `done`, whose passes `read` gives by id.
async fn usual_passes(
    done: &[Done],
    kind: &str,
    read: impl AsyncFn(&[&Done]) -> Result<HashMap<String, Passes>>,
) -> Result<usize> {
    let of: Vec<&Done> = done.iter().filter(|d| d.kind == kind).collect();
    let passes = read(&of).await?;
    let of = of.iter().filter_map(|d| {
        let passes = passes.get(&d.id)?;
        d.pace(passes).map(|_| passes.count as f64)
    });
    let counts: Vec<f64> = of.collect();
    Ok((median(&counts).round() as usize).max(1))
}

/// The middle one, or between the middle two; 0 for none.
fn median(xs: &[f64]) -> f64 {
    let mut xs = xs.to_vec();
    xs.sort_by(f64::total_cmp);
    let at = |i: usize| xs.get(i).copied().unwrap_or_default();
    match xs.len() {
        0 => 0.0,
        n if n % 2 == 1 => at(n / 2),
        n => (at(n / 2 - 1) + at(n / 2)) / 2.0,
    }
}

/// What a place to learn reported about itself.
#[derive(Clone, Debug, Default, PartialEq)]
struct Machine {
    cpus: i32,
    /// What all it does may take, in bytes; 0 when that isn't known.
    memory: i64,
    /// Such as "amd64" or "arm64".
    chip: String,
}

impl Machine {
    /// What a run there plans with.
    fn place(&self) -> foresee::Place {
        foresee::Place {
            budget: budget_of(self.memory),
            cpus: usize::try_from(self.cpus).unwrap_or(0),
        }
    }
}

/// A pace for a model type in a place.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Guess {
    millis: f64,
    /// How many runs it comes from.
    runs: usize,
    /// It was scaled from another place.
    rough: bool,
    /// By the two places' hardware.
    by_hardware: bool,
}

/// The latest paces of each model type in each place, by place and then
/// type. "" is this server.
#[derive(Debug, Default, PartialEq)]
struct Paces(BTreeMap<String, BTreeMap<String, Vec<f64>>>);

/// Whether a place is a run's split between several workers.
fn is_group(place: &str) -> bool {
    place.contains(TOGETHER)
}

impl Paces {
    /// The paces of `done`, whose passes `read` gives by id: those of the
    /// latest [`PACE_RUNS`] of each type in each place are read, and of the
    /// ones before only as many as those that don't say how fast they were.
    async fn latest(
        done: &[Done],
        read: impl AsyncFn(&[&Done]) -> Result<HashMap<String, Passes>>,
    ) -> Result<Paces> {
        let mut waiting: BTreeMap<(&str, &str), VecDeque<&Done>> = BTreeMap::new();
        for d in done {
            let same = waiting.entry((&d.place, &d.kind)).or_default();
            same.push_back(d);
        }
        let mut t = Paces::default();
        loop {
            let mut next: Vec<&Done> = Vec::new();
            for ((place, kind), runs) in &mut waiting {
                let has = t.at(place, kind).map_or(0, <[f64]>::len);
                let lacks = PACE_RUNS.saturating_sub(has).min(runs.len());
                next.extend(runs.drain(..lacks));
            }
            if next.is_empty() {
                return Ok(t);
            }
            let passes = read(&next).await?;
            for d in next {
                if let Some(pace) = passes.get(&d.id).and_then(|p| d.pace(p)) {
                    let kinds = t.0.entry(d.place.clone()).or_default();
                    kinds.entry(d.kind.clone()).or_default().push(pace);
                }
            }
        }
    }

    fn at(&self, place: &str, kind: &str) -> Option<&[f64]> {
        let xs = self.0.get(place)?.get(kind)?;
        (!xs.is_empty()).then_some(xs)
    }

    /// The places that ran a type on their own, with its paces there.
    fn alone<'a>(&'a self, kind: &'a str) -> impl Iterator<Item = (&'a str, &'a [f64])> {
        let places = self.0.keys().map(String::as_str);
        places
            .filter(|place| !is_group(place))
            .filter_map(move |place| Some((place, self.at(place, kind)?)))
    }

    fn guess(&self, place: &str, kind: &str) -> Option<Guess> {
        if let Some(xs) = self.at(place, kind) {
            return Some(Guess {
                millis: median(xs),
                runs: xs.len(),
                rough: false,
                by_hardware: false,
            });
        }
        // The place with most runs of this type, the first of those with
        // as many, scaled by how this place compares with it on other
        // types.
        let others = self.alone(kind).filter(|(other, _)| *other != place);
        let (best, xs) = others.rev_max()?;
        let here = self.0.get(place)?;
        let ratios: Vec<f64> = here
            .iter()
            .filter(|(other, _)| *other != kind)
            .filter_map(|(other, mine)| Some(median(mine) / median(self.at(best, other)?)))
            .collect();
        (!ratios.is_empty()).then(|| Guess {
            millis: median(xs) * median(&ratios),
            runs: xs.len(),
            rough: true,
            by_hardware: false,
        })
    }

    /// Guesses a type's pace on machine `m`, where it hasn't run, from the
    /// machine with the most runs of it, scaled by their cores and chips.
    fn by_hardware(
        &self,
        machines: &BTreeMap<String, Machine>,
        m: &Machine,
        kind: &str,
    ) -> Option<Guess> {
        if m.cpus <= 0 {
            return None;
        }
        let known = self
            .alone(kind)
            .filter(|(place, _)| machines.get(*place).is_some_and(|from| from.cpus > 0));
        let (place, xs) = known.rev_max()?;
        let from = machines.get(place)?;
        let cores = f64::from(from.cpus) / f64::from(m.cpus);
        let chips = match (m.chip == ARM, from.chip == ARM) {
            (true, false) => ARM_SLOWER,
            (false, true) => 1.0 / ARM_SLOWER,
            _ => 1.0,
        };
        Some(Guess {
            millis: median(xs) * cores.powf(CORE_SCALING) * chips,
            runs: xs.len(),
            rough: true,
            by_hardware: true,
        })
    }

    /// The share of a run's work that divided between the workers in the
    /// team's earlier split runs of `a`, and whether there were any to
    /// measure it from; else the usual figure. A split run is measured
    /// against the slowest of its workers running `a` alone, as the split
    /// waits for its slowest member.
    fn split_share(&self, a: &Architecture) -> (f64, bool) {
        let slowest = |names: &[&str]| {
            let mut slowest: f64 = 0.0;
            for name in names {
                slowest = slowest.max(median(self.at(name, &a.name)?));
            }
            (slowest > 0.0).then_some(slowest)
        };
        let shares: Vec<f64> = self
            .0
            .keys()
            .filter(|place| is_group(place))
            .filter_map(|place| {
                let xs = self.at(place, &a.name)?;
                let names: Vec<&str> = place.split(TOGETHER).collect();
                Some(share_from(slowest(&names)? / median(xs), names.len()))
            })
            .collect();
        match shares.is_empty() {
            true => (split_share(a), false),
            false => (median(&shares), true),
        }
    }
}

/// Picks the place with the most runs, the first of those with as many.
trait MostRuns<'a> {
    fn rev_max(self) -> Option<(&'a str, &'a [f64])>;
}

impl<'a, I: Iterator<Item = (&'a str, &'a [f64])>> MostRuns<'a> for I {
    fn rev_max(self) -> Option<(&'a str, &'a [f64])> {
        self.reduce(|best, next| match next.1.len() > best.1.len() {
            true => next,
            false => best,
        })
    }
}

/// About what an hour costs in US dollars, from a GPU's label such as
/// "L4, 24 GB · about $0.80/h"; 0 when it doesn't say.
fn hourly(label: &str) -> f64 {
    let price = label.split_once('$').and_then(|(_, rest)| {
        let end = rest.find(|c: char| !c.is_ascii_digit() && c != '.')?;
        let (price, unit) = rest.split_at_checked(end)?;
        let per_hour = unit.trim_start().strip_prefix('/')?;
        per_hour.trim_start().starts_with('h').then_some(price)
    });
    price.and_then(|p| p.parse().ok()).unwrap_or_default()
}

/// The rented GPU, as a place to learn.
struct Cloud {
    /// The worker it joins as.
    name: String,
    /// What an hour of one machine costs; 0 when that isn't known.
    price: f64,
    label: String,
}

impl Cloud {
    /// What a run of this long costs, in US dollars and cents.
    fn cost(&self, seconds: f64) -> f64 {
        if self.price <= 0.0 {
            return 0.0;
        }
        let hours = (seconds + CLOUD_START) / 3600.0;
        (hours * self.price * 100.0).round() / 100.0
    }
}

/// Guesses how long a run of `a` takes split between 2 to
/// [`MAX_GROUP_WORKERS`] workers, against one of them. `work` is the run's
/// examples times its passes, and `able` names the connected workers that
/// can take it in a group. Rented machines take part in none: `rented` is
/// the name of the one there is, or "".
///
/// A group waits for its slowest member, so k workers are guessed at the
/// pace of the slowest of the k fastest that have run this type, sped up
/// by the share of the work that divides. With fewer than k of them, the
/// rest are taken to be like the slowest one (rough). With none, the run
/// is guessed from the fastest place that has run this type, as if each
/// worker were like it (rough).
fn splits(
    t: &Paces,
    a: &Architecture,
    work: f64,
    able: &[&str],
    rented: &str,
) -> Vec<pb::SplitEstimate> {
    let paces = able.iter().filter_map(|name| t.guess(name, &a.name));
    let mut known: Vec<f64> = paces.map(|g| g.millis).collect();
    let borrowed = known.is_empty();
    if borrowed {
        // Without a rented GPU this server's own paces ("") don't count: its
        // hardware says little of the workers'.
        let elsewhere = t.alone(&a.name).filter(|(place, _)| *place != rented);
        known.extend(elsewhere.map(|(_, xs)| median(xs)).min_by(f64::total_cmp));
    }
    known.sort_by(f64::total_cmp);
    let (share, measured) = t.split_share(a);
    let seconds = |s: f64| s.ceil() as i64;
    let mut out = Vec::new();

    if let (Some(fastest), Some(slowest)) = (known.first(), known.last()) {
        let alone = fastest * work / 1000.0;
        for k in 2..=MAX_GROUP_WORKERS {
            let pace = known.get(k - 1).unwrap_or(slowest);
            out.push(pb::SplitEstimate {
                r#where: "worker".to_owned(),
                workers: k as i32,
                seconds: seconds(pace * work / 1000.0 / speedup_at(share, k)),
                alone_seconds: seconds(alone),
                connected: i32::try_from(able.len()).unwrap_or(i32::MAX),
                rough: borrowed || k > known.len(),
                measured,
                ..pb::SplitEstimate::default()
            });
        }
    }
    out
}

fn count(n: usize) -> i64 {
    i64::try_from(n).unwrap_or(i64::MAX)
}

/// How the rows are picked that a run learns from, as the API says it.
fn picked(how: Picked) -> &'static str {
    match how {
        Picked::Any => "any",
        Picked::Answers => "answers",
        Picked::Together => "together",
        Picked::Latest => "latest",
        Picked::First => "first",
    }
}

/// What the run that is asked about is set to, as far as the memory it takes
/// follows that.
fn settings(req: &pb::EstimateJobRequest) -> Settings {
    let usual = Settings::defaults_for(DatasetKind::Table);
    Settings {
        balance: req.balance,
        learn_all: req.learn_all,
        also: req.also.join("\n"),
        hold_out: match req.hold_out {
            share if share > 0.0 => share.min(1.0),
            _ => usual.hold_out,
        },
        ..usual
    }
}

/// The processor family in a worker's device, such as "arm64" in
/// "linux/arm64, cuda:0".
fn chip_of(device: &str) -> String {
    let after = device.split_once('/').map_or("", |(_, after)| after);
    after
        .split(',')
        .next()
        .unwrap_or_default()
        .trim()
        .to_owned()
}

/// What Go calls this machine's processor family.
fn chip_here() -> &'static str {
    match std::env::consts::ARCH {
        "x86_64" => "amd64",
        "aarch64" => ARM,
        other => other,
    }
}

/// Where a run could go.
struct Place<'a> {
    /// What its paces are kept under.
    key: &'a str,
    /// "here", "worker" or "cloud".
    kind: &'static str,
    name: &'a str,
}

/// The types for dataset `d` that take the least memory, lightest first and
/// three at most. `takes` says how much a type does, None for those left out.
async fn lightest(
    db: &AsyncPgDb,
    d: &tables::Dataset,
    takes: impl Fn(&Architecture) -> Option<i64>,
) -> Result<Vec<String>> {
    let mut fit = Vec::new();
    for name in learners(d, &datasets::customs(db).await?) {
        let a = asking::kind(db, &name).await?;
        if let Some(need) = a.as_ref().and_then(&takes) {
            fit.push((need, name));
        }
    }
    fit.sort_by_key(|(need, _)| *need);
    Ok(fit.into_iter().take(3).map(|(_, name)| name).collect())
}

/// What to say of a type that learns from photos or sounds when a run `here` has
/// too little memory to teach it, whatever it is given. None when it has enough.
async fn too_little(
    db: &AsyncPgDb,
    d: &tables::Dataset,
    a: &Architecture,
    here: &foresee::Place,
) -> Result<Option<pb::MemoryPlan>> {
    // What is on the disk isn't held in memory.
    let file = memory_of(u64::try_from(d.size_bytes).unwrap_or(0));
    let file = i64::try_from(file).unwrap_or(i64::MAX);
    let least = |a: &Architecture| foresee::least(a, d.labels.len(), file);
    let need = least(a).filter(|&need| here.budget > 0 && need > here.budget);
    let Some(need) = need else { return Ok(None) };
    let like = |a: &Architecture| (a.input.clone(), a.answers.clone(), a.learned);
    let fits = |other: &Architecture| {
        let need = least(other).unwrap_or_default();
        (need <= here.budget && like(other) == like(a)).then_some(need)
    };
    Ok(Some(pb::MemoryPlan {
        need,
        have: here.budget,
        too_little: true,
        fit_all: lightest(db, d, fits).await?,
        ..pb::MemoryPlan::default()
    }))
}

impl Training {
    /// This server and each connected worker, by the names paces use.
    /// `names` has the workers' names, by id.
    fn machines(&self, names: &HashMap<&str, &str>) -> BTreeMap<String, Machine> {
        let here = Machine {
            cpus: i32::try_from(cpus::count()).unwrap_or(i32::MAX),
            memory: self.shared.teacher.memory().limit(),
            chip: chip_here().to_owned(),
        };
        let away = |st: Status| {
            let name = names.get(st.join.worker.id.as_str())?;
            let budget = st.stats.as_ref().map_or(0, |s| s.memory_budget_bytes);
            let machine = Machine {
                cpus: st.hello.cpus,
                memory: match budget > 0 {
                    true => budget,
                    false => st.hello.memory_bytes,
                },
                chip: chip_of(&st.hello.device),
            };
            (!name.is_empty()).then(|| ((*name).to_owned(), machine))
        };
        let pool = self.shared.machines.pool();
        std::iter::once((String::new(), here))
            .chain(pool.statuses().into_iter().filter_map(away))
            .collect()
    }

    /// Says whether a run on table `d` fits the memory a run `here` may use,
    /// what it leaves out if not, and which of the table's other model types
    /// would learn from all of its rows.
    async fn memory_plan(
        &self,
        db: &AsyncPgDb,
        d: &tables::Dataset,
        run: &Ahead<'_>,
        here: &foresee::Place,
    ) -> Result<Option<pb::MemoryPlan>> {
        let Some(foreseen) = run.at(here) else {
            return Ok(None);
        };
        let mut plan = pb::MemoryPlan {
            need: foreseen.need,
            have: here.budget,
            wanted: count(foreseen.wanted),
            made: count(foreseen.made),
            ..pb::MemoryPlan::default()
        };
        let Some(keep) = foreseen.keep else {
            return Ok(Some(plan));
        };
        plan.keep = count(keep);
        plan.picked = picked(foreseen.picked).to_owned();
        plan.split_workers = run.split_to_fit(here).map_or(0, |k| k as i32);
        plan.fit_all = lightest(db, d, |other| run.instead(other, here)).await?;
        Ok(Some(plan))
    }

    pub(super) async fn estimate_job(
        &self,
        ctx: Ctx,
        req: pb::EstimateJobRequest,
    ) -> Result<pb::EstimateJobResponse> {
        let p = caller(&ctx)?;
        let db = self.models.db().await?;
        let d = self.datasets.owned(&db, p, &req.dataset_id).await?;
        let sets = datasets::row_counts(&db, p.team()).await?;
        let rows = sets.iter().map(|(id, n)| (id.as_str(), *n)).collect();
        let done = finished(store::timed(&db, p.team()).await?, &rows);
        let read = async |some: &[&Done]| {
            let runs: Vec<Run<'_>> = some.iter().map(|d| (d.id.as_str(), d.end)).collect();
            self.models.passes(&db, &runs).await
        };
        let t = Paces::latest(&done, read).await?;
        let epochs = match usize::try_from(req.epochs) {
            Ok(n) if n > 0 => n,
            _ => usual_passes(&done, &req.architecture, read).await?,
        };

        let config = self.fleet.rented(&db).await?;
        let workers = list_workers(&db).await?;
        let names: HashMap<&str, &str> = workers
            .iter()
            .map(|w| (w.id.as_str(), w.name.as_str()))
            .collect();
        let first = Some(config.worker_id.as_str()).filter(|id| config.enabled && !id.is_empty());
        let cloud = first.and_then(|id| names.get(id)).map(|name| {
            let machine = gpu::provider(&config.provider).and_then(|p| p.gpu(&config.gpu));
            Cloud {
                name: (*name).to_owned(),
                price: machine.map_or(0.0, |m| hourly(m.label)),
                label: machine.map_or(config.gpu.as_str(), |m| m.label).to_owned(),
            }
        });
        let cloud = cloud.filter(|c| !c.name.is_empty());
        let rented: Vec<&str> = joins_as(&config).collect();

        // Where the run could go: this server, each worker that doesn't
        // only answer, and the rented GPU, for what learns on one.
        let mut places = vec![Place {
            key: "",
            kind: "here",
            name: "",
        }];
        for w in &workers {
            let is_cloud = cloud.as_ref().is_some_and(|c| c.name == w.name);
            let answers_only = w.tasks == "serve";
            if w.name.is_empty() || is_cloud || answers_only || rented.contains(&w.id.as_str()) {
                continue;
            }
            places.push(Place {
                key: &w.name,
                kind: "worker",
                name: &w.name,
            });
        }
        let on_gpu = learns_on_gpu(&req.architecture, false);
        if let Some(c) = cloud.as_ref().filter(|_| on_gpu) {
            places.push(Place {
                key: &c.name,
                kind: "cloud",
                name: &c.label,
            });
        }

        let a = asking::kind(&db, &req.architecture).await?;
        let machines = self.machines(&names);
        let mut out = pb::EstimateJobResponse {
            rows: d.rows,
            ..pb::EstimateJobResponse::default()
        };
        let of = |key: &str| machines.get(key).cloned().unwrap_or_default();
        let here = of("").place();
        let run = match &a {
            Some(a) => {
                let asked: Vec<foresee::Place> =
                    places.iter().map(|place| of(place.key).place()).collect();
                self.ahead(&d, a, settings(&req), &asked).await?
            }
            None => None,
        };
        for place in places {
            let m = of(place.key);
            let g = t
                .guess(place.key, &req.architecture)
                .or_else(|| t.by_hardware(&machines, &m, &req.architecture));
            let Some(g) = g else { continue };
            let there = m.place();
            let keep = run.as_ref().and_then(|run| run.at(&there)?.keep);
            let learned = keep.map_or(d.rows, count);
            let seconds = g.millis * learned as f64 * epochs as f64 / 1000.0;
            let cost = cloud.as_ref().filter(|_| place.kind == "cloud");
            out.estimates.push(pb::JobEstimate {
                r#where: place.kind.to_owned(),
                name: place.name.to_owned(),
                seconds: seconds.ceil() as i64,
                cost_usd: cost.map_or(0.0, |c| c.cost(seconds)),
                runs: g.runs as i32,
                rough: g.rough,
                cpus: m.cpus,
                memory_bytes: there.budget,
                chip: m.chip,
                keep: keep.map_or(0, count),
                by_hardware: g.by_hardware,
            });
        }
        out.estimates.sort_by_key(|e| e.seconds);
        if let Some(a) = &a {
            if splittable(a) {
                let group = self.shared.machines.pool().group_workers(&a.name);
                let own = group.iter().filter(|id| !rented.contains(&id.as_str()));
                let able: Vec<&str> = own
                    .filter_map(|id| names.get(id.as_str()).copied())
                    .filter(|name| !name.is_empty())
                    .collect();
                let work = d.rows as f64 * epochs as f64;
                let rented = cloud.as_ref().map_or("", |c| c.name.as_str());
                out.splits = splits(&t, a, work, &able, rented);
            }
        }
        out.memory = match (&run, &a) {
            (Some(run), _) => self.memory_plan(&db, &d, run, &here).await?,
            (None, Some(a)) => too_little(&db, &d, a, &here).await?,
            (None, None) => None,
        };
        Ok(out)
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::panic)]
mod tests {
    use super::*;

    fn table(of: &[(&str, &str, &[f64])]) -> Paces {
        let mut t = Paces::default();
        for (place, kind, xs) in of {
            let kinds = t.0.entry((*place).to_owned()).or_default();
            kinds.insert((*kind).to_owned(), xs.to_vec());
        }
        t
    }

    fn near(a: f64, b: f64) {
        assert!((a - b).abs() < 1e-9, "{a} isn't {b}");
    }

    /// Six hundred runs of all sorts, and what their histories say: some
    /// failed, some don't say how long they took, or how many examples they
    /// learned from.
    fn runs() -> (Vec<Timed>, HashMap<String, Passes>) {
        let mut seed = 7_u32;
        let mut any = |below: u32| {
            seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            (seed >> 16) % below
        };
        let first = DateTime::from_timestamp(1_700_000_000, 0).unwrap();
        let minute = |n: u32| first + chrono::Duration::minutes(n.into());
        let mut passes = HashMap::new();
        let run = |n: i32| {
            let said = Passes {
                count: any(4) as usize,
                millis: i64::from(any(3) * any(5_000)),
                accuracy: 0.5,
            };
            passes.insert(n.to_string(), said);
            let from = any(10_000);
            Timed {
                id: n.to_string(),
                architecture: ["table-boost", "table-mlp"][any(2) as usize].into(),
                dataset_id: ["counted", "empty", "gone"][any(3) as usize].into(),
                status: if any(5) == 0 { 4 } else { JOB_SUCCEEDED },
                worker: ["", "a", "a, b"][any(3) as usize].into(),
                create_time: first,
                start_time: (any(9) > 0).then_some(minute(from)),
                end_time: (any(9) > 0).then_some(minute(from + any(3))),
                team_id: None,
                trained_rows: i64::from(any(2) * 100),
                study_of: String::new(),
            }
        };
        ((0..600).map(run).collect(), passes)
    }

    #[test]
    fn a_guess_reads_the_latest_runs_and_comes_out_as_if_it_read_all() {
        let (runs, passes) = runs();
        let done = finished(runs, &HashMap::from([("counted", 500), ("empty", 0)]));
        let of = |d: &Done| passes[&d.id];
        let asked = std::cell::Cell::new(0);
        let read = async |some: &[&Done]| -> Result<HashMap<String, Passes>> {
            asked.set(asked.get() + some.len());
            Ok(some.iter().map(|d| (d.id.clone(), of(d))).collect())
        };

        // All of them, one after the other, until there are enough.
        let (mut want, mut needed) = (Paces::default(), 0);
        for d in &done {
            let kinds = want.0.entry(d.place.clone()).or_default();
            let latest = kinds.entry(d.kind.clone()).or_default();
            if latest.len() < PACE_RUNS {
                latest.extend(d.pace(&of(d)));
                needed += 1;
            }
        }
        assert_eq!((want.0.len(), want.0[""].len()), (3, 2));
        let got = kinetio::block_on(Paces::latest(&done, read)).unwrap();
        assert_eq!(got, want);
        assert_eq!(asked.get(), needed);
        assert!(needed < done.len() / 2, "{needed} of {}", done.len());

        for kind in ["table-boost", "table-mlp", "forecast"] {
            let told = |d: &&Done| d.kind == kind && d.pace(&of(d)).is_some();
            let counts = done.iter().filter(told).map(|d| of(d).count as f64);
            let want = median(&counts.collect::<Vec<_>>()).round() as usize;
            let got = kinetio::block_on(usual_passes(&done, kind, read)).unwrap();
            assert_eq!(got, want.max(1), "{kind}");
        }
    }

    #[test]
    fn a_place_is_guessed_from_its_own_runs_first() {
        let t = table(&[
            ("", "table-boost", &[1.0, 3.0, 2.0]),
            ("big", "table-boost", &[1.0]),
        ]);
        let g = t.guess("", "table-boost").unwrap();
        near(g.millis, 2.0);
        assert_eq!((g.runs, g.rough), (3, false));
    }

    #[test]
    fn else_from_the_place_with_most_runs_and_how_they_compare() {
        let t = table(&[
            ("", "table-mlp", &[4.0]),
            ("a", "table-boost", &[1.0, 1.0]),
            ("a", "table-mlp", &[2.0]),
            ("b", "table-boost", &[9.0]),
            ("a, b", "table-boost", &[0.5, 0.5, 0.5]),
        ]);
        let g = t.guess("", "table-boost").unwrap();
        near(g.millis, 2.0);
        assert!(g.rough && !g.by_hardware && g.runs == 2);
        assert_eq!(t.guess("new", "table-boost"), None);
        assert_eq!(t.guess("", "forecast"), None);
    }

    #[test]
    fn or_by_hardware() {
        let t = table(&[("big", "table-boost", &[1.0])]);
        let machine = |cpus, chip: &str| Machine {
            cpus,
            memory: 0,
            chip: chip.into(),
        };
        let machines = BTreeMap::from([("big".to_owned(), machine(16, "amd64"))]);
        let on = |m| t.by_hardware(&machines, &m, "table-boost");
        near(on(machine(4, "amd64")).unwrap().millis, 2.0);
        near(on(machine(4, "arm64")).unwrap().millis, 3.2);
        assert_eq!(on(machine(0, "amd64")), None);
    }

    #[test]
    fn a_split_waits_for_its_slowest_member() {
        let a = mimir_arch::lookup("table-boost").unwrap();
        let t = table(&[("a", "table-boost", &[1.0]), ("b", "table-boost", &[2.0])]);
        let out = splits(&t, a, 1_000_000.0, &["a", "b"], "Rented GPU");
        assert_eq!(out.len(), MAX_GROUP_WORKERS - 1);
        let two = &out[0];
        assert_eq!((two.workers, two.connected, two.rough), (2, 2, false));
        assert_eq!(two.alone_seconds, 1000);
        assert_eq!(two.seconds, (2000.0 / speedup_at(0.94, 2)).ceil() as i64);
        assert!(out[1].rough, "there is no third worker");
    }

    #[test]
    fn earlier_splits_measure_the_share() {
        let a = mimir_arch::lookup("table-boost").unwrap();
        let mut of: Vec<(&str, &str, &[f64])> =
            vec![("a", "table-boost", &[1.0]), ("b", "table-boost", &[2.0])];
        assert_eq!(table(&of).split_share(a), (0.94, false));
        of.push(("a, b", "table-boost", &[1.0]));
        let (share, measured) = table(&of).split_share(a);
        assert!(measured);
        near(share, 1.0);
    }

    #[test]
    fn prices_are_read_from_labels() {
        near(hourly("L4, 24 GB · about $0.80/h"), 0.8);
        near(hourly("4x, about $12 / h"), 12.0);
        near(hourly("ask them"), 0.0);
        near(hourly("$5 a day"), 0.0);
        let cloud = Cloud {
            name: String::new(),
            price: 0.8,
            label: String::new(),
        };
        near(cloud.cost(3360.0), 0.8);
    }

    #[test]
    fn a_worker_says_its_chip() {
        assert_eq!(chip_of("linux/arm64, cuda:0"), "arm64");
        assert_eq!(chip_of("linux/amd64"), "amd64");
        assert_eq!(chip_of("cuda"), "");
    }
}
