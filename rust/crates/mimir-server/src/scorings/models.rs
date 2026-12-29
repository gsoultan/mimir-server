// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! What scorings, benchmarks and solutions read of a model: its row, as
//! internal/store's `Get` and `List` read it, the columns it reads, and
//! what its type answers (internal/arch's `Lookup`). Nothing here loads a
//! model's weights.

use kakarot::{Code, Error, Result};
use mimir_store as tables;
use serde_json::Value;
use stormbreaker::driver::postgres::AsyncPgDb;
use stormbreaker::prelude::*;

use crate::accounts::service::valid_id;
use crate::auth::{internal, Principal};
use crate::datasets::archs::{Trait, BUILT_IN};
use crate::text::go_quote;

/// One model. Go's `store.Get`.
pub async fn get(db: &AsyncPgDb, id: &str) -> Result<Option<tables::MlModel>> {
    tables::MlModel::query()
        .filter(tables::MlModel::ID.eq(id.to_owned()))
        .first_async(db)
        .await
        .map_err(|e| internal("get model", e))
}

/// A team's models, newest first. Go's `store.List`.
pub async fn list(db: &AsyncPgDb, team: &str) -> Result<Vec<tables::MlModel>> {
    tables::MlModel::query()
        .filter(tables::MlModel::TEAM_ID.eq(Some(team.to_owned())))
        .order_by(tables::MlModel::CREATE_TIME.desc())
        .order_by(tables::MlModel::ID.desc())
        .limit(1000)
        .all_async(db)
        .await
        .map_err(|e| internal("list models", e))
}

/// Go's `notFound`.
pub fn not_found(id: &str) -> Error {
    Error::new(
        Code::NOT_FOUND,
        format!("No model with id {}.", go_quote(id)),
    )
}

/// A model the caller's team owns and the caller's access reaches; others
/// read as missing. Go's `Service.get`.
pub async fn owned(db: &AsyncPgDb, p: &Principal, id: &str) -> Result<tables::MlModel> {
    if !valid_id(id) {
        return Err(not_found(id));
    }
    match get(db, id).await? {
        Some(m) if m.team_id.as_deref() == Some(p.team()) && p.access.allows(&m.id) => Ok(m),
        _ => Err(not_found(id)),
    }
}

/// The names of the columns a model reads: its columns', else its
/// features. Go's `fits` and `modelColumns` read them so.
pub fn columns(m: &tables::MlModel) -> Vec<String> {
    let named: Vec<String> = m
        .columns
        .as_array()
        .map(|a| {
            a.iter()
                .map(|c| c["name"].as_str().unwrap_or("").to_owned())
                .collect()
        })
        .unwrap_or_default();
    if named.is_empty() {
        m.features.clone()
    } else {
        named
    }
}

/// Whether the model has columns, rather than only features.
fn has_columns(m: &tables::MlModel) -> bool {
    m.columns.as_array().is_some_and(|a| !a.is_empty())
}

/// Go's `reads`: whether model m reads column name.
pub fn reads(m: &tables::MlModel, name: &str) -> bool {
    if has_columns(m) {
        return m
            .columns
            .as_array()
            .is_some_and(|a| a.iter().any(|c| c["name"].as_str() == Some(name)));
    }
    m.features.iter().any(|f| f == name)
}

/// Go's `arch.Lookup`: a built-in type by name, else one people described.
pub fn lookup<'a>(name: &str, customs: &'a [Trait]) -> Option<&'a Trait> {
    BUILT_IN
        .iter()
        .find(|t| t.name == name)
        .or_else(|| customs.iter().find(|t| t.name == name))
}

/// Go's `Architecture.Fixed`.
pub fn fixed(t: &Trait) -> bool {
    !t.shape.is_empty()
}

/// Go's `answers()` output names.
pub const CLASS: &str = "class";
pub const NUMBER: &str = "number";
pub const RANKED: &str = "ranked";
pub const SEVERAL: &str = "numbers";
pub const DETAILS: &str = "details";

/// Go's `scorable`: why a model of type `t` (None when the type is gone)
/// can't answer a table's rows.
pub fn scorable(t: Option<&Trait>) -> std::result::Result<&Trait, &'static str> {
    let Some(t) = t else {
        return Err("its type isn't available on this server anymore");
    };
    if t.input != "table" || fixed(t) {
        return Err("it doesn't read table rows");
    }
    match t.answers.as_str() {
        CLASS | NUMBER | RANKED | SEVERAL | DETAILS => Ok(t),
        _ => Err("it doesn't answer with a label or a number"),
    }
}

/// Go's `answersOf`: what a question's answer is, in the API's words.
pub fn answers_of(t: &Trait) -> &'static str {
    match t.answers.as_str() {
        CLASS => "label",
        NUMBER => "number",
        RANKED => "ranked",
        SEVERAL => "several",
        DETAILS => "details",
        _ => "",
    }
}

/// A JSON array of strings, or none.
pub fn strs(v: &Value) -> Vec<String> {
    v.as_array()
        .map(|a| {
            a.iter()
                .filter_map(|x| x.as_str().map(str::to_owned))
                .collect()
        })
        .unwrap_or_default()
}

/// A job's status as the API names it: Go's `mimirv1.JobStatus(status)`.
pub fn job_status(s: i32) -> mimir_api::mimir::v1::JobStatus {
    use mimir_api::mimir::v1::JobStatus;
    match s {
        1 => JobStatus::Queued,
        2 => JobStatus::Running,
        3 => JobStatus::Succeeded,
        4 => JobStatus::Failed,
        5 => JobStatus::Cancelled,
        _ => JobStatus::Unspecified,
    }
}

// Go's `store.JobStatus` values.
pub const JOB_QUEUED: i32 = 1;
pub const JOB_RUNNING: i32 = 2;
pub const JOB_SUCCEEDED: i32 = 3;
pub const JOB_FAILED: i32 = 4;
pub const JOB_CANCELLED: i32 = 5;

/// The signed-in caller.
pub fn caller(ctx: &kakarot::Ctx) -> Result<&Principal> {
    crate::auth::principal(ctx)
        .ok_or_else(|| Error::new(Code::UNAUTHORIZED, "Sign in to continue."))
}

/// A method of `s` as an endpoint.
pub fn endpoint<S, Req, Resp, F>(s: &std::rc::Rc<S>, f: F) -> kakarot::Endpoint<Req, Resp>
where
    S: 'static,
    Req: 'static,
    Resp: 'static,
    F: AsyncFn(&S, kakarot::Ctx, Req) -> Result<Resp> + 'static,
{
    let s = s.clone();
    let f = std::rc::Rc::new(f);
    kakarot::Endpoint::new(async move |ctx: kakarot::Ctx, req: Req| f(&s, ctx, req).await)
}

/// Go's `invalid`.
pub fn invalid(msg: impl Into<String>) -> Error {
    Error::new(Code::INVALID, msg.into())
}
