// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! `MakeRows`: a dataset of rows made up like another's own, as
//! internal/api's makerows.go makes one.

use std::collections::HashMap;

use kakarot::{Code, Ctx, Error, Result};
use mimir_api::mimir::v1 as pb;
use mimir_data::{csv, schema};
use mimir_store as tables;
use mimir_training::holdout;
use mimir_visits::synth::{Model, MIN_ROWS};
use stormbreaker::driver::postgres::AsyncPgDb;

use super::check::describe_table;
use super::fixes::{columns, describe};
use super::keep::{self, blank};
use super::service::{caller, Datasets};
use super::sources::MAX_ROWS;
use super::table::MAX_TABLE_BYTES;
use super::{archives, archs, store};
use crate::accounts::service::clean_name;
use crate::auth::internal;
use crate::benchmarks::{self, freeze::fnv64a};
use crate::files;

/// The most rows × columns² of one call: each made-up row costs about
/// columns² steps.
const MOST_WORK: usize = 4_000_000_000;

fn invalid(why: impl Into<String>) -> Error {
    Error::new(Code::INVALID, why)
}

impl Datasets {
    /// Go's `MakeRows`: makes up a new dataset of rows like a table's own.
    pub(super) async fn make_rows(
        &self,
        ctx: Ctx,
        req: pb::MakeRowsRequest,
    ) -> Result<pb::MakeRowsResponse> {
        let p = caller(&ctx)?;
        let db = self.db().await?;
        let d = self.owned(&db, p, &req.dataset_id).await?;
        if d.kind != archs::TABLE {
            return Err(invalid("Rows can only be made up like a table's. Photos, sounds and writing aren't supported yet."));
        }
        let rows = usize::try_from(req.rows).unwrap_or(0);
        if !(MIN_ROWS..=MAX_ROWS).contains(&rows) {
            return Err(invalid(format!(
                "Make between {MIN_ROWS} and {MAX_ROWS} rows."
            )));
        }
        let name = match req.name.as_str() {
            "" => clean_name("dataset", &format!("{} (made up)", d.name))?,
            name => clean_name("dataset", name)?,
        };
        let Some(table) = self.read(&d.id).await else {
            return Err(internal("read dataset", "store: not found"));
        };
        let frozen = self.frozen(&db, &d.id).await?;
        let like = d.clone();
        let (said, check, csv) = files::aside(move || {
            let made = made_up(table, &frozen, &like, rows)?;
            let known = columns(&like.columns);
            describe_table(&made, &like.target, None, &HashMap::new(), &known)
                .map(|(t, check)| (t.describe(), check, made))
                .map_err(invalid)
        })
        .await?;
        let mut made = blank(archs::TABLE);
        describe(&mut made, &said);
        made.name = name;
        made.team_id = Some(p.team().to_owned());
        made.made_from.clone_from(&d.id);
        keep::insert(&db, &self.data, &mut made, Some(csv)).await?;
        let detail = format!("{} rows made up like {}", made.rows, d.name);
        self.record
            .audit(p, "dataset.make_rows", &made.name, &detail)
            .await;
        let customs = store::customs(&db).await?;
        Ok(pb::MakeRowsResponse {
            dataset: Some(self.proto(made, &customs)),
            check: Some(check),
        })
    }

    /// The rows a dataset's benchmarks keep for testing, a table for each.
    async fn frozen(&self, db: &AsyncPgDb, dataset: &str) -> Result<Vec<Vec<u8>>> {
        let mut out = Vec::new();
        for b in benchmarks::store::of_dataset(db, dataset).await? {
            match files::read(benchmarks::store::path(&self.data, &b.id)).await {
                Ok(rows) => out.push(rows),
                // Its rows are gone with it.
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
                Err(e) => return Err(internal("read benchmark", e)),
            }
        }
        Ok(out)
    }
}

