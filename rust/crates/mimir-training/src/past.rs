// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! What the model that a network goes on from already knows.
//!
//! A network starts from what that model learned. Rows it learned from are then
//! not new to the run, though the run itself leaves them out: its score would
//! say too much of other rows, and a benchmark that tests on them would rank it
//! too high. Where that would be so, the run learns from scratch instead.
//!
//! The other kinds learn everything anew each time, and a language model is
//! tuned from one that saw none of the examples.

use mimir_arch::registry::output;
use mimir_arch::Architecture;

use crate::error::{Error, Result};
use crate::frozen::LeftOut;
use crate::holdout::parts_alike;
use crate::jobs::{Job, Jobs};
use crate::load::Source;
use crate::report::Report;
use crate::settings::DatasetKind;

/// What the model a run goes on from knows of the rows that the run is scored
/// and tested on.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Past {
    /// Nothing that matters: models of its kind learn everything anew.
    Anew,
    /// None of them, as far as anyone can tell. There is no such model, someone
    /// uploaded it, or it learned from other examples.
    Unrelated,
    /// None of them: its run kept the same ones aside, the latest by this date
    /// column, or those with the lowest tickets when that is "", and those with
    /// the same value in the other column on one side, if that isn't "".
    Apart(String, String),
    /// Some of them, or nobody can tell.
    Knows,
    /// Some of them, and its own run had gone on from one that knew some of
    /// those it was scored on, or nobody can tell. Its score may then be far
    /// too high, and no other can be measured by it.
    Flattered,
}

impl Past {
    /// What it is for job j, which learns from source without the rows that
    /// benchmarks test on, `left`. `from` is the run that made the model it goes
    /// on from, "" when someone uploaded that, and None when there is none.
    pub fn of(
        jobs: &dyn Jobs,
        j: &Job,
        a: &Architecture,
        source: &Source,
        left: &LeftOut,
        from: Option<&str>,
    ) -> Result<Past> {
        if !goes_on(a, source.kind) {
            return Ok(Past::Anew);
        }
        let Some(from) = from.filter(|id| !id.is_empty()) else {
            return Ok(Past::Unrelated);
        };
        let run = kept(jobs.job(from))?;
        // A new model may start from one of other examples.
        let same = |run: &Job| run.dataset_id == j.dataset_id;
        if j.base_model_id.is_empty() && !run.as_ref().is_some_and(same) {
            return Ok(Past::Unrelated);
        }
        let run = run.unwrap_or_default();
        let made = kept(jobs.report(from))?.unwrap_or_default();

        let all = made.knows_all(&run.settings);
        let aside = j.settings.hold_out > 0.0 && !made.on_training;
        let together = j.settings.keep_together.as_str();
        let by = match aside && !all {
            true if together.is_empty() => source.dated()?,
            _ => String::new(),
        };
        let alike = parts_alike(&made, &by, together);
        let unchecked = run.goes_on_from_a_model() && !made.new_to_it;
        let named = |b: &String| made.benchmarks.contains(b);
        let tested = left.rows > 0 && (unchecked || !left.benchmarks.iter().all(named));
        // What is later than all a model learned from is new to it, whatever
        // that one went on from.
        let later = alike && !by.is_empty() && !all;
        let unsure = unchecked && !later;
        Ok(match tested || aside && (all || !alike || unsure) {
            false => Past::Apart(by, together.to_owned()),
            true if unsure => Past::Flattered,
            true => Past::Knows,
        })
    }

    /// Whether the run has to learn from scratch.
    pub fn knows(&self) -> bool {
        matches!(self, Past::Knows | Past::Flattered)
    }

    /// Whether the run with this report, which went on from the model, was
    /// scored on rows that one knew: a worker from before rows drew tickets
    /// keeps other ones aside.
    pub fn spoilt(&self, made: &Report) -> bool {
        match self {
            Past::Apart(by, together) => !made.on_training && !parts_alike(made, by, together),
            _ => false,
        }
    }
}

/// Whether a model of kind a taught from such examples goes on from what another
/// one learned.
pub fn goes_on(a: &Architecture, kind: DatasetKind) -> bool {
    use DatasetKind::{PhotoTable, Photos, Sounds, Table};
    let anew = a.learned || a.teach || a.from_folders || a.answers == output::WRITTEN;
    !anew && matches!(kind, Table | Photos | PhotoTable | Sounds)
}

/// What is kept of a run, None when it was deleted.
fn kept<T>(found: Result<T>) -> Result<Option<T>> {
    match found {
        Ok(it) => Ok(Some(it)),
        Err(Error::NotFound) => Ok(None),
        Err(e) => Err(e.during("couldn't read how the model to go on from was made")),
    }
}
