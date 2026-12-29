// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! `DraftTemplate`, answered as internal/api's usertemplates.go answers
//! it: a template drafted from a model taught from a table, read from the
//! model's row, its run and its dataset. The weights are never read.

use kakarot::{Code, Ctx, Error, Result};
use mimir_api::mimir::v1 as pb;
use mimir_store as tables;
use serde_json::Value;
use stormbreaker::driver::postgres::AsyncPgDb;
use stormbreaker::prelude::*;

use super::service::Templates;
use super::{GROUP, NUMBER, YES_NO};
use crate::accounts::service::valid_id;
use crate::auth::{self, internal};
use crate::text::go_quote;

/// Go's `store.DatasetTable`.
const DATASET_TABLE: i32 = 1;

/// One column of a model, as Go's `schema.Column` reads from the row:
/// only what a draft needs.
#[derive(Debug, PartialEq)]
struct Column {
    name: String,
    kind: String,
    values: Vec<String>,
}

/// Go's `fromDoc[schema.Column]`: the columns, or none when the document
/// doesn't unmarshal into them or holds none.
fn columns(doc: &Value) -> Vec<Column> {
    let Value::Array(items) = doc else {
        return Vec::new();
    };
    let mut out = Vec::with_capacity(items.len());
    for item in items {
        match column(item) {
            Ok(c) => out.push(c),
            Err(()) => return Vec::new(),
        }
    }
    out
}

fn column(v: &Value) -> std::result::Result<Column, ()> {
    let mut c = Column {
        name: String::new(),
        kind: String::new(),
        values: Vec::new(),
    };
    let Value::Object(m) = v else {
        return if v.is_null() { Ok(c) } else { Err(()) };
    };
    // encoding/json matches a key to a field ignoring case, the exact
    // spelling first.
    let get = |key: &str| {
        m.get(key).or_else(|| {
            m.iter()
                .find(|(k, _)| k.eq_ignore_ascii_case(key))
                .map(|(_, v)| v)
        })
    };
    let string = |key: &str, dst: &mut String| match get(key) {
        None | Some(Value::Null) => Ok(()),
        Some(Value::String(s)) => {
            s.clone_into(dst);
            Ok(())
        }
        Some(_) => Err(()),
    };
    let typed = |key: &str, ok: fn(&Value) -> bool| match get(key) {
        None | Some(Value::Null) => Ok(()),
        Some(v) if ok(v) => Ok(()),
        Some(_) => Err(()),
    };
    string("name", &mut c.name)?;
    string("kind", &mut c.kind)?;
    let mut reads = String::new();
    string("reads", &mut reads)?;
    for key in ["fill", "min", "max"] {
        typed(key, Value::is_number)?;
    }
    typed("dims", |v| v.as_i64().is_some())?;
    for key in ["blank", "when"] {
        typed(key, Value::is_boolean)?;
    }
    match get("values") {
        None | Some(Value::Null) => {}
        Some(Value::Array(vs)) => {
            for v in vs {
                match v {
                    Value::String(s) => c.values.push(s.clone()),
                    Value::Null => c.values.push(String::new()),
                    _ => return Err(()),
                }
            }
        }
        Some(_) => return Err(()),
    }
    Ok(c)
}

/// Go's `niceRows`: how many rows a model learned from, rounded down to a
/// round number to ask for, at least 100.
fn nice_rows(n: i64) -> i64 {
    [
        100_000, 50_000, 20_000, 10_000, 5_000, 2_000, 1_000, 500, 200,
    ]
    .into_iter()
    .find(|r| n >= *r)
    .unwrap_or(100)
}