/// `n` rows like those of `table`, as a table. Rows a benchmark keeps for
/// testing aren't learned from here either, or models taught on the made-up
/// rows would have seen the test.
fn made_up(table: Vec<u8>, frozen: &[Vec<u8>], d: &tables::Dataset, n: usize) -> Result<Vec<u8>> {
    let (table, _) = holdout::without(table, frozen).map_err(archives::bad_table)?;
    let (header, rows) =
        read(&table).map_err(|why| invalid(format!("The dataset's table can't be read: {why}")))?;
    drop(table);
    let square = header.len().saturating_mul(header.len()).max(1);
    if n.saturating_mul(square) > MOST_WORK {
        return Err(invalid(format!(
            "That is a lot of rows for {} columns. Make at most {} at a time.",
            header.len(),
            MOST_WORK / square
        )));
    }
    let now = chrono::Utc::now().timestamp_nanos_opt().unwrap_or_default();
    let seed = fnv64a(&format!("{}/{n}/{now}", d.id));
    let Ok(model) = Model::fit(&header, &rows, &kinds(d), seed) else {
        return Err(invalid(format!(
            "There are too few rows to learn from. At least {MIN_ROWS} are needed."
        )));
    };
    drop(rows);
    let mut out = String::new();
    csv::write_record(&mut out, &header);
    for row in model.rows(n, seed) {
        csv::write_record(&mut out, &row);
        if out.len() > MAX_TABLE_BYTES {
            return Err(invalid("That many rows would be over 64 MB. Make fewer."));
        }
    }
    Ok(out.into_bytes())
}

/// What a dataset's columns hold, its answer among them.
fn kinds(d: &tables::Dataset) -> HashMap<String, String> {
    let mut kinds: HashMap<String, String> = columns(&d.columns)
        .into_iter()
        .map(|c| (c.name, c.kind))
        .collect();
    if !d.target.is_empty() {
        let number = d.number_target && d.labels.is_empty();
        let kind = if number {
            schema::NUMBER
        } else {
            schema::CATEGORY
        };
        kinds.insert(d.target.clone(), kind.to_owned());
    }
    kinds
}

/// Reads a table with a header row.
fn read(b: &[u8]) -> Result<(Vec<String>, Vec<Vec<String>>), String> {
    let mut r = csv::Reader::new(b);
    r.trim_leading_space = true;
    let mut records = r.read_all().map_err(|e| e.to_string())?.into_iter();
    let header = records.next().ok_or("EOF")?;
    Ok((header, records.collect()))
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    fn shop(rows: usize) -> (Vec<u8>, tables::Dataset) {
        let mut csv = String::from("price,city,sold\n");
        for i in 0..rows {
            let city = ["Bandung", "Medan", "Solo"][i % 3];
            csv.push_str(&format!("{},{city},{}\n", 10 + i % 50, i % 7));
        }
        let mut d = blank(archs::TABLE);
        d.target = "sold".into();
        d.number_target = true;
        (csv.into_bytes(), d)
    }

    #[test]
    fn rows_are_made_up_like_the_real_ones() {
        let (csv, d) = shop(120);
        let made = made_up(csv, &[], &d, 40).unwrap();
        let (header, rows) = read(&made).unwrap();
        assert_eq!(header, ["price", "city", "sold"]);
        assert_eq!(rows.len(), 40);
        for r in rows {
            let price: f64 = r[0].parse().unwrap();
            assert!((10.0..60.0).contains(&price), "{r:?}");
            assert!(["Bandung", "Medan", "Solo"].contains(&r[1].as_str()));
        }
    }

    #[test]
    fn what_a_benchmark_keeps_isnt_learned_from() {
        // Nearly every row is kept for the test, so too few are left.
        let (csv, d) = shop(12);
        let kept = b"price,city,sold\n10,Bandung,0\n11,Medan,1\n12,Solo,2\n".to_vec();
        let e = made_up(csv.clone(), &[kept], &d, 40).unwrap_err();
        assert_eq!(
            e.message,
            "There are too few rows to learn from. At least 10 are needed."
        );
        assert!(made_up(csv, &[], &d, 40).is_ok());
    }

    #[test]
    fn too_much_work_is_refused() {
        let names: Vec<String> = (0..100).map(|i| format!("c{i}")).collect();
        let mut csv = String::new();
        csv::write_record(&mut csv, &names);
        let e = made_up(csv.into_bytes(), &[], &blank(archs::TABLE), 1_000_000);
        assert_eq!(
            e.unwrap_err().message,
            "That is a lot of rows for 100 columns. Make at most 400000 at a time."
        );
    }
}
