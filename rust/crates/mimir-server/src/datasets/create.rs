// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! `CreateDataset`, `CheckDataset` and `RefreshDataset`, as internal/api's
//! training.go and templates.go answer them, for uploaded tables and the
//! built-in digits. Archives (photos, sounds, boxes, photo tables),
//! writing for a language model, a template's example data, and rows
//! from a database or storage are passed to the Go server.

use std::collections::HashMap;
use std::os::unix::fs::DirBuilderExt;

use chrono::{DateTime, Duration, DurationRound, Utc};
use kakarot::{Code, Ctx, Error, Result};
use mimir_api::mimir::v1 as pb;
use mimir_store as tables;
use serde_json::json;
use stormbreaker::aio::AsyncCrud;
use stormbreaker::driver::postgres::AsyncPgDb;
use stormbreaker::prelude::*;

use super::archs;
use super::check::describe_table;
use super::fixes::{columns, describe, write_file_atomic};
use super::schema::Column;
use super::service::{caller, Datasets};
use super::store;
use super::table::{Described, MAX_TABLE_BYTES};
use super::tidy;
use crate::accounts::service::{clean_name, valid_id};
use crate::accounts::store::new_id;
use crate::auth::{failed_precondition, internal, Principal};
use crate::files;
use crate::front::pass_to_go;
use crate::templates::{self, Template, TEAM_CATEGORY};
use crate::text::go_quote;
use crate::webhooks::store::DEFAULT_TEAM;

fn invalid(msg: impl Into<String>) -> Error {
    Error::new(Code::INVALID, msg)
}

/// Go's store `now`: the time to the millisecond, in UTC.
fn now() -> DateTime<Utc> {
    let t = Utc::now();
    t.duration_trunc(Duration::milliseconds(1)).unwrap_or(t)
}

/// Go's `withDate`: cols with date as the column a person picked as
/// saying when each row happened; "" picks none.
pub fn with_date(cols: &[Column], date: &str) -> Vec<Column> {
    let mut out = cols.to_vec();
    let mut found = false;
    for c in &mut out {
        c.when = !date.is_empty() && c.name == date;
        found = found || c.when;
    }
    if !date.is_empty() && !found {
        out.push(Column {
            name: date.to_owned(),
            when: true,
            ..Column::default()
        });
    }
    out
}

/// A dataset row with nothing in it yet but its kind, as Go's zero
/// `store.Dataset` is written: empty lists, no sample, no fixes.
fn blank(kind: i32) -> tables::Dataset {
    tables::Dataset {
        id: String::new(),
        name: String::new(),
        kind,
        rows: 0,
        features: Vec::new(),
        labels: Vec::new(),
        input_shape: Vec::new(),
        target: String::new(),
        size_bytes: 0,
        create_time: DateTime::<Utc>::UNIX_EPOCH,
        driver: String::new(),
        dsn: String::new(),
        source_query: String::new(),
        refresh_time: None,
        team_id: None,
        columns: json!([]),
        number_target: false,
        skipped: 0,
        made_from: String::new(),
        connection_id: String::new(),
        version_of: String::new(),
        forecast_id: String::new(),
        sample: json!({}),
        fixes: json!([]),
    }
}

impl Datasets {
    /// Go's `template`: the template with id, None for an empty id, or
    /// "There's no template called …" for one that doesn't exist or the
    /// caller can't see. A team's template that can't be read from the
    /// database reads as missing, as in Go.
    pub(super) async fn template(
        &self,
        db: &AsyncPgDb,
        p: &Principal,
        id: &str,
    ) -> Result<Option<Template>> {
        if id.is_empty() {
            return Ok(None);
        }
        if let Some(t) = templates::get(id) {
            return Ok(Some(t.clone()));
        }
        if valid_id(id) {
            if let Ok(Some(u)) = templates::store::get(db, id).await {
                if u.team_id == p.team() && (!u.private || u.created_by == p.user.id) {
                    let mut t = Template::from_json(&u.body);
                    t.id = u.id;
                    t.name = u.name;
                    t.category = TEAM_CATEGORY.to_owned();
                    return Ok(Some(t));
                }
            }
        }
        Err(invalid(format!(
            "There's no template called {}.",
            go_quote(id)
        )))
    }

