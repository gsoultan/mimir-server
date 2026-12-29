// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! Fetching a dataset's rows again, from its query or its bucket, checked the
//! way an upload is, and when a job that keeps learning has enough new ones
//! for its next pass.

use std::time::Duration;

use mimir_data::schema::Column;
use mimir_data::table::Described;
use mimir_data::{cleanup, table, tidy};

use crate::error::{Error, Result};
use crate::jobs::{Dataset, Datasets, Job, Origin};
use crate::load::hints;

/// The largest file a table is read from.
pub const MAX_TABLE_BYTES: usize = 64 << 20;

/// How long a claimed keep-learning pass is left to this server while its
/// rows are fetched. One that never gets queued, because the server
/// stopped, is due again after it.
pub const CLAIM_LEASE: Duration = Duration::from_secs(60 * 60);

/// How soon a pass that was short of memory looks again.
pub const MEMORY_RETRY: Duration = Duration::from_secs(5 * 60);

/// How many datasets are fetched at a time: each fetch holds its rows in
/// memory.
pub const REFRESHES_AT_ONCE: usize = 2;

/// Fetches d's rows again and stores them. They are checked the same way
/// an upload is, so a broken query leaves the old rows in place. A dataset
/// someone uploaded stays as it is.
pub fn refresh(datasets: &dyn Datasets, d: Dataset) -> Result<Dataset> {
    if d.origin == Origin::Upload {
        return Ok(d);
    }
    let (b, sample) = datasets.fetch(&d, &d)?;
    let mut rows = Rows::read(&b, &d)?;
    let raw = std::mem::take(&mut rows.raw);
    let clean = std::mem::take(&mut rows.clean);
    let d = Dataset {
        sample,
        ..rows.describe(d)
    };
    datasets.keep_raw(&d, &raw)?;
    datasets.replace(d, &clean)
}

/// Reads d's rows from another query, or another path in its bucket, and
/// stores them as a new dataset with this name and d's connection, answer
/// column and column kinds. d is left as it is, for the models and runs
/// that learned from it. The rows are checked and cleaned as d's are, so a
/// query without the answer column stores nothing.
pub fn requery(datasets: &dyn Datasets, d: &Dataset, query: &str, name: &str) -> Result<Dataset> {
    let new = Dataset {
        name: name.to_owned(),
        kind: d.kind,
        team_id: d.team_id.clone(),
        columns: d.columns.clone(),
        target: d.target.clone(),
        origin: d.origin,
        query: query.to_owned(),
        ..Dataset::default()
    };
    let (b, sample) = datasets.fetch(&new, d)?;
    let mut rows = Rows::read(&b, d)?;
    let raw = std::mem::take(&mut rows.raw);
    let clean = std::mem::take(&mut rows.clean);
    let new = Dataset {
        sample,
        ..rows.describe(new)
    };
    let new = datasets.create(new, d, &clean)?;
    datasets.keep_raw(&new, &raw)?;
    Ok(new)
}

/// Newer rows of a dataset, read as its own were.
struct Rows {
    /// The rows in plain form, before and after what people had put right.
    raw: Vec<u8>,
    clean: Vec<u8>,
    fixes: Vec<cleanup::Fix>,
    found: Described,
}

impl Rows {
    fn read(b: &[u8], like: &Dataset) -> Result<Rows> {
        let (raw, known) = tidy(b, like);
        let (clean, fixes) = cleanup::apply(&raw, &like.fixes).map_err(Error::Table)?;
        let table = table::read_table(&clean, &like.target, &hints(&like.columns), &known);
        Ok(Rows {
            found: table.map_err(Error::Table)?.describe(),
            raw,
            clean,
            fixes,
        })
    }

    /// d with what is known of these rows.
    fn describe(self, d: Dataset) -> Dataset {
        let t = self.found;
        Dataset {
            rows: t.rows,
            skipped: t.skipped,
            features: t.features,
            labels: t.labels,
            input_shape: t.input_shape,
            columns: t.columns,
            target: t.target,
            number_target: t.number_target,
            fixes: self.fixes,
            ..d
        }
    }
}

/// Puts newer rows of d in plain form, as d's own are, and gives its
/// columns with how they are written. A dataset read before that was kept
/// stays as its models were taught: its rows come back as they are.
pub fn tidy(b: &[u8], d: &Dataset) -> (Vec<u8>, Vec<Column>) {
    if d.columns.iter().all(|c| c.reads.is_empty()) {
        // Nothing to put in plain form; only what a person picked, such as
        // the date column, is passed on.
        return (b.to_vec(), keep_picks(Vec::new(), &d.columns));
    }
    let t = tidy::read(b, d.origin == Origin::Query, &d.columns);
    let mut known = t.known();
    for c in &mut known {
        if let Some(was) = d.columns.iter().rfind(|was| was.name == c.name) {
            c.blank.clone_from(&was.blank);
        }
    }
    (t.csv, keep_picks(known, &d.columns))
}

