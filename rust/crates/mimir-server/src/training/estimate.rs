// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! How long a run would take, what it would cost on a rented GPU and
//! whether it fits the memory here: Go's `EstimateJob`
//! (internal/api/estimate.go).
//!
//! Each finished run gives a pace: the time it learned for, per example
//! and pass. A new run's guess in a place is the middle pace of the latest
//! runs of the same model type there, times its examples and passes. A
//! place with no run of that type is guessed from a place that has one,
//! scaled by how the two compare on the types both have run (marked
//! rough), or by their hardware; with nothing to compare, it has no guess.

use std::collections::{BTreeMap, HashMap};

use kakarot::{Ctx, Result};
use mimir_api::mimir::v1 as pb;
use mimir_arch::Architecture;
use mimir_cluster::gpu::{self, MAX_MACHINES};
use mimir_cluster::Status;
use mimir_store as tables;
use mimir_training::group::{share_from, speedup_at, split_share, splittable};
use mimir_training::memory::{need_memory, rows_for, BUDGET_SHARE};
use mimir_training::Epoch;
use stormbreaker::driver::postgres::AsyncPgDb;

use super::calls::Training;
use super::rows::read;
use super::setting::MAX_GROUP_WORKERS;
use crate::asking;
use crate::datasets::archs::TABLE;
use crate::datasets::sample::memory;
use crate::datasets::service::learners;
use crate::datasets::store as datasets;
use crate::models::service::caller;
use crate::models::store::{self, JOB_SUCCEEDED};
use crate::workers::gpu::joins_as;
use crate::workers::store::list as list_workers;

/// How many of the latest runs a pace is taken from.
const PACE_RUNS: usize = 10;

/// About how long a rented GPU takes to start and join, in seconds, which
/// is paid for too.
const CLOUD_START: f64 = 4.0 * 60.0;

/// The fewest rows a run is narrowed to. Go's `MinRows`.
const MIN_ROWS: usize = 10;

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

/// One finished run's speed.
struct Pace {
    place: String,
    kind: String,
    /// Per example and pass.
    millis: f64,
    epochs: usize,
}