    /// Go's `CheckDataset`: a dataset's columns read again, against a
    /// template when given, and kept when asked to.
    pub(super) async fn check_dataset(
        &self,
        ctx: Ctx,
        req: pb::CheckDatasetRequest,
    ) -> Result<pb::CheckDatasetResponse> {
        let p = caller(&ctx)?;
        let db = self.db().await?;
        let mut d = self.owned(&db, p, &req.dataset_id).await?;
        let tpl = self.template(&db, p, &req.template_id).await?;
        if d.kind == archs::MNIST {
            return Err(invalid(
                "The built-in handwritten digits are ready as they are.",
            ));
        }
        if matches!(
            d.kind,
            archs::PHOTOS | archs::PHOTO_TABLE | archs::SOUNDS | archs::BOXES
        ) {
            return Err(pass_to_go(
                &ctx,
                "Photos, sounds and photo tables are checked by the Go server, which reads their archives.",
            ));
        }
        let Some(b) = self.read(&d.id).await else {
            return Err(internal("read dataset", "store: not found"));
        };
        let target = if tpl.is_none() {
            d.target.clone()
        } else {
            String::new()
        };
        let cols = columns(&d.columns);
        let known = match &req.date_column {
            Some(date) => {
                let date = date.trim();
                if !date.is_empty() && date == d.target {
                    return Err(invalid(format!(
                        "{date} is the answer the model learns, so it can't also say when each row happened. Pick another column."
                    )));
                }
                with_date(&cols, date)
            }
            None => cols,
        };
        // Go checks only the kinds it has a case for; any other (text)
        // gives no check, and applying it keeps an empty description.
        let mut nd = Described::default();
        let mut check = None;
        if d.kind == archs::TABLE {
            let matched = req.r#match;
            let (t, c) = files::work(b.len(), move || {
                describe_table(&b, &target, tpl.as_ref(), &matched, &known)
                    .map(|(t, c)| (t.describe(), c))
            })
            .await
            .map_err(invalid)?;
            nd = t;
            check = Some(c);
        }
        if req.apply {
            describe(&mut d, &nd);
            tables::Dataset::query()
                .filter(tables::Dataset::ID.eq(d.id.clone()))
                .update_async(
                    &db,
                    vec![
                        tables::Dataset::TARGET.set(d.target.clone()),
                        tables::Dataset::ROWS.set(d.rows),
                        tables::Dataset::FEATURES.set(d.features.clone()),
                        tables::Dataset::LABELS.set(d.labels.clone()),
                        tables::Dataset::INPUT_SHAPE.set(d.input_shape.clone()),
                        tables::Dataset::COLUMNS.set(d.columns.clone()),
                        tables::Dataset::NUMBER_TARGET.set(d.number_target),
                        tables::Dataset::SKIPPED.set(d.skipped),
                    ],
                )
                .await
                .map_err(|e| internal("update dataset columns", e))?;
            let mut detail = format!("answer: {}", d.target);
            if let Some(date) = &req.date_column {
                let date = if date.is_empty() {
                    "picked by mimir"
                } else {
                    date
                };
                detail.push_str(&format!(", when each row happened: {date}"));
            }
            self.record
                .audit(p, "dataset.columns", &d.name, &detail)
                .await;
        }
        let customs = store::customs(&db).await?;
        Ok(pb::CheckDatasetResponse {
            check,
            dataset: Some(self.proto(d, &customs)),
        })
    }

