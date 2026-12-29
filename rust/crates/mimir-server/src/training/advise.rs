// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! Which kind of model suits a table: Go's `AdviseKind` and `QuickTest`
//! (internal/api/advise.go), over the rules and the test in
//! [`mimir_training`].

use std::collections::{HashMap, VecDeque};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use kakarot::{Ctx, Result};
use mimir_api::mimir::v1 as pb;
use mimir_store as tables;
use mimir_training::advise::{profile_of, quick_test, QuickResult};
use mimir_training::recommend::{recommend, Advice, Goal, Reason};
use mimir_training::{Follow, Source};

use super::calls::Training;
use super::datasets::{dataset_of, source};
use super::threads;
use crate::auth::internal;
use crate::datasets::archs::TABLE;
use crate::datasets::service::learners;
use crate::datasets::store as datasets;
use crate::files;
use crate::models::service::{caller, invalid};

/// How many quick tests are kept; past it the oldest go first.
const MOST_TESTS: usize = 200;

/// The table kinds by the size of the model they make and how fast it
/// answers, smallest first.
const SMALL_FIRST: [&str; 6] = ["linear", "bayes", "svm", "boost", "forest", "knn"];

/// How close to the best a smaller kind has to come to be picked for its
/// size, and a number's R² to count as close.
const NEAR: f64 = 0.02;

/// What a quick test was of: a dataset whose rows change gets a new one.
#[derive(Clone, PartialEq, Eq, Hash)]
struct Tested {
    dataset: String,
    number: bool,
    rows: i64,
    /// When the rows were read again last.
    read: Option<i64>,
}

impl Tested {
    fn of(d: &tables::Dataset, number: bool) -> Tested {
        let read = d.refresh_time.and_then(|t| t.timestamp_nanos_opt());
        Tested {
            dataset: d.id.clone(),
            number,
            rows: d.rows,
            read,
        }
    }
}

/// Each dataset's quick test, so going back and forth while teaching
/// doesn't run it again.
#[derive(Default)]
pub struct Tests(Mutex<Found>);

#[derive(Default)]
struct Found {
    results: HashMap<Tested, Arc<QuickResult>>,
    order: VecDeque<Tested>,
}

impl Tests {
    fn found(&self) -> MutexGuard<'_, Found> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn get(&self, of: &Tested) -> Option<Arc<QuickResult>> {
        self.found().results.get(of).cloned()
    }

    fn keep(&self, of: Tested, r: Arc<QuickResult>) {
        let mut found = self.found();
        if found.results.insert(of.clone(), r).is_none() {
            found.order.push_back(of);
        }
        while found.order.len() > MOST_TESTS {
            if let Some(oldest) = found.order.pop_front() {
                found.results.remove(&oldest);
            }
        }
    }
}

/// Work that is stopped when whoever waits for it goes away.
#[derive(Clone, Default)]
struct Wanted(Arc<AtomicBool>);

impl Follow for Wanted {
    fn stopped(&self) -> bool {
        self.0.load(Ordering::Relaxed)
    }
}

/// Says so when it is dropped.
struct Leaves(Wanted);

impl Drop for Leaves {
    fn drop(&mut self) {
        self.0 .0.store(true, Ordering::Relaxed);
    }
}

impl Training {
    /// One of the team's tables. Go's `tableSource`.
    async fn table(&self, ctx: &Ctx, id: &str) -> Result<tables::Dataset> {
        let p = caller(ctx)?;
        let db = self.models.db().await?;
        let d = self.datasets.owned(&db, p, id).await?;
        if d.kind != TABLE {
            return Err(invalid(&format!(
                "A recommendation is made for tables; {} isn't one.",
                d.name
            )));
        }
        Ok(d)
    }