impl Templates {
    /// Go's `DraftTemplate`.
    pub(super) async fn draft_template(
        &self,
        ctx: Ctx,
        req: pb::DraftTemplateRequest,
    ) -> Result<pb::DraftTemplateResponse> {
        let p = auth::principal(&ctx)
            .ok_or_else(|| Error::new(Code::UNAUTHORIZED, "Sign in to continue."))?;
        let id = req.model_id;
        let not_found = || {
            Error::new(
                Code::NOT_FOUND,
                format!("No model with id {}.", go_quote(&id)),
            )
        };
        if !valid_id(&id) {
            return Err(not_found());
        }
        let db = self.db().await?;
        let m = tables::MlModel::query()
            .filter(tables::MlModel::ID.eq(id.clone()))
            .first_async(&db)
            .await
            .map_err(|e| internal("get model", e))?
            .ok_or_else(not_found)?;
        // A model outside the caller's team or access reads as missing.
        if m.team_id.as_deref().unwrap_or("") != p.team() || !p.access.allows(&m.id) {
            return Err(not_found());
        }
        let not_table = || {
            Error::new(
                auth::failed_precondition(),
                "Only a model taught from a table can be saved as a template for now.",
            )
        };
        if m.job_id.is_empty() {
            return Err(not_table());
        }
        let Some(d) = dataset_of(&db, &m.job_id).await else {
            return Err(not_table());
        };
        if d.kind != DATASET_TABLE || d.target.is_empty() {
            return Err(not_table());
        }
        let mut cols = columns(&m.columns);
        if cols.is_empty() {
            cols = m
                .features
                .iter()
                .map(|f| Column {
                    name: f.clone(),
                    kind: "number".into(),
                    values: Vec::new(),
                })
                .collect();
        }
        let mut input = pb::TemplateInput {
            name: m.name.clone(),
            rows_min: nice_rows(d.rows),
            ..Default::default()
        };
        for c in cols {
            if c.kind == "photo" || c.kind == "key" {
                return Err(not_table());
            }
            let examples = match c.values.first() {
                Some(v) if c.kind == "category" => vec![v.clone()],
                _ => Vec::new(),
            };
            input.columns.push(pb::TemplateColumn {
                name: c.name,
                kind: c.kind,
                examples,
                ..Default::default()
            });
        }
        let (kind, answer) = if d.number_target || m.labels.is_empty() {
            (NUMBER, "number")
        } else if m.labels.len() == 2 {
            (YES_NO, "yesno")
        } else {
            (GROUP, "category")
        };
        input.kind = kind.to_owned();
        input.columns.push(pb::TemplateColumn {
            name: d.target,
            kind: answer.to_owned(),
            ..Default::default()
        });
        Ok(pb::DraftTemplateResponse {
            template: Some(input),
        })
    }
}

/// The dataset the run `job` learned from. Go answers "not a table" for
/// any failure to read either, so this says only whether both were read.
async fn dataset_of(db: &AsyncPgDb, job: &str) -> Option<tables::Dataset> {
    let j = tables::TrainingJob::query()
        .filter(tables::TrainingJob::ID.eq(job.to_owned()))
        .first_async(db)
        .await
        .ok()??;
    tables::Dataset::query()
        .filter(tables::Dataset::ID.eq(j.dataset_id))
        .first_async(db)
        .await
        .ok()?
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::panic)]
mod tests {
    use super::*;

    fn v(s: &str) -> Value {
        serde_json::from_str(s).unwrap()
    }

    #[test]
    fn columns_unmarshal_as_go_does() {
        let got = columns(&v(
            r#"[{"name":"plan","kind":"category","values":["gold","silver"],"fill":0.5},{"NAME":"age","Kind":"number","dims":0,"blank":true}]"#,
        ));
        assert_eq!(got.len(), 2);
        assert_eq!(got[0].values, vec!["gold", "silver"]);
        assert_eq!(
            (got[1].name.as_str(), got[1].kind.as_str()),
            ("age", "number")
        );
        assert!(columns(&v("null")).is_empty());
        assert!(columns(&v("{}")).is_empty());
        assert!(columns(&v(r#"[{"name":"a","dims":1.5}]"#)).is_empty());
        assert!(columns(&v(r#"[{"name":"a"},{"name":2}]"#)).is_empty());
        assert_eq!(columns(&v("[null]")).len(), 1);
    }

    #[test]
    fn rows_round_down() {
        assert_eq!(nice_rows(0), 100);
        assert_eq!(nice_rows(199), 100);
        assert_eq!(nice_rows(200), 200);
        assert_eq!(nice_rows(7_500), 5_000);
        assert_eq!(nice_rows(10_000_000), 100_000);
    }
}
