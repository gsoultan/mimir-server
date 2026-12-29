// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! `CreateDataset`, `CheckDataset` and `RefreshDataset`, as internal/api's
//! training.go and templates.go answer them, for tables, ZIPs of photos or
//! sounds and the built-in digits. Photos with boxes or outlines, writing
//! for a language model and the rows of a history are passed to the Go
//! server.

use std::collections::HashMap;
use std::os::unix::fs::DirBuilderExt;

use chrono::{DateTime, Duration, DurationRound, Utc};
use kakarot::{Code, Ctx, Error, Result};
use mimir_api::mimir::v1 as pb;
use mimir_store as tables;
use mimir_training::archive::MAX_ARCHIVE_BYTES;
use serde_json::json;
use stormbreaker::aio::AsyncCrud;
use stormbreaker::driver::postgres::AsyncPgDb;
use stormbreaker::prelude::*;

use super::archives::{is_archive, Upload};
use super::archs;
use super::check::describe_table;
use super::fixes::{columns, describe, write_file_atomic};
use super::reads::{bad_bucket, refresh_error, sample_json};
use super::sample::By;
use super::schema::Column;
use super::service::{caller, Datasets};
use super::store;
use super::table::{Described, MAX_TABLE_BYTES};
use super::tidy;
use crate::accounts::service::{clean_name, valid_id};
use crate::accounts::store::new_id;
use crate::auth::{self, failed_precondition, internal, Principal};
use crate::files;
use crate::front::pass_to_go;
use crate::storage;
use crate::templates::{self, example, Template, TEAM_CATEGORY};
use crate::text::go_quote;
use crate::webhooks::store::DEFAULT_TEAM;

fn invalid(msg: impl Into<String>) -> Error {
    Error::new(Code::INVALID, msg)
}