    /// Does `work` on a table's rows, off the cores.
    async fn with_rows<T: Send + 'static>(
        &self,
        d: &tables::Dataset,
        work: impl FnOnce(&Source) -> mimir_training::Result<T> + Send + 'static,
    ) -> Result<T> {
        let (data, d) = (self.shared.data.clone(), dataset_of(d.clone()));
        let done = files::aside(move || {
            let rows = source(&data, &d).map_err(|e| internal("read a dataset", e))?;
            work(&rows).map_err(|e| match e {
                e @ mimir_training::Error::Table(_) => invalid(&e.to_string()),
                e => internal("look at a table", e),
            })
        });
        done.await
    }

    pub(super) async fn advise_kind(
        &self,
        ctx: Ctx,
        req: pb::AdviseKindRequest,
    ) -> Result<pb::AdviseKindResponse> {
        let (d, number) = (self.table(&ctx, &req.dataset_id).await?, req.number);
        let profile = self
            .with_rows(&d, move |rows| profile_of(rows, number))
            .await?;
        let goal = Goal::of(&req.goal).unwrap_or_default();
        let mut kinds = recommend(&profile, goal);
        let test = self.tests().get(&Tested::of(&d, number));
        if let Some(test) = &test {
            kinds = settle(kinds, test, goal);
        }
        let customs = datasets::customs(&self.models.db().await?).await?;
        let able = learners(&d, &customs);
        kinds.retain(|k| able.contains(&k.arch));
        Ok(pb::AdviseKindResponse {
            profile: Some(pb::TableProfile {
                rows: count(profile.rows),
                inputs: small(profile.inputs),
                categories: small(profile.categories),
                texts: small(profile.texts),
                numbers: small(profile.numbers),
                empty: profile.empty,
                number: profile.number,
                labels: small(profile.labels),
                rare: profile.rare,
                rare_label: profile.rare_label,
                gives_away: profile.gives_away,
                dated: profile.dated,
                ..pb::TableProfile::default()
            }),
            kinds: kinds.into_iter().map(advice_proto).collect(),
            test: test.as_deref().map(test_proto),
            ..pb::AdviseKindResponse::default()
        })
    }

    pub(super) async fn quick_test(
        &self,
        ctx: Ctx,
        req: pb::QuickTestRequest,
    ) -> Result<pb::QuickTestResponse> {
        let (d, number) = (self.table(&ctx, &req.dataset_id).await?, req.number);
        let of = Tested::of(&d, number);
        let answer = |r: &QuickResult| pb::QuickTestResponse {
            test: Some(test_proto(r)),
            ..pb::QuickTestResponse::default()
        };
        if let Some(r) = self.tests().get(&of) {
            return Ok(answer(&r));
        }
        let wanted = Wanted::default();
        let _leaves = Leaves(wanted.clone());
        let tried = self.with_rows(&d, move |rows| {
            looma::with_max_threads(threads(), || quick_test(rows, number, &wanted))
        });
        let r = Arc::new(tried.await?);
        self.tests().keep(of, r.clone());
        Ok(answer(&r))
    }

    fn tests(&self) -> &Tests {
        self.shared.teacher.tests()
    }
}

/// Lets a quick test overrule the rules: the kind that did best is
/// recommended, unless it was too close to call, when the rules' pick
/// stays if it was among the closest. For a small model, the smallest kind
/// near the best wins; for one that explains itself, the linear one stays
/// and says what it costs.
fn settle(mut kinds: Vec<Advice>, t: &QuickResult, goal: Goal) -> Vec<Advice> {
    let (Some(first), Some(best)) = (kinds.first(), t.tries.first()) else {
        return kinds;
    };
    if best.failed {
        return kinds;
    }
    let score = |family: &str| {
        let tried = t.tries.iter().filter(|q| !q.failed);
        tried.clone().find(|q| q.family == family).map(|q| q.plain)
    };
    let why = |code: &'static str, share: f64, name: &str| {
        Some(Reason {
            code,
            share,
            name: name.to_owned(),
            ..Reason::default()
        })
    };
    let (pick, why) = match goal {
        Goal::Explain => match score("linear") {
            Some(v) if best.family != "linear" => {
                (first.family, why("test_cost", best.plain - v, best.family))
            }
            _ => (first.family, None),
        },
        Goal::Small => {
            let near = |f: &&str| score(f).is_some_and(|v| best.plain - v <= NEAR);
            match SMALL_FIRST.into_iter().find(near) {
                Some(f) => {
                    let cost = best.plain - score(f).unwrap_or(best.plain);
                    (f, why("test_small", cost, ""))
                }
                None => (first.family, None),
            }
        }
        Goal::Best => match score(first.family) {
            _ if best.family == first.family => (first.family, why("test_best", best.plain, "")),
            Some(v) if t.close && best.plain - v < close_gap(t) => {
                (first.family, why("test_close", 0.0, best.family))
            }
            _ => (best.family, why("test_best", best.plain, "")),
        },
    };
    let Some(at) = kinds.iter().position(|k| k.family == pick) else {
        return kinds;
    };
    let mut picked = kinds.remove(at);
    if let Some(why) = why {
        picked.reasons.insert(0, why);
    }
    kinds.insert(0, picked);
    kinds
}