    /// Go's `CreateDataset` for an uploaded table and the built-in
    /// digits.
    pub(super) async fn create_dataset(
        &self,
        ctx: Ctx,
        req: pb::CreateDatasetRequest,
    ) -> Result<pb::CreateDatasetResponse> {
        let p = caller(&ctx)?;
        let name = clean_name("dataset", &req.name)?;
        let db = self.db().await?;
        let tpl = self.template(&db, p, &req.template_id).await?;
        if req.connection.is_some() || req.bucket.is_some() {
            return Err(pass_to_go(
                &ctx,
                "Rows from a database or storage are fetched by the Go server.",
            ));
        }
        if req.example {
            if tpl.is_none() {
                return Err(invalid("Pick a template to use its example data."));
            }
            return Err(pass_to_go(
                &ctx,
                "A template's example data is made by the Go server.",
            ));
        }
        if !req.query.trim().is_empty() {
            return Err(pass_to_go(
                &ctx,
                "Rows from a database or storage are fetched by the Go server.",
            ));
        }
        let kind = req.kind as i32;
        let mut d = blank(kind);
        let mut check = None;
        let file = match kind {
            archs::TABLE => {
                if req.csv.is_empty() {
                    return Err(invalid(
                        "The file is empty. Upload a CSV with a header row.",
                    ));
                }
                if req.csv.len() > MAX_TABLE_BYTES {
                    return Err(invalid(
                        "That file is too big. Tables up to 64 MB work here.",
                    ));
                }
                let (nd, c, csv) = files::work(req.csv.len(), move || {
                    let t = tidy::read(&req.csv, false, &[]);
                    let known = t.known();
                    describe_table(
                        &t.csv,
                        req.target.trim(),
                        tpl.as_ref(),
                        &HashMap::new(),
                        &known,
                    )
                    .map(|(tab, c)| (tab.describe(), c, t.csv))
                })
                .await
                .map_err(invalid)?;
                describe(&mut d, &nd);
                check = Some(c);
                Some(csv)
            }
            archs::PHOTOS | archs::PHOTO_TABLE | archs::SOUNDS | archs::BOXES => {
                return Err(pass_to_go(
                    &ctx,
                    "Photos, sounds and photo tables are read by the Go server.",
                ));
            }
            archs::TEXT => {
                return Err(pass_to_go(
                    &ctx,
                    "Writing for a language model is read by the Go server.",
                ));
            }
            archs::MNIST => {
                d.rows = 60000;
                d.input_shape = vec![1, 28, 28];
                d.labels = (0..10).map(|i| i.to_string()).collect();
                None
            }
            _ => {
                return Err(invalid(
                    "Choose a table (CSV), photos or sounds (ZIP), writing for a language model (text or JSON Lines) or the built-in handwritten digits.",
                ))
            }
        };
        d.name = name;
        d.team_id = Some(p.team().to_owned());
        self.insert(&db, &mut d, file).await?;
        self.record
            .audit(p, "dataset.create", &d.name, &format!("{} rows", d.rows))
            .await;
        let customs = store::customs(&db).await?;
        Ok(pb::CreateDatasetResponse {
            dataset: Some(self.proto(d, &customs)),
            check,
        })
    }

    /// Go's `store.CreateDataset`: d stored with a new id, its file first.
    async fn insert(
        &self,
        db: &AsyncPgDb,
        d: &mut tables::Dataset,
        file: Option<Vec<u8>>,
    ) -> Result<()> {
        d.id = new_id();
        d.create_time = now();
        if d.team_id.as_deref().is_none_or(str::is_empty) {
            d.team_id = Some(DEFAULT_TEAM.to_owned());
        }
        let path = self.table_path(&d.id);
        if let Some(file) = file {
            d.size_bytes = i64::try_from(file.len()).unwrap_or(i64::MAX);
            let (dir, path) = (self.dataset_dir(), path.clone());
            files::aside(move || {
                std::fs::DirBuilder::new()
                    .recursive(true)
                    .mode(0o750)
                    .create(dir)?;
                write_file_atomic(&path, &file)
            })
            .await
            .map_err(|e| internal("write dataset", e))?;
        }
        if let Err(e) = d.insert_async(db).await {
            let _ = std::fs::remove_file(&path);
            return Err(internal("insert dataset", e));
        }
        Ok(())
    }

    /// Go's `RefreshDataset`: its refusals. Rows fetched again from a
    /// database, storage or a history come from the Go server.
    pub(super) async fn refresh_dataset(
        &self,
        ctx: Ctx,
        req: pb::RefreshDatasetRequest,
    ) -> Result<pb::RefreshDatasetResponse> {
        let p = caller(&ctx)?;
        let db = self.db().await?;
        let d = self.owned(&db, p, &req.id).await?;
        if !d.version_of.is_empty() {
            return Err(Error::new(
                failed_precondition(),
                "These are the rows a training run learned from, kept as they were. Refresh the dataset they are a version of instead.",
            ));
        }
        if !d.forecast_id.is_empty() {
            return Err(pass_to_go(
                &ctx,
                "A history's rows are built again by the Go server.",
            ));
        }
        if d.driver.is_empty() {
            return Err(Error::new(
                failed_precondition(),
                "These examples were uploaded, so there's nothing to fetch again.",
            ));
        }
        Err(pass_to_go(
            &ctx,
            "Rows from a database or storage are fetched again by the Go server.",
        ))
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::panic)]
mod tests {
    use super::*;

    #[test]
    fn picks_the_date_column_as_go_does() {
        let cols = vec![
            Column {
                name: "a".into(),
                when: true,
                ..Column::default()
            },
            Column {
                name: "b".into(),
                ..Column::default()
            },
        ];
        let out = with_date(&cols, "b");
        assert!(!out[0].when && out[1].when);
        let out = with_date(&cols, "");
        assert!(!out[0].when && !out[1].when);
        let out = with_date(&cols, "c");
        assert_eq!(out.len(), 3);
        assert!(out[2].when && out[2].name == "c");
    }
}