/// The speeds of finished runs, latest first. `rows` has each dataset's
/// examples, by id.
fn paces(mut jobs: Vec<tables::TrainingJob>, rows: &HashMap<&str, i64>) -> Vec<Pace> {
    jobs.sort_by(|a, b| b.end_time.cmp(&a.end_time));
    jobs.into_iter()
        .filter(|j| j.status == JOB_SUCCEEDED && j.study_of.is_empty())
        .filter_map(|j| {
            let n = match j.trained_rows {
                n if n > 0 => n,
                _ => *rows.get(j.dataset_id.as_str())?,
            };
            let history: Vec<Epoch> = read(j.history);
            let mut millis: i64 = history.iter().map(|e| e.millis).sum();
            if millis <= 0 {
                millis = (j.end_time? - j.start_time?).num_milliseconds();
            }
            let epochs = history.len();
            (n > 0 && epochs > 0 && millis > 0).then(|| Pace {
                millis: millis as f64 / n as f64 / epochs as f64,
                place: j.worker,
                kind: j.architecture,
                epochs,
            })
        })
        .collect()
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
    /// What a run there may use, in bytes.
    memory: i64,
    /// Such as "amd64" or "arm64".
    chip: String,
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
#[derive(Default)]
struct Paces(BTreeMap<String, BTreeMap<String, Vec<f64>>>);

/// Whether a place is a run's split between several workers.
fn is_group(place: &str) -> bool {
    place.contains(TOGETHER)
}

impl Paces {
    fn of(all: &[Pace]) -> Paces {
        let mut t = Paces::default();
        for p in all {
            let kinds = t.0.entry(p.place.clone()).or_default();
            let latest = kinds.entry(p.kind.clone()).or_default();
            if latest.len() < PACE_RUNS {
                latest.push(p.millis);
            }
        }
        t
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
    /// What `machines` cost for a run of this long, in US dollars and
    /// cents.
    fn cost(&self, machines: usize, seconds: f64) -> f64 {
        if self.price <= 0.0 {
            return 0.0;
        }
        let hours = (seconds + CLOUD_START) / 3600.0;
        (machines as f64 * hours * self.price * 100.0).round() / 100.0
    }
}

/// Guesses how long a run of `a` takes split between 2 to
/// [`MAX_GROUP_WORKERS`] workers, and as many rented machines, against one
/// of them. `work` is the run's examples times its passes, and `able`
/// names the connected workers that can take it in a group.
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
    cloud: Option<&Cloud>,
) -> Vec<pb::SplitEstimate> {
    let paces = able.iter().filter_map(|name| t.guess(name, &a.name));
    let mut known: Vec<f64> = paces.map(|g| g.millis).collect();
    let borrowed = known.is_empty();
    if borrowed {
        // Without a rented GPU this server's own paces ("") don't count, as
        // in Go: its hardware says little of the workers'.
        let rented = cloud.map_or("", |c| c.name.as_str());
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
    let Some((cloud, g)) = cloud.and_then(|c| Some((c, t.guess(&c.name, &a.name)?))) else {
        return out;
    };
    let alone = g.millis * work / 1000.0;
    for k in 2..=MAX_MACHINES as usize {
        let split = alone / speedup_at(share, k);
        out.push(pb::SplitEstimate {
            r#where: "cloud".to_owned(),
            workers: k as i32,
            measured,
            seconds: seconds(split),
            alone_seconds: seconds(alone),
            cost_usd: cloud.cost(k, split),
            alone_cost_usd: cloud.cost(1, alone),
            rough: g.rough,
            ..pb::SplitEstimate::default()
        });
    }
    out
}

/// How many rows of a table a run of `a` learns from when all of them
/// would take more than `have` bytes.
fn narrowed(a: &Architecture, rows: usize, width: usize, have: i64) -> i64 {
    rows_for(a, width, have).min(rows).max(MIN_ROWS) as i64
}

/// The fewest workers, 2 to [`MAX_GROUP_WORKERS`], that learn from all the
/// rows of a table when a run is split between them and each may use
/// `have` bytes: each holds its share of the rows. 0 when it can't be
/// split or that many would not be enough.
fn split_to_fit(a: &Architecture, rows: usize, width: usize, have: i64) -> i32 {
    if !splittable(a) || rows == 0 {
        return 0;
    }
    let fits = |k: &usize| need_memory(a, rows.div_ceil(*k), width) <= have;
    let fewest = (2..=MAX_GROUP_WORKERS).find(fits);
    fewest.map_or(0, |k| k as i32)
}

/// What of a machine's memory a run may use.
fn budget(memory: i64) -> i64 {
    (memory as f64 * BUDGET_SHARE) as i64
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

impl Training {
    /// What this server may use to learn with, in bytes.
    fn memory_here(&self) -> i64 {
        match self.shared.teacher.memory().limit() {
            n if n > 0 => n,
            _ => memory(),
        }
    }

    /// This server and each connected worker, by the names paces use.
    /// `names` has the workers' names, by id.
    fn machines(&self, names: &HashMap<&str, &str>) -> BTreeMap<String, Machine> {
        let cpus = std::thread::available_parallelism().map_or(1, |n| n.get());
        let here = Machine {
            cpus: i32::try_from(cpus).unwrap_or(i32::MAX),
            memory: self.memory_here(),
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

    /// Says whether a run of `a` on table `d` fits the memory a run here
    /// may use, how many rows it would learn from if not, and which of the
    /// table's other model types would learn from them all.
    async fn memory_plan(
        &self,
        db: &AsyncPgDb,
        d: &tables::Dataset,
        a: &Architecture,
    ) -> Result<Option<pb::MemoryPlan>> {
        let rows = usize::try_from(d.rows).unwrap_or(0);
        if d.kind != TABLE || rows == 0 {
            return Ok(None);
        }
        let (width, have) = (d.features.len(), budget(self.memory_here()));
        let mut plan = pb::MemoryPlan {
            need: need_memory(a, rows, width),
            have,
            ..pb::MemoryPlan::default()
        };
        if have <= 0 || plan.need <= have {
            return Ok(Some(plan));
        }
        plan.keep = narrowed(a, rows, width, have);
        plan.split_workers = split_to_fit(a, rows, width, have);
        let mut fit = Vec::new();
        for other in learners(d, &datasets::customs(db).await?) {
            let Some(o) = asking::kind(db, &other).await? else {
                continue;
            };
            let need = need_memory(&o, rows, width);
            if o.name != a.name && o.answers == a.answers && need <= have {
                fit.push((need, other));
            }
        }
        fit.sort_by_key(|(need, _)| *need);
        plan.fit_all = fit.into_iter().take(3).map(|(_, name)| name).collect();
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
        let sets = datasets::list(&db, p.team()).await?;
        let rows = sets.iter().map(|d| (d.id.as_str(), d.rows)).collect();
        let done = paces(store::jobs(&db, p.team()).await?, &rows);
        let t = Paces::of(&done);
        let epochs = match usize::try_from(req.epochs) {
            Ok(n) if n > 0 => n,
            _ => {
                let of = done.iter().filter(|p| p.kind == req.architecture);
                let usual: Vec<f64> = of.map(|p| p.epochs as f64).collect();
                (median(&usual).round() as usize).max(1)
            }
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
        // only answer, and the rented machines, guessed as one GPU.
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
        if let Some(c) = &cloud {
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
        for place in places {
            let m = machines.get(place.key).cloned().unwrap_or_default();
            let g = t
                .guess(place.key, &req.architecture)
                .or_else(|| t.by_hardware(&machines, &m, &req.architecture));
            let Some(g) = g else { continue };
            let have = budget(m.memory);
            let all = usize::try_from(d.rows).unwrap_or(0);
            let table = a
                .as_ref()
                .filter(|_| d.kind == TABLE && all > 0 && m.memory > 0);
            let keep = table
                .filter(|a| need_memory(a, all, d.features.len()) > have)
                .map_or(0, |a| narrowed(a, all, d.features.len(), have));
            let learned = if keep > 0 { keep } else { d.rows };
            let seconds = g.millis * learned as f64 * epochs as f64 / 1000.0;
            let cost = cloud.as_ref().filter(|_| place.kind == "cloud");
            out.estimates.push(pb::JobEstimate {
                r#where: place.kind.to_owned(),
                name: place.name.to_owned(),
                seconds: seconds.ceil() as i64,
                cost_usd: cost.map_or(0.0, |c| c.cost(1, seconds)),
                runs: g.runs as i32,
                rough: g.rough,
                cpus: m.cpus,
                memory_bytes: have,
                chip: m.chip,
                keep,
                by_hardware: g.by_hardware,
                ..pb::JobEstimate::default()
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
                out.splits = splits(&t, a, work, &able, cloud.as_ref());
            }
            out.memory = self.memory_plan(&db, &d, a).await?;
        }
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
        let cloud = Cloud {
            name: "Rented GPU".into(),
            price: 0.8,
            label: String::new(),
        };
        let out = splits(&t, a, 1_000_000.0, &["a", "b"], Some(&cloud));
        assert_eq!(
            out.len(),
            MAX_GROUP_WORKERS - 1,
            "the rented one has no pace"
        );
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
        near(cloud.cost(2, 3360.0), 1.6);
    }

    #[test]
    fn a_big_table_is_split_until_it_fits() {
        let a = mimir_arch::lookup("table-boost").unwrap();
        let (rows, width) = (1_000_000, 10);
        let all = need_memory(a, rows, width);
        assert_eq!(split_to_fit(a, rows, width, all - 1), 2);
        assert_eq!(split_to_fit(a, rows, width, 1), 0);
        assert!(narrowed(a, rows, width, all / 2) < rows as i64);
        assert_eq!(narrowed(a, rows, width, 1), MIN_ROWS as i64);
    }

    #[test]
    fn a_worker_says_its_chip() {
        assert_eq!(chip_of("linux/arm64, cuda:0"), "arm64");
        assert_eq!(chip_of("linux/amd64"), "amd64");
        assert_eq!(chip_of("cuda"), "");
    }
}
