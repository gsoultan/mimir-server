// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! Which models learned from rows that a benchmark tests them on.
//!
//! A run leaves out the rows of the benchmarks there are when it begins. A
//! model from before a benchmark was made learned most of its rows with the
//! rest of the table, so it knows answers that others have to work out. It can
//! take the test all the same, but its score is marked, comes after the honest
//! ones and is never called the best. Teaching it again makes it honest.
//!
//! A network went on from the version before, and with it from what that one
//! knew, up to version 0.7.1. Now one learns from scratch where that matters,
//! and its run says so.

use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::io::ErrorKind;
use std::rc::Rc;
use std::sync::LazyLock;

use chrono::{DateTime, Utc};
use kakarot::Result;
use mimir_store as tables;
use mimir_training::frozen::in_common;
use mimir_training::jobs::JobStatus;
use mimir_training::{goes_on, DatasetKind};
use serde_json::Value;
use stormbreaker::driver::postgres::AsyncPgDb;
use stormbreaker::prelude::*;

use super::{family, store};
use crate::auth::internal;
use crate::datasets::cleanup::fixes_of;
use crate::datasets::store as datasets;
use crate::files;
use crate::predict::places::{Place, Places};

/// How many ids one question to the database names.
const AT_ONCE: usize = 1000;

/// How many versions are looked at for them. A model has a few with the same
/// weights at most, when it learned the same rows again.
const MOST_VERSIONS: u64 = 10_000;

/// How many reports are read at a time: one may be a few hundred kilobytes.
const REPORTS: usize = 8;

/// How many runs it is kept of what they left out.
const KEPT: usize = 256;

/// Weights of a model: its id, and their checksum.
pub type Weights = (String, String);

/// The weights a model answers with now.
pub fn live(m: &tables::MlModel) -> Weights {
    (m.id.clone(), m.sha256.clone())
}

/// The weights that were scored.
pub fn scored(s: &tables::BenchmarkScore) -> Weights {
    (s.model_id.clone(), s.weights_sha.clone())
}

/// A run that made weights.
#[derive(Clone, Debug, PartialEq)]
struct Run {
    id: String,
    dataset: String,
    began: DateTime<Utc>,
    ended: Option<DateTime<Utc>>,
    /// The model it went on from, whose weights may hold what that one learned.
    from: Option<String>,
}

impl Run {
    /// The benchmarks this run says it left out, which must hold for what it
    /// went on from as well.
    fn left_out(&self, report: &Value) -> Vec<String> {
        if self.from.is_some() && report["new_to_it"] != true {
            return Vec::new();
        }
        family::named(report)
    }
}

/// Where weights are from.
#[derive(Clone, Debug, PartialEq)]
enum Origin {
    /// A file somebody uploaded: nobody knows what it learned from.
    Upload,
    /// A run that was deleted since, and when its weights were kept.
    Gone(DateTime<Utc>),
    Run(Run),
}

/// Whether weights learned from some of a benchmark's rows.
#[derive(Debug, PartialEq)]
enum Verdict<'a> {
    No,
    Yes,
    /// Unless this run says that it left them out.
    Unless(&'a Run),
}

/// What the origin of weights says of a benchmark. `family` are the datasets
/// that may hold rows of the one it was made from, that one among them.
fn verdict<'a>(b: &tables::Benchmark, from: &'a Origin, family: &HashSet<String>) -> Verdict<'a> {
    let made = b.create_time;
    match from {
        Origin::Upload => Verdict::No,
        // The date is all there is to go by.
        Origin::Gone(kept) if *kept < made => Verdict::Yes,
        Origin::Gone(_) => Verdict::No,
        Origin::Run(r) if !family.contains(&r.dataset) => Verdict::No,
        Origin::Run(r) if since(r, b) && r.from.is_none() => Verdict::No,
        Origin::Run(r) if r.ended.is_some_and(|ended| ended < made) => Verdict::Yes,
        // It was reading its rows about then, went on from what another model
        // knew, or learned from a copy of the table, whose runs didn't always
        // leave a test's rows out.
        Origin::Run(r) => Verdict::Unless(r),
    }
}