/// What a person picked on the columns `was`, which a fresh read of the
/// cells can't know, kept on `known`: the column that says when each row
/// happened.
pub fn keep_picks(mut known: Vec<Column>, was: &[Column]) -> Vec<Column> {
    for w in was.iter().filter(|w| w.when) {
        match known.iter_mut().find(|c| c.name == w.name) {
            Some(c) => c.when = true,
            None => known.push(Column {
                name: w.name.clone(),
                when: true,
                ..Column::default()
            }),
        }
    }
    known
}

/// A guess at the memory fetching a dataset takes: its rows as text, once
/// read and once parsed, from the size of the last fetch.
pub(crate) fn fetch_need(d: &Dataset) -> i64 {
    d.size_bytes.max(1 << 20).saturating_mul(3)
}

/// Why a keep-learning job doesn't learn again yet, for its page: it waits
/// for more new rows than there are, or they couldn't be fetched. None
/// when its next pass may start. rows is how many the dataset has now.
pub(crate) fn waits(j: &Job, rows: i64, stale: Option<&Error>) -> Option<String> {
    if j.min_new_rows <= 0 {
        return None;
    }
    if let Some(e) = stale {
        return Some(format!(
            "Couldn't fetch new rows ({e}); it will look again."
        ));
    }
    let gained = rows.saturating_sub(j.trained_rows);
    (gained < j.min_new_rows).then(|| {
        format!(
            "{} new rows since the last pass; it waits for {}.",
            thousands(gained.max(0)),
            thousands(j.min_new_rows)
        )
    })
}

/// The pass after j, which goes on from the model j made on a dataset that
/// now has so many rows.
pub(crate) fn next_job(j: &Job, rows: i64) -> Job {
    let or = |a: &str, b: &str| if a.is_empty() { b } else { a }.to_owned();
    Job {
        name: j.name.clone(),
        description: j.description.clone(),
        architecture: j.architecture.clone(),
        dataset_id: j.dataset_id.clone(),
        settings: j.settings.clone(),
        created_by: j.created_by.clone(),
        repeat_seconds: j.repeat_seconds,
        parent_id: or(&j.parent_id, &j.id),
        base_model_id: or(&j.model_id, &j.base_model_id),
        team_id: j.team_id.clone(),
        run_on: j.run_on.clone(),
        min_new_rows: j.min_new_rows,
        trained_rows: rows,
        ..Job::default()
    }
}

/// n with thousands separators.
fn thousands(n: i64) -> String {
    let digits = n.unsigned_abs().to_string();
    let mut out = String::with_capacity(digits.len() + digits.len() / 3 + 1);
    if n < 0 {
        out.push('-');
    }
    for (i, d) in digits.chars().enumerate() {
        if i > 0 && (digits.len() - i).is_multiple_of(3) {
            out.push(',');
        }
        out.push(d);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn numbers_have_separators() {
        let of = [0, 999, 1000, 12_345, 1_234_567].map(thousands);
        assert_eq!(of, ["0", "999", "1,000", "12,345", "1,234,567"]);
    }

    #[test]
    fn a_pass_waits_for_enough_new_rows() {
        let mut j = Job {
            trained_rows: 1000,
            min_new_rows: 1500,
            ..Job::default()
        };
        let some = waits(&j, 2100, None);
        let says = "1,100 new rows since the last pass; it waits for 1,500.";
        assert_eq!(some.as_deref(), Some(says));
        // Fewer rows than before are no new ones.
        let none = waits(&j, 10, None);
        let says = "0 new rows since the last pass; it waits for 1,500.";
        assert_eq!(none.as_deref(), Some(says));
        assert_eq!(waits(&j, 2500, None), None);
        let e = Error::other("no route to host");
        let says = "Couldn't fetch new rows (no route to host); it will look again.";
        assert_eq!(waits(&j, 2500, Some(&e)).as_deref(), Some(says));
        j.min_new_rows = 0;
        assert_eq!(waits(&j, 1000, Some(&e)), None);
    }

    #[test]
    fn the_next_pass_goes_on_from_the_model_made() {
        let j = Job {
            id: "j1".into(),
            model_id: "m1".into(),
            base_model_id: "m0".into(),
            note: "Done.".into(),
            fresh: true,
            ..Job::default()
        };
        let n = next_job(&j, 7);
        assert_eq!((&*n.parent_id, &*n.base_model_id), ("j1", "m1"));
        assert_eq!((n.trained_rows, n.fresh, &*n.note), (7, false, ""));
        // A pass that failed made none; the next tries the same one again.
        let failed = Job {
            id: "j2".into(),
            parent_id: "j1".into(),
            base_model_id: "m1".into(),
            ..Job::default()
        };
        let n = next_job(&failed, 7);
        assert_eq!((&*n.parent_id, &*n.base_model_id), ("j1", "m1"));
    }
}