/// Go's store `now`: the time to the millisecond, in UTC.
pub(super) fn now() -> DateTime<Utc> {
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
pub fn blank(kind: i32) -> tables::Dataset {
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

/// Go's `kindOf`: the kind of dataset a template learns from.
fn template_kind(t: &Template) -> i32 {
    match t.data.as_str() {
        "photos" => archs::PHOTOS,
        "photo_table" => archs::PHOTO_TABLE,
        _ => archs::TABLE,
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
        if d.kind == archs::BOXES {
            return Err(pass_to_go(
                &ctx,
                "Photos with boxes or outlines are checked by the Go server.",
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
        if is_archive(d.kind) {
            let upload = Upload {
                kind: d.kind,
                file: b,
                target,
                template: tpl,
                given: req.r#match,
                known,
            };
            let (_, described, c) = upload.read().await?;
            nd = described;
            check = Some(c);
        } else if d.kind == archs::TABLE {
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

    /// Go's `CreateDataset` for a table, uploaded or read from a database,
    /// a web API or storage, a ZIP of photos or sounds, uploaded or read
    /// from storage, a template's example data and the built-in digits.
    pub(super) async fn create_dataset(
        &self,
        ctx: Ctx,
        mut req: pb::CreateDatasetRequest,
    ) -> Result<pb::CreateDatasetResponse> {
        let p = caller(&ctx)?;
        let name = clean_name("dataset", &req.name)?;
        let db = self.db().await?;
        let tpl = self.template(&db, p, &req.template_id).await?;
        let query = req.query.trim().to_owned();
        let conn = match &req.connection {
            Some(conn) => Some(self.use_connection(p, Some(conn)).await?),
            None => None,
        };
        let bucket = match &req.bucket {
            Some(bucket) => Some(self.use_bucket(p, bucket).await?),
            None => None,
        };
        let mut kind = req.kind as i32;
        let mut d = blank(kind);
        let mut dsn = String::new();
        let mut from_query = false;
        let file;
        if req.example {
            let Some(tpl) = tpl.clone() else {
                return Err(invalid("Pick a template to use its example data."));
            };
            if !example::made_here(&tpl) {
                return Err(pass_to_go(
                    &ctx,
                    "Template examples are made by the Go server.",
                ));
            }
            kind = template_kind(&tpl);
            d.kind = kind;
            file = files::aside(move || example::example(&tpl).data).await;
        } else if conn.is_some() || !query.is_empty() {
            if !p.can(auth::DATABASE_QUERY) {
                return Err(Error::new(
                    Code::FORBIDDEN,
                    "Only admins can connect a database.",
                ));
            }
            if kind != archs::TABLE {
                return Err(invalid("A query gives a table; choose the table kind."));
            }
            let (conn, id) = conn.unwrap_or_default();
            let by = By {
                answer: req.target.trim().to_owned(),
                ..By::default()
            };
            let read = self.fetch_to_learn(&ctx, &conn, &query, by, None).await?;
            file = read.csv;
            from_query = !query.is_empty();
            if from_query {
                d.sample = sample_json(&read.report);
                (d.driver, d.connection_id) = (conn.driver, id);
                (d.source_query, dsn) = (query, conn.dsn);
            }
        } else if let Some((conn, id)) = bucket {
            if !p.can(auth::DATABASE_QUERY) {
                return Err(Error::new(
                    Code::FORBIDDEN,
                    "Only admins can connect storage.",
                ));
            }
            if let (Some(tpl), 0) = (&tpl, kind) {
                kind = template_kind(tpl);
                d.kind = kind;
            }
            let from = storage::Client::new(&conn).map_err(|why| bad_bucket(&why))?;
            let path = req.path.trim();
            match kind {
                archs::TABLE => {
                    file = from
                        .table(path, MAX_TABLE_BYTES)
                        .await
                        .map_err(|why| bad_bucket(&why))?;
                    // Kept so the tables can be fetched again.
                    storage::DRIVER.clone_into(&mut d.driver);
                    (d.source_query, d.connection_id) = (path.to_owned(), id);
                    dsn = from.conn().json();
                }
                // Read once: photos aren't fetched again.
                _ if is_archive(kind) => {
                    file = from
                        .archive(path, MAX_ARCHIVE_BYTES)
                        .await
                        .map_err(|why| bad_bucket(&why))?;
                }
                _ => {
                    return Err(invalid(
                        "Choose a table (CSV), photos or sounds to read from storage.",
                    ))
                }
            }
        } else if is_archive(kind) {
            file = std::mem::take(&mut req.archive);
        } else {
            file = std::mem::take(&mut req.csv);
        }
        let mut check = None;
        let file = match kind {
            archs::TABLE => {
                if file.is_empty() {
                    return Err(invalid(
                        "The file is empty. Upload a CSV with a header row.",
                    ));
                }
                if file.len() > MAX_TABLE_BYTES {
                    return Err(invalid(
                        "That file is too big. Tables up to 64 MB work here.",
                    ));
                }
                let (nd, c, csv) = files::work(file.len(), move || {
                    let t = tidy::read(&file, from_query, &[]);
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
            archs::PHOTOS | archs::PHOTO_TABLE | archs::SOUNDS => {
                let upload = Upload {
                    kind,
                    file,
                    target: req.target.trim().to_owned(),
                    template: tpl,
                    ..Upload::default()
                };
                let (file, nd, c) = upload.tidied().await?.read().await?;
                describe(&mut d, &nd);
                check = Some(c);
                Some(file)
            }
            archs::BOXES => {
                return Err(pass_to_go(
                    &ctx,
                    "Photos with boxes or outlines are read by the Go server.",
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
        self.insert(&db, &mut d, &dsn, file).await?;
        self.record
            .audit(p, "dataset.create", &d.name, &format!("{} rows", d.rows))
            .await;
        let customs = store::customs(&db).await?;
        Ok(pb::CreateDatasetResponse {
            dataset: Some(self.proto(d, &customs)),
            check,
        })
    }

    /// Go's `store.CreateDataset`: d stored with a new id, its file first,
    /// and the connection string its rows are read from sealed for it.
    pub(super) async fn insert(
        &self,
        db: &AsyncPgDb,
        d: &mut tables::Dataset,
        dsn: &str,
        file: Option<Vec<u8>>,
    ) -> Result<()> {
        d.id = new_id();
        d.create_time = now();
        d.dsn = self.seal_dsn(dsn, &d.id)?;
        if !d.driver.is_empty() || !d.forecast_id.is_empty() {
            d.refresh_time = d.refresh_time.or(Some(d.create_time));
        }
        if d.team_id.as_deref().is_none_or(str::is_empty) {
            d.team_id = Some(DEFAULT_TEAM.to_owned());
        }
        let path = self.file_path(d);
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

    /// Go's `RefreshDataset`: a dataset's rows read again from where they
    /// came. A history's are built again by the Go server.
    pub(super) async fn refresh_dataset(
        &self,
        ctx: Ctx,
        req: pb::RefreshDatasetRequest,
    ) -> Result<pb::RefreshDatasetResponse> {
        let p = caller(&ctx)?;
        let db = self.db().await?;
        let mut d = self.owned(&db, p, &req.id).await?;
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
        self.refresh(&db, &mut d)
            .await
            .map_err(|why| refresh_error(&ctx, why))?;
        self.record
            .audit(p, "dataset.refresh", &d.name, &format!("{} rows", d.rows))
            .await;
        let customs = store::customs(&db).await?;
        Ok(pb::RefreshDatasetResponse {
            dataset: Some(self.proto(d, &customs)),
        })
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