/// Whether a run read the benchmark's table once the benchmark was there.
fn since(r: &Run, b: &tables::Benchmark) -> bool {
    r.dataset == b.dataset_id && r.began >= b.create_time
}

/// What finished runs left out, by run. It never changes, as a run keeps its
/// report before it ends, and a report is large, so each is read once: a page
/// with scores asks again every second or two while one is being worked out.
#[derive(Clone, Default)]
pub struct LeftOut(Rc<RefCell<HashMap<String, Rc<[String]>>>>);

impl LeftOut {
    /// The benchmarks that each of these runs left out.
    async fn of<'r>(
        &self,
        db: &AsyncPgDb,
        runs: impl IntoIterator<Item = &'r Run>,
    ) -> Result<HashMap<String, Rc<[String]>>> {
        type J = tables::TrainingJob;
        let (mut out, mut unread) = (HashMap::new(), HashMap::new());
        for r in runs {
            if let Some(known) = self.0.borrow().get(&r.id) {
                out.insert(r.id.clone(), known.clone());
            } else {
                unread.insert(r.id.clone(), r);
            }
        }
        let ids: Vec<String> = unread.keys().cloned().collect();
        for ids in ids.chunks(REPORTS) {
            let read = J::query()
                .filter(J::ID.is_in(ids.iter().cloned()))
                .project_async(db, (J::ID, J::REPORT))
                .await
                .map_err(|e| internal("what runs left out", e))?;
            for (id, report) in read {
                let Some(run) = unread.get(&id) else { continue };
                let named: Rc<[String]> = run.left_out(&report).into();
                if run.ended.is_some() {
                    self.keep(&id, &named);
                }
                out.insert(id, named);
            }
        }
        Ok(out)
    }

    fn keep(&self, run: &str, named: &Rc<[String]>) {
        let mut kept = self.0.borrow_mut();
        if kept.len() >= KEPT {
            kept.clear();
        }
        kept.insert(run.to_owned(), named.clone());
    }
}

/// Tells which weights learned from the rows of benchmarks, during one call.
pub struct Judge<'a> {
    db: &'a AsyncPgDb,
    /// The data folder.
    data: &'a str,
    left_out: &'a LeftOut,
    origins: HashMap<Weights, Origin>,
    /// The datasets that may hold rows of another, by that one.
    families: HashMap<String, Rc<HashSet<String>>>,
}