/// How far below the best a kind may score and still count as too close to
/// call.
fn close_gap(t: &QuickResult) -> f64 {
    match t.tries.first() {
        Some(best) if !t.number => best.plain - best.low,
        _ => NEAR,
    }
}

fn count(n: usize) -> i64 {
    i64::try_from(n).unwrap_or(i64::MAX)
}

fn small(n: usize) -> i32 {
    i32::try_from(n).unwrap_or(i32::MAX)
}

fn advice_proto(k: Advice) -> pb::KindAdvice {
    let reasons = |rs: Vec<Reason>| {
        rs.into_iter()
            .map(|r| pb::KindReason {
                code: r.code.to_owned(),
                n: count(r.n),
                of: count(r.of),
                share: r.share,
                name: r.name,
                ..pb::KindReason::default()
            })
            .collect()
    };
    pb::KindAdvice {
        architecture: k.arch,
        family: k.family.to_owned(),
        reasons: reasons(k.reasons),
        warnings: reasons(k.warnings),
        poor: k.poor,
        ..pb::KindAdvice::default()
    }
}

fn test_proto(r: &QuickResult) -> pb::QuickTestResult {
    let tries = r.tries.iter().map(|q| pb::QuickTry {
        family: q.family.to_owned(),
        architecture: q.arch.clone(),
        plain: q.plain,
        low: q.low,
        high: q.high,
        millis: q.millis,
        failed: q.failed,
        ..pb::QuickTry::default()
    });
    pb::QuickTestResult {
        rows: count(r.rows),
        of: count(r.of),
        number: r.number,
        baseline: r.baseline,
        baseline_label: r.baseline_label.clone(),
        tries: tries.collect(),
        close: r.close,
        ..pb::QuickTestResult::default()
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::panic)]
mod tests {
    use super::*;
    use mimir_training::advise::QuickTry;

    fn kinds() -> Vec<Advice> {
        let of = ["boost", "forest", "linear", "svm", "knn", "bayes"];
        of.map(|family| Advice {
            arch: format!("table-{family}"),
            family,
            ..Advice::default()
        })
        .into()
    }

    fn tried(scores: &[(&'static str, f64)], close: bool) -> QuickResult {
        QuickResult {
            tries: scores
                .iter()
                .map(|&(family, plain)| QuickTry {
                    family,
                    plain,
                    low: plain - 0.05,
                    high: plain + 0.05,
                    ..QuickTry::default()
                })
                .collect(),
            close,
            ..QuickResult::default()
        }
    }

    fn first(goal: Goal, t: &QuickResult) -> (&'static str, &'static str) {
        let all = settle(kinds(), t, goal);
        assert_eq!(all.len(), 6);
        let k = all.first().unwrap();
        (k.family, k.reasons.first().map_or("", |r| r.code))
    }

    #[test]
    fn a_test_overrules_the_rules_unless_it_is_close() {
        let clear = tried(&[("svm", 0.9), ("boost", 0.7)], false);
        assert_eq!(first(Goal::Best, &clear), ("svm", "test_best"));
        let close = tried(&[("svm", 0.9), ("boost", 0.88)], true);
        assert_eq!(first(Goal::Best, &close), ("boost", "test_close"));
        let same = tried(&[("boost", 0.9), ("svm", 0.7)], false);
        assert_eq!(first(Goal::Best, &same), ("boost", "test_best"));
    }

    #[test]
    fn a_small_model_is_the_smallest_near_the_best() {
        let t = tried(&[("forest", 0.9), ("svm", 0.89), ("linear", 0.8)], true);
        assert_eq!(first(Goal::Small, &t), ("svm", "test_small"));
    }

    #[test]
    fn one_that_explains_itself_says_what_that_costs() {
        let t = tried(&[("forest", 0.9), ("linear", 0.8)], false);
        assert_eq!(first(Goal::Explain, &t), ("boost", "test_cost"));
        let mut failed = tried(&[("forest", 0.0)], false);
        failed.tries[0].failed = true;
        assert_eq!(first(Goal::Explain, &failed), ("boost", ""));
    }

    #[test]
    fn the_oldest_tests_go_first() {
        let tests = Tests::default();
        let of = |n: usize| Tested {
            dataset: n.to_string(),
            number: false,
            rows: 1,
            read: None,
        };
        for n in 0..=MOST_TESTS {
            tests.keep(of(n), Arc::default());
        }
        assert!(tests.get(&of(0)).is_none());
        assert!(tests.get(&of(1)).is_some() && tests.get(&of(MOST_TESTS)).is_some());
    }
}
