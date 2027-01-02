// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! `MakeRows`: a new dataset of made-up rows like a table's own.

use std::collections::HashMap;

use chrono::Utc;
use kakarot::{Ctx, Error, Result};
use mimir_api::mimir::v1 as pb;
use mimir_runtime::Cancel;
use mimir_store as tables;
use mimir_training::frozen::without_tests;
use mimir_visits::synth::{Model, MIN_ROWS};
use stormbreaker::driver::postgres::AsyncPgDb;

use super::archs;
use super::check::describe_table;
use super::cleanup::{fixes_of, Fix};
use super::fixes::{columns, describe};
use super::keep::{self, blank};
use super::schema::{Column, CATEGORY, NUMBER};
use super::service::{caller, Datasets};
use super::store;
use super::table::{Described, MAX_ROWS, MAX_TABLE_BYTES};
use crate::accounts::service::clean_name;
use crate::asking::Stopping;
use crate::auth::internal;
use crate::benchmarks::{self, service::fnv64a};
use crate::files;
use crate::models::service::invalid;
use mimir_data::csv;
use mimir_data::grid::Grid;

/// Most rows × columns² of one call: each made-up row costs about columns²
/// steps.
const WORK: u64 = 4_000_000_000;

/// What rows are made up from: a table, and what the server knows of it.
struct Like {
    csv: Vec<u8>,
    /// Those that were made on its rows.
    fixes: Vec<Fix>,
    /// What the table's benchmarks froze, which nothing may learn from, or
    /// models taught on the made-up rows would have seen the test.
    frozen: Vec<Vec<u8>>,
    target: String,
    columns: Vec<Column>,
    /// What each column holds, by its name.
    kinds: HashMap<String, String>,
}

/// A table made up.
struct Made {
    csv: Vec<u8>,
    table: Described,
    check: pb::DataCheck,
}

/// A CSV's header and rows as they are.
fn read_csv(b: &[u8]) -> std::result::Result<(Vec<String>, Grid), String> {
    let mut r = csv::Reader::new(b);
    r.trim_leading_space = true;
    let header = match r.read() {
        csv::Read::Record(h) => h,
        csv::Read::Broken(e) => return Err(e.to_string()),
        csv::Read::End => return Err("EOF".to_owned()),
    };
    Ok((header, Grid::read(r)?))
}

impl Like {
    fn of(d: &tables::Dataset, csv: Vec<u8>, frozen: Vec<Vec<u8>>) -> Like {
        let columns = columns(&d.columns);
        let mut kinds: HashMap<String, String> = columns
            .iter()
            .map(|c| (c.name.clone(), c.kind.clone()))
            .collect();
        if !d.target.is_empty() {
            let number = d.number_target && d.labels.is_empty();
            let kind = if number { NUMBER } else { CATEGORY };
            kinds.insert(d.target.clone(), kind.to_owned());
        }
        Like {
            csv,
            fixes: fixes_of(&d.fixes),
            frozen,
            target: d.target.clone(),
            columns,
            kinds,
        }
    }

    /// Makes up `n` rows, unless whoever asked is gone first.
    fn make(self, n: usize, seed: u64, stop: &Cancel) -> Result<Made> {
        let broken = |e: mimir_training::Error| internal("make rows", e);
        let left = without_tests(&self.csv, &self.frozen, &self.fixes).map_err(broken)?;
        let table = left.map_or(self.csv, |(table, _)| table);
        let (header, rows) = read_csv(&table)
            .map_err(|e| invalid(&format!("The dataset's table can't be read: {e}")))?;
        let each = (header.len() as u64).pow(2).max(1);
        if (n as u64).saturating_mul(each) > WORK {
            return Err(invalid(&format!(
                "That is a lot of rows for {} columns. Make at most {} at a time.",
                header.len(),
                WORK / each
            )));
        }
        let model = Model::fit(&header, &rows, &self.kinds, seed).map_err(|_| too_few())?;
        drop((rows, table));
        let mut out = String::new();
        csv::write_record(&mut out, &header);
        for row in model.rows(n, seed) {
            csv::write_record(&mut out, &row);
            if out.len() > MAX_TABLE_BYTES {
                return Err(invalid("That many rows would be over 64 MB. Make fewer."));
            }
            // Nobody hears this, and it is no fault to log.
            if stop.is_cancelled() {
                return Err(invalid("Whoever asked for the rows left."));
            }
        }
        let csv = out.into_bytes();
        let none = HashMap::new();
        let (table, check) = describe_table(&csv, &self.target, None, &none, &self.columns)
            .map_err(|e| invalid(&e))?;
        Ok(Made {
            table: table.describe(),
            check,
            csv,
        })
    }
}

fn too_few() -> Error {
    invalid(&format!(
        "There are too few rows to learn from. At least {MIN_ROWS} are needed."
    ))
}