impl<'a> Judge<'a> {
    pub fn new(db: &'a AsyncPgDb, data: &'a str, left_out: &'a LeftOut) -> Judge<'a> {
        Judge {
            db,
            data,
            left_out,
            origins: HashMap::new(),
            families: HashMap::new(),
        }
    }

    /// Those of some weights that learned from rows of benchmark `b`.
    pub async fn learned(
        &mut self,
        b: &tables::Benchmark,
        of: impl IntoIterator<Item = Weights>,
    ) -> Result<HashSet<Weights>> {
        let of: Vec<Weights> = of.into_iter().collect();
        self.look_up(&of).await?;
        let family = self.family(b, &of).await?;
        let (mut out, mut unless) = (HashSet::new(), Vec::new());
        for w in of {
            match self.origins.get(&w).map(|from| verdict(b, from, &family)) {
                Some(Verdict::Yes) => {
                    out.insert(w);
                }
                Some(Verdict::Unless(run)) => unless.push((w, run)),
                Some(Verdict::No) | None => {}
            }
        }
        let asked = unless.iter().map(|(_, run)| *run);
        let left_out = self.left_out.of(self.db, asked).await?;
        unless.retain(|(_, run)| !left_out.get(&run.id).is_some_and(|l| l.contains(&b.id)));
        // No run told up to version 0.7.1. What went on from a model that only
        // ever learned since then is honest too.
        let from = |run: &'_ Run| run.from.clone().filter(|_| since(run, b));
        let bases = unless.iter().filter_map(|(_, run)| from(run));
        let older = older(self.db, bases.collect(), b.create_time).await?;
        for (w, run) in unless {
            if from(run).is_none_or(|m| older.contains(&m)) {
                out.insert(w);
            }
        }
        if !out.is_empty() && has_own_rows(self.db, self.data, b).await? {
            out.clear();
        }
        Ok(out)
    }

    /// Finds out where weights are from, of those it doesn't know yet.
    async fn look_up(&mut self, of: &[Weights]) -> Result<()> {
        let new = of.iter().filter(|w| !self.origins.contains_key(*w));
        let new: HashSet<&Weights> = new.collect();
        let new: Vec<&Weights> = new.into_iter().collect();
        for some in new.chunks(AT_ONCE) {
            let made = made_by(self.db, some).await?;
            let runs = runs(self.db, made.values().map(|(run, _)| run)).await?;
            let origin = |(run, kept): (String, DateTime<Utc>)| match runs.get(&run) {
                Some(run) => Origin::Run(run.clone()),
                None if run.is_empty() => Origin::Upload,
                None => Origin::Gone(kept),
            };
            let found = made.into_iter().map(|(w, made)| (w, origin(made)));
            self.origins.extend(found);
        }
        Ok(())
    }

    /// The datasets that may hold rows of the one a benchmark was made from.
    /// While all of these weights learned from that one, it isn't asked for
    /// others.
    async fn family(
        &mut self,
        b: &tables::Benchmark,
        of: &[Weights],
    ) -> Result<Rc<HashSet<String>>> {
        let elsewhere = |w| {
            let from = self.origins.get(w);
            matches!(from, Some(Origin::Run(r)) if r.dataset != b.dataset_id)
        };
        let Some(team) = b.team_id.as_deref().filter(|_| of.iter().any(elsewhere)) else {
            return Ok(Rc::new(HashSet::from([b.dataset_id.clone()])));
        };
        if let Some(known) = self.families.get(&b.dataset_id) {
            return Ok(known.clone());
        }
        let found = Rc::new(family::of(self.db, team, &b.dataset_id).await?);
        self.families.insert(b.dataset_id.clone(), found.clone());
        Ok(found)
    }
}

/// Whether model `m` would get an honest score by learning the same examples,
/// the rows of `dataset`, once more: it learned from rows of a benchmark there,
/// and the next run leaves those out. Not when its newest run did so already,
/// and did worse than the version that answers.
pub async fn would_be_honest(
    db: &AsyncPgDb,
    data: &str,
    m: &tables::MlModel,
    dataset: &str,
) -> Result<bool> {
    type J = tables::TrainingJob;
    let tests = store::of_dataset(db, dataset).await?;
    if tests.is_empty() {
        return Ok(false);
    }
    let newest = J::query()
        .filter(J::MODEL_ID.eq(m.id.clone()))
        .filter(J::STATUS.eq(JobStatus::Succeeded as i32))
        .order_by(J::CREATE_TIME.desc())
        .limit(1)
        .pluck_async(db, J::REPORT)
        .await
        .map_err(|e| internal("what a model left out", e))?;
    let left_out = newest.first().map(family::named).unwrap_or_default();
    let known = LeftOut::default();
    let mut judge = Judge::new(db, data, &known);
    for b in tests.iter().filter(|b| !left_out.contains(&b.id)) {
        if !judge.learned(b, [live(m)]).await?.is_empty() {
            return Ok(true);
        }
    }
    Ok(false)
}

/// The runs that made some weights, "" for those somebody uploaded, and when
/// each was kept. Weights that no version of their model has any more are
/// taken for those it answers with now, and those of a model that is gone are
/// left out.
async fn made_by(
    db: &AsyncPgDb,
    of: &[&Weights],
) -> Result<HashMap<Weights, (String, DateTime<Utc>)>> {
    type V = tables::ModelVersion;
    type M = tables::MlModel;
    let failed = |e| internal("what made a model", e);
    let models = || of.iter().map(|w| w.0.clone());
    let versions = V::query()
        .filter(V::MODEL_ID.is_in(models()))
        .filter(V::SHA256.is_in(of.iter().map(|w| w.1.clone())))
        .order_by(V::NUMBER.desc())
        .limit(MOST_VERSIONS)
        .project_async(db, (V::MODEL_ID, V::SHA256, V::JOB_ID, V::CREATE_TIME))
        .await
        .map_err(failed)?;
    // Of versions with the same weights the newest counts: it shows that they
    // come out the same without the rows it left out.
    let mut out = HashMap::new();
    for (model, sha, run, kept) in versions {
        out.entry((model, sha)).or_insert((run, kept));
    }
    let live = M::query()
        .filter(M::ID.is_in(models()))
        .project_async(db, (M::ID, M::JOB_ID, M::CREATE_TIME))
        .await
        .map_err(failed)?;
    let live: HashMap<_, _> = live
        .into_iter()
        .map(|(model, run, made)| (model, (run, made)))
        .collect();
    for w in of {
        if let Some(made) = live.get(&w.0) {
            out.entry((*w).clone()).or_insert_with(|| made.clone());
        }
    }
    Ok(out)
}

/// What is known of some runs, by id.
async fn runs(db: &AsyncPgDb, of: impl Iterator<Item = &String>) -> Result<HashMap<String, Run>> {
    type J = tables::TrainingJob;
    let failed = |e| internal("runs of models", e);
    let of: HashSet<&String> = of.filter(|run| !run.is_empty()).collect();
    let of: Vec<String> = of.into_iter().cloned().collect();
    let when = (J::START_TIME, J::CREATE_TIME, J::END_TIME);
    let found = J::query()
        .filter(J::ID.is_in(of.clone()))
        .project_async(db, (J::ID, J::DATASET_ID, when.0, when.1, when.2))
        .await
        .map_err(failed)?;
    let none = String::new;
    let went_on = J::query()
        .filter(J::ID.is_in(of))
        .filter(J::FRESH.eq(false))
        .filter(J::BASE_MODEL_ID.ne(none()).or(J::START_FROM.ne(none())))
        .project_async(
            db,
            (J::ID, J::ARCHITECTURE, J::BASE_MODEL_ID, J::START_FROM),
        )
        .await
        .map_err(failed)?;
    let mut from: HashMap<String, String> = went_on
        .into_iter()
        .filter(|(_, kind, ..)| {
            let kind = mimir_arch::lookup(kind);
            // One of somebody's own making is a network.
            kind.is_none_or(|a| goes_on(a, DatasetKind::Table))
        })
        .map(|(id, _, base, start)| match base.is_empty() {
            true => (id, start),
            false => (id, base),
        })
        .collect();
    let run = |(id, dataset, started, asked, ended): (String, _, Option<_>, _, _)| {
        let run = Run {
            id: id.clone(),
            dataset,
            began: started.unwrap_or(asked),
            ended,
            from: from.remove(&id),
        };
        (id, run)
    };
    Ok(found.into_iter().map(run).collect())
}

/// Those of some models that had a run before this, or went on from one that
/// may have had.
async fn older(
    db: &AsyncPgDb,
    models: HashSet<String>,
    than: DateTime<Utc>,
) -> Result<HashSet<String>> {
    type J = tables::TrainingJob;
    if models.is_empty() {
        return Ok(HashSet::new());
    }
    let another = J::START_FROM.ne(String::new());
    let found = J::query()
        .filter(J::MODEL_ID.is_in(models))
        .filter(J::CREATE_TIME.lt(than).or(another))
        .count_by_async(db, J::MODEL_ID)
        .await
        .map_err(|e| internal("runs of models", e))?;
    Ok(found.into_iter().map(|(model, _)| model).collect())
}

/// Lets one benchmark's table be looked through at a time, as it is held whole
/// for that and nobody's older benchmarks have been looked into after an
/// update. Each is looked into once and for good, so the wait for this ends.
static LOOKING: LazyLock<Places> = LazyLock::new(|| Places::new(1));

/// Whether a benchmark tests on rows of its own, which its table never had.
/// For one from before this was written down, it is found out once and kept.
async fn has_own_rows(db: &AsyncPgDb, data: &str, b: &tables::Benchmark) -> Result<bool> {
    if let Some(known) = store::own_rows(db, &b.id).await? {
        return Ok(known);
    }
    let turn = LOOKING.take().await;
    // Whoever had the turn before may have asked the same.
    if let Some(known) = store::own_rows(db, &b.id).await? {
        return Ok(known);
    }
    let (own, _turn) = shares_none(db, data, b, turn).await?;
    store::keep_own_rows(db, &b.id, own).await?;
    Ok(own)
}

/// Whether a benchmark's table has none of its rows, and is as it was when the
/// benchmark was made: one that changed since says nothing. The turn goes
/// along with the work, so that it is held when the caller has left.
async fn shares_none(
    db: &AsyncPgDb,
    data: &str,
    b: &tables::Benchmark,
    turn: Place,
) -> Result<(bool, Place)> {
    let Some(d) = datasets::get(db, &b.dataset_id).await? else {
        return Ok((false, turn));
    };
    if d.refresh_time.is_some_and(|t| t > b.create_time) {
        return Ok((false, turn));
    }
    let rows = files::read(store::path(data, &b.id)).await;
    let (table, rows) = match (files::dataset(data, &d.id).await, rows) {
        (Ok(table), Ok(rows)) => (table, rows),
        (Err(e), _) | (_, Err(e)) if e.kind() == ErrorKind::NotFound => return Ok((false, turn)),
        (Err(e), _) | (_, Err(e)) => return Err(internal("read a benchmark's table", e)),
    };
    let fixes = fixes_of(&d.fixes);
    let look = move || (in_common(&table, &[rows], &fixes), turn);
    let (shared, turn) = files::aside(look).await;
    Ok((shared.is_ok_and(|rows| rows == 0), turn))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(second: i64) -> DateTime<Utc> {
        DateTime::<Utc>::UNIX_EPOCH + chrono::Duration::seconds(second)
    }

    #[test]
    fn weights_are_judged_by_the_run_they_are_from() {
        let b = tables::Benchmark {
            id: "b".into(),
            create_time: at(100),
            name: "June".into(),
            team_id: None,
            description: String::new(),
            dataset_id: "table".into(),
            target: "y".into(),
            kind: "class".into(),
            rows: 1,
            created_by: String::new(),
        };
        let family = HashSet::from(["table".to_owned(), "copy".to_owned()]);
        let says = |from: Origin| match verdict(&b, &from, &family) {
            Verdict::No => "no",
            Verdict::Yes => "yes",
            Verdict::Unless(_) => "unless",
        };
        assert_eq!(says(Origin::Upload), "no");
        assert_eq!(says(Origin::Gone(at(99))), "yes");
        assert_eq!(says(Origin::Gone(at(100))), "no");
        for (dataset, began, ended, said, went_on) in [
            ("another", 1, Some(2), "no", "no"),
            ("table", 1, Some(99), "yes", "yes"),
            // It may have read its rows before the benchmark was there, or
            // after.
            ("table", 99, Some(100), "unless", "unless"),
            ("table", 99, None, "unless", "unless"),
            ("table", 100, Some(200), "no", "unless"),
            ("copy", 1, Some(99), "yes", "yes"),
            ("copy", 100, Some(200), "unless", "unless"),
        ] {
            for (from, said) in [(None, said), (Some("model".to_owned()), went_on)] {
                let case = format!("{dataset} {began} {ended:?} {from:?}");
                let run = Run {
                    id: "run".into(),
                    dataset: dataset.into(),
                    began: at(began),
                    ended: ended.map(at),
                    from,
                };
                assert_eq!(says(Origin::Run(run)), said, "{case}");
            }
        }
    }

    #[test]
    fn what_runs_left_out_is_kept_of_so_many() {
        let known = LeftOut::default();
        let named: Rc<[String]> = ["b".to_owned()].into();
        for i in 0..KEPT + 1 {
            known.keep(&i.to_string(), &named);
            assert!(known.0.borrow().len() <= KEPT);
        }
        assert!(known.0.borrow().contains_key(&KEPT.to_string()));
    }
}