impl Datasets {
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
        let n = usize::try_from(req.rows)
            .ok()
            .filter(|n| (MIN_ROWS..=MAX_ROWS).contains(n))
            .ok_or_else(|| invalid(&format!("Make between {MIN_ROWS} and {MAX_ROWS} rows.")))?;
        let name = match req.name {
            name if name.is_empty() => format!("{} (made up)", d.name),
            name => name,
        };
        let name = clean_name("dataset", &name)?;
        let rows = files::table(&self.data, &d.id).await;
        let rows = rows.map_err(|e| internal("read dataset", e))?;
        let like = Like::of(&d, rows, self.frozen(&db, &d.id).await?);
        let seed = fnv64a(&format!(
            "{}/{n}/{}",
            d.id,
            Utc::now().timestamp_nanos_opt().unwrap_or_default()
        ));
        let stopping = Stopping(Cancel::new());
        let stop = stopping.0.clone();
        let made = files::aside(move || like.make(n, seed, &stop)).await?;
        let mut new = blank(archs::TABLE);
        describe(&mut new, &made.table);
        new.name = name;
        new.team_id = Some(p.team().to_owned());
        new.made_from = d.id;
        keep::insert(&db, &self.data, &mut new, Some(made.csv)).await?;
        let detail = format!("{} rows made up like {}", new.rows, d.name);
        self.record
            .audit(p, "dataset.make_rows", &new.name, &detail)
            .await;
        let customs = store::customs(&db).await?;
        Ok(pb::MakeRowsResponse {
            dataset: Some(self.proto(new, &customs)),
            check: Some(made.check),
        })
    }

    /// What the benchmarks of a dataset froze. One whose file is gone
    /// holds nothing back.
    async fn frozen(&self, db: &AsyncPgDb, id: &str) -> Result<Vec<Vec<u8>>> {
        let mut out = Vec::new();
        for b in benchmarks::store::of_dataset(db, id).await? {
            match files::read(benchmarks::store::path(&self.data, &b.id)).await {
                Ok(rows) => out.push(rows),
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
                Err(e) => return Err(internal("read benchmark", e)),
            }
        }
        Ok(out)
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    fn like(csv: &str, frozen: &[&str]) -> Like {
        Like {
            csv: csv.into(),
            fixes: Vec::new(),
            frozen: frozen.iter().map(|f| f.as_bytes().to_vec()).collect(),
            target: "late".into(),
            columns: Vec::new(),
            kinds: HashMap::from([("late".to_owned(), CATEGORY.to_owned())]),
        }
    }

    fn table(rows: usize) -> String {
        let row = |i: usize| {
            format!(
                "{},{}\n",
                i * 3,
                if i.is_multiple_of(3) { "yes" } else { "no" }
            )
        };
        "km,late\n".to_owned() + &(0..rows).map(row).collect::<String>()
    }

    #[test]
    fn rows_are_made_up_like_a_table_and_the_same_again() {
        let go = Cancel::new();
        let made = like(&table(200), &[]).make(500, 7, &go).unwrap();
        assert_eq!((made.table.rows, made.table.target.as_str()), (500, "late"));
        assert_eq!(made.table.labels, ["no", "yes"]);
        let again = like(&table(200), &[]).make(500, 7, &go).unwrap();
        assert!(made.csv == again.csv);
    }

    #[test]
    fn what_a_benchmark_froze_is_never_learned_from() {
        // All but nine rows are kept for a test.
        let frozen = table(100);
        let rows = table(109);
        let why = like(&rows, &[&frozen]).make(20, 7, &Cancel::new());
        assert_eq!(why.err().unwrap().message, too_few().message);
        let made = like(&table(110), &[&frozen]).make(20, 7, &Cancel::new());
        let made = String::from_utf8(made.unwrap().csv).unwrap();
        for km in made.lines().skip(1).map(|l| l.split_once(',').unwrap().0) {
            assert!(km.parse::<f64>().unwrap() >= 250.0, "{km}");
        }
    }

    #[test]
    fn too_much_is_refused_and_a_caller_who_left_isnt_waited_for() {
        let why = |l: Like, n, stop: &Cancel| l.make(n, 1, stop).err().unwrap().message;
        let header: Vec<String> = (0..100).map(|i| format!("c{i}")).collect();
        let wide = header.join(",") + "\n";
        assert_eq!(
            why(like(&wide, &[]), 1_000_000, &Cancel::new()),
            "That is a lot of rows for 100 columns. Make at most 400000 at a time."
        );
        let long = format!(
            "note,late\n{}",
            format!("{},no\n", "x".repeat(9000)).repeat(20)
        );
        assert_eq!(
            why(like(&long, &[]), 10_000, &Cancel::new()),
            "That many rows would be over 64 MB. Make fewer."
        );
        assert_eq!(
            why(like("", &[]), 10, &Cancel::new()),
            "The dataset's table can't be read: EOF"
        );
        let left = Cancel::new();
        left.cancel();
        assert!(like(&table(50), &[]).make(50, 1, &left).is_err());
    }
}
