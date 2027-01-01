// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! Solutions, their runs and pins, through stormbreaker: a row each, and the
//! files in `<data>/solutions/<id>/`.

use std::path::{Path, PathBuf};

use kakarot::Result;
use mimir_store as tables;
use serde_json::Value;
use stormbreaker::aio::{AsyncCrud, AsyncDatabase, AsyncTransaction};
use stormbreaker::driver::postgres::AsyncPgDb;
use stormbreaker::prelude::*;

use crate::auth::internal;
use crate::files;
use crate::scorings::models::{JOB_RUNNING, JOB_SUCCEEDED};
use crate::secret::SecretBox;

pub const MAX_PINS: usize = 5;

/// How many runs are listed.
const RUNS_LISTED: u64 = 20 + 10;

/// A solution with its DSN opened.
pub struct Solution {
    pub row: tables::Solution,
    pub dsn: String,
}

impl Solution {
    /// The team it belongs to; "" when none.
    pub fn team(&self) -> &str {
        self.row.team_id.as_deref().unwrap_or("")
    }

    /// As stored.
    pub fn steps(&self) -> &Value {
        &self.row.steps
    }
}

/// A sealed value opened with its context; a plain one as it is.
pub fn open(secrets: Option<&SecretBox>, v: &str, context: &str) -> Result<String> {
    match secrets {
        Some(b) => b.open(v, context).map_err(|e| internal("open dsn", e)),
        None if v.starts_with("enc:") => Err(internal("open dsn", "no secret key")),
        None => Ok(v.to_owned()),
    }
}

/// What the secret of a solution's connection is sealed for.
pub fn sealed_for(id: &str) -> String {
    format!("solutions.dsn:{id}")
}

/// A solution whose DSN can't be opened is an error.
pub fn of(secrets: Option<&SecretBox>, row: tables::Solution) -> Result<Solution> {
    let dsn = open(secrets, &row.dsn, &sealed_for(&row.id))?;
    Ok(Solution { row, dsn })
}

pub fn dir(data: &str, id: &str) -> PathBuf {
    Path::new(data).join("solutions").join(id)
}

/// A list's kept file, its name lowered with anything but a-z and 0-9 an
/// underscore.
pub fn list_path(data: &str, id: &str, name: &str) -> PathBuf {
    let mut b = String::new();
    // Rune by rune, as Go's strings.ToLower maps them.
    for c in name.chars().map(|c| c.to_lowercase().next().unwrap_or(c)) {
        if c.is_ascii_lowercase() || c.is_ascii_digit() {
            b.push(c);
        } else {
            b.push('_');
        }
    }
    dir(data, id).join(format!("list-{b}.csv"))
}

/// An upload's saved rows.
pub fn rows_path(data: &str, id: &str) -> PathBuf {
    dir(data, id).join("rows.csv")
}

/// The name a file is written under until its run ends.
pub fn part(at: &Path) -> PathBuf {
    let mut name = at.as_os_str().to_owned();
    name.push(".part");
    PathBuf::from(name)
}

/// The files a run makes: every row with its answers, its result, and
/// where each id is in it.
pub fn made(data: &str, r: &tables::SolutionRun) -> [PathBuf; 3] {
    [all_path(data, r), result_path(data, r), keys_path(data, r)]
}

/// Every file a run may have, ended or not.
pub fn run_files(data: &str, r: &tables::SolutionRun) -> Vec<PathBuf> {
    let all = made(data, r).into_iter().chain([input_path(data, r)]);
    let all = all.flat_map(|at| [part(&at), at]);
    all.chain([tries_path(data, r)]).collect()
}

/// Where it is counted how often the server went down with a run.
pub fn tries_path(data: &str, r: &tables::SolutionRun) -> PathBuf {
    dir(data, &r.solution_id).join(format!("{}.tries", r.id))
}

pub fn result_path(data: &str, r: &tables::SolutionRun) -> PathBuf {
    dir(data, &r.solution_id).join(format!("{}.csv", r.id))
}

/// Every row with all its answers.
pub fn all_path(data: &str, r: &tables::SolutionRun) -> PathBuf {
    dir(data, &r.solution_id).join(format!("{}.all.csv", r.id))
}

/// The rows an app sent for one run.
pub fn input_path(data: &str, r: &tables::SolutionRun) -> PathBuf {
    dir(data, &r.solution_id).join(format!("{}.in.csv", r.id))
}

/// The setting that keeps what a solution's API gives.
pub fn api_setting(id: &str) -> String {
    format!("solution_api_fields:{id}")
}

pub fn keys_path(data: &str, r: &tables::SolutionRun) -> PathBuf {
    dir(data, &r.solution_id).join(format!("{}.keys", r.id))
}

/// One solution.
pub async fn get(
    db: &AsyncPgDb,
    secrets: Option<&SecretBox>,
    id: &str,
) -> Result<Option<Solution>> {
    tables::Solution::query()
        .filter(tables::Solution::ID.eq(id.to_owned()))
        .first_async(db)
        .await
        .map_err(|e| internal("get solution", e))?
        .map(|r| of(secrets, r))
        .transpose()
}

/// A team's solutions, newest first.
pub async fn list(
    db: &AsyncPgDb,
    secrets: Option<&SecretBox>,
    team: &str,
) -> Result<Vec<Solution>> {
    tables::Solution::query()
        .filter(tables::Solution::TEAM_ID.eq(Some(team.to_owned())))
        .order_by(tables::Solution::CREATE_TIME.desc())
        .order_by(tables::Solution::ID.desc())
        .limit(1000)
        .all_async(db)
        .await
        .map_err(|e| internal("list solutions", e))?
        .into_iter()
        .map(|r| of(secrets, r))
        .collect()
}

/// One run.
pub async fn run(db: &AsyncPgDb, id: &str) -> Result<Option<tables::SolutionRun>> {
    tables::SolutionRun::query()
        .filter(tables::SolutionRun::ID.eq(id.to_owned()))
        .first_async(db)
        .await
        .map_err(|e| internal("get solution run", e))
}

/// A solution's runs, newest first.
pub async fn runs(db: &AsyncPgDb, id: &str) -> Result<Vec<tables::SolutionRun>> {
    tables::SolutionRun::query()
        .filter(tables::SolutionRun::SOLUTION_ID.eq(id.to_owned()))
        .order_by(tables::SolutionRun::CREATE_TIME.desc())
        .order_by(tables::SolutionRun::ID.desc())
        .limit(RUNS_LISTED)
        .all_async(db)
        .await
        .map_err(|e| internal("list solution runs", e))
}

/// The newest run of each solution. Which they are is asked first: a run's
/// notes can be long, and a solution keeps twenty of them.
pub async fn latest_runs(
    db: &AsyncPgDb,
    ids: &[String],
) -> Result<std::collections::HashMap<String, tables::SolutionRun>> {
    type Run = tables::SolutionRun;
    let failed = |e| internal("latest solution runs", e);
    if ids.is_empty() {
        return Ok(std::collections::HashMap::new());
    }
    let mut all: Vec<(String, String)> = Run::query()
        .filter(Run::SOLUTION_ID.is_in(ids.iter().cloned()))
        .order_by(Run::SOLUTION_ID.asc())
        .order_by(Run::CREATE_TIME.desc())
        .order_by(Run::ID.desc())
        .project_async(db, (Run::SOLUTION_ID, Run::ID))
        .await
        .map_err(failed)?;
    all.dedup_by(|b, a| a.0 == b.0);
    if all.is_empty() {
        return Ok(std::collections::HashMap::new());
    }
    let rows = Run::query()
        .filter(Run::ID.is_in(all.into_iter().map(|(_, id)| id)))
        .all_async(db)
        .await
        .map_err(failed)?;
    let by = rows.into_iter().map(|r| (r.solution_id.clone(), r));
    Ok(by.collect())
}

/// The newest run of one solution.
pub async fn latest_run(db: &AsyncPgDb, id: &str) -> Result<Option<tables::SolutionRun>> {
    tables::SolutionRun::query()
        .filter(tables::SolutionRun::SOLUTION_ID.eq(id.to_owned()))
        .order_by(tables::SolutionRun::CREATE_TIME.desc())
        .order_by(tables::SolutionRun::ID.desc())
        .first_async(db)
        .await
        .map_err(|e| internal("latest solution runs", e))
}

/// A solution's newest finished run.
pub async fn latest_result(db: &AsyncPgDb, id: &str) -> Result<Option<tables::SolutionRun>> {
    tables::SolutionRun::query()
        .filter(tables::SolutionRun::SOLUTION_ID.eq(id.to_owned()))
        .filter(tables::SolutionRun::STATUS.eq(JOB_SUCCEEDED))
        .order_by(tables::SolutionRun::END_TIME.desc())
        .order_by(tables::SolutionRun::ID.desc())
        .first_async(db)
        .await
        .map_err(|e| internal("latest solution result", e))
}

/// What deleting a solution came to.
pub enum Deleted {
    Done,
    Running,
    Missing,
}

/// Not while a run runs. Its API settings go with it, and its folder after
/// that.
pub async fn delete(db: &AsyncPgDb, data: &str, id: &str) -> Result<Deleted> {
    let (db, dir, id) = (db.clone(), dir(data, id), id.to_owned());
    files::to_its_end(0, async move {
        let done = delete_row(&db, &id).await?;
        if let Deleted::Done = done {
            let gone = files::remove([dir]).await;
            gone.map_err(|e| internal("delete solution", e))?;
        }
        Ok(done)
    })
    .await
}

async fn delete_row(db: &AsyncPgDb, id: &str) -> Result<Deleted> {
    let tx = db.begin().await.map_err(|e| internal("begin", e))?;
    let busy = tables::SolutionRun::query()
        .filter(tables::SolutionRun::SOLUTION_ID.eq(id.to_owned()))
        .filter(tables::SolutionRun::STATUS.eq(JOB_RUNNING))
        .exists_async(&tx)
        .await;
    let busy = match busy {
        Ok(b) => b,
        Err(e) => {
            let _ = tx.rollback().await;
            return Err(internal("delete solution", e));
        }
    };
    if busy {
        let _ = tx.rollback().await;
        return Ok(Deleted::Running);
    }
    let n = match tables::Solution::query()
        .filter(tables::Solution::ID.eq(id.to_owned()))
        .delete_async(&tx)
        .await
    {
        Ok(n) => n,
        Err(e) => {
            let _ = tx.rollback().await;
            return Err(internal("delete solution", e));
        }
    };
    if n == 0 {
        let _ = tx.rollback().await;
        return Ok(Deleted::Missing);
    }
    let settings = tables::Setting::query()
        .filter(tables::Setting::KEY.eq(api_setting(id)))
        .delete_async(&tx)
        .await;
    if let Err(e) = settings {
        let _ = tx.rollback().await;
        return Err(internal("delete solution", e));
    }
    tx.commit().await.map_err(|e| internal("commit", e))?;
    Ok(Deleted::Done)
}

/// A pin: what kind of solution and which.
#[derive(Clone, Debug, PartialEq)]
pub struct Pin {
    pub kind: String,
    pub r#ref: String,
}

/// A user's pins, in their order.
async fn pins_in<E>(ex: &E, user: &str) -> Result<Vec<Pin>>
where
    E: stormbreaker::aio::AsyncExecutor
        + stormbreaker::shard::Reaches<stormbreaker::shard::Unsharded>
        + ?Sized,
{
    Ok(tables::SolutionPin::query()
        .filter(tables::SolutionPin::USER_ID.eq(user.to_owned()))
        .order_by(tables::SolutionPin::POSITION.asc())
        .order_by(tables::SolutionPin::KIND.asc())
        .order_by(tables::SolutionPin::REF_.asc())
        .limit(MAX_PINS as u64 * 4)
        .all_async(ex)
        .await
        .map_err(|e| internal("solution pins", e))?
        .into_iter()
        .map(|r| Pin {
            kind: r.kind,
            r#ref: r.ref_,
        })
        .collect())
}

pub async fn pins(db: &AsyncPgDb, user: &str) -> Result<Vec<Pin>> {
    pins_in(db, user).await
}

async fn unpin_in<E>(ex: &E, user: &str, p: &Pin) -> Result<()>
where
    E: stormbreaker::aio::AsyncExecutor
        + stormbreaker::shard::Reaches<stormbreaker::shard::Unsharded>
        + ?Sized,
{
    tables::SolutionPin::query()
        .filter(tables::SolutionPin::USER_ID.eq(user.to_owned()))
        .filter(tables::SolutionPin::KIND.eq(p.kind.clone()))
        .filter(tables::SolutionPin::REF_.eq(p.r#ref.clone()))
        .delete_async(ex)
        .await
        .map(|_| ())
        .map_err(|e| internal("unpin solution", e))
}

/// What pinning came to.
pub enum Pinned {
    Pins(Vec<Pin>),
    TooMany,
}

/// Drops the pins in `drop`, then adds `p` after the others, unless it is
/// there already or there are five.
pub async fn pin(db: &AsyncPgDb, user: &str, p: &Pin, drop: &[Pin]) -> Result<Pinned> {
    let tx = db.begin().await.map_err(|e| internal("begin", e))?;
    let out = pin_in(&tx, user, p, drop).await;
    match out {
        Ok(Pinned::Pins(pins)) => {
            tx.commit().await.map_err(|e| internal("commit", e))?;
            Ok(Pinned::Pins(pins))
        }
        other => {
            let _ = tx.rollback().await;
            other
        }
    }
}

async fn pin_in<E>(tx: &E, user: &str, p: &Pin, drop: &[Pin]) -> Result<Pinned>
where
    E: stormbreaker::aio::AsyncExecutor
        + stormbreaker::shard::Reaches<stormbreaker::shard::Unsharded>
        + ?Sized,
{
    for d in drop {
        unpin_in(tx, user, d).await?;
    }
    let rows = tables::SolutionPin::query()
        .filter(tables::SolutionPin::USER_ID.eq(user.to_owned()))
        .order_by(tables::SolutionPin::POSITION.asc())
        .for_update()
        .all_async(tx)
        .await
        .map_err(|e| internal("pin solution", e))?;
    let mut last = 0;
    for r in &rows {
        if r.kind == p.kind && r.ref_ == p.r#ref {
            return Ok(Pinned::Pins(pins_in(tx, user).await?));
        }
        last = last.max(r.position);
    }
    if rows.len() >= MAX_PINS {
        return Ok(Pinned::TooMany);
    }
    let mut row = tables::SolutionPin {
        user_id: user.to_owned(),
        kind: p.kind.clone(),
        ref_: p.r#ref.clone(),
        position: last.saturating_add(1),
    };
    row.insert_async(tx)
        .await
        .map_err(|e| internal("pin solution", e))?;
    Ok(Pinned::Pins(pins_in(tx, user).await?))
}

/// The pins left.
pub async fn unpin(db: &AsyncPgDb, user: &str, p: &Pin) -> Result<Vec<Pin>> {
    unpin_in(db, user, p).await?;
    pins_in(db, user).await
}

/// A jsonb value as PostgreSQL prints it, which is what Go's raw
/// `json.RawMessage` of a jsonb column holds: keys shorter first, then in
/// byte order; ", " and ": " between; numbers without an exponent.
pub fn jsonb_text(v: &Value) -> String {
    let mut out = String::new();
    put_jsonb(&mut out, v);
    out
}

fn put_jsonb(out: &mut String, v: &Value) {
    match v {
        Value::Null => out.push_str("null"),
        Value::Bool(b) => out.push_str(if *b { "true" } else { "false" }),
        Value::Number(n) => {
            if let Some(i) = n.as_i64() {
                out.push_str(&i.to_string());
            } else if let Some(u) = n.as_u64() {
                out.push_str(&u.to_string());
            } else {
                let f = n.as_f64().unwrap_or(0.0);
                // numeric has no negative zero.
                if f == 0.0 {
                    out.push('0');
                } else {
                    out.push_str(&f.to_string());
                }
            }
        }
        Value::String(s) => put_jsonb_string(out, s),
        Value::Array(a) => {
            out.push('[');
            for (i, x) in a.iter().enumerate() {
                if i > 0 {
                    out.push_str(", ");
                }
                put_jsonb(out, x);
            }
            out.push(']');
        }
        Value::Object(m) => {
            let mut keys: Vec<&String> = m.keys().collect();
            keys.sort_by(|a, b| {
                a.len()
                    .cmp(&b.len())
                    .then_with(|| a.as_bytes().cmp(b.as_bytes()))
            });
            out.push('{');
            for (i, k) in keys.iter().enumerate() {
                if i > 0 {
                    out.push_str(", ");
                }
                put_jsonb_string(out, k);
                out.push_str(": ");
                if let Some(x) = m.get(*k) {
                    put_jsonb(out, x);
                }
            }
            out.push('}');
        }
    }
}

/// PostgreSQL's `escape_json`.
fn put_jsonb_string(out: &mut String, s: &str) {
    out.push('"');
    for c in s.chars() {
        match c {
            '\u{8}' => out.push_str("\\b"),
            '\u{c}' => out.push_str("\\f"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            c if (c as u32) < 0x20 => out.push_str(&format!("\\u{:04x}", c as u32)),
            c => out.push(c),
        }
    }
    out.push('"');
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::panic)]
mod tests {
    use super::*;

    #[test]
    fn prints_jsonb_as_postgres_does() {
        // What PostgreSQL 16 printed for this value, read back.
        let v: Value = serde_json::from_str(
            r#"{"b":1e-07,"aa":[1,2.5,{"z":"<&>é\u0001\n\""}],"a":1e21,"c":-0,"d":0.1,"é":true,"ab":null}"#,
        )
        .unwrap();
        assert_eq!(
            jsonb_text(&v),
            r#"{"a": 1000000000000000000000, "b": 0.0000001, "c": 0, "d": 0.1, "aa": [1, 2.5, {"z": "<&>é\u0001\n\""}], "ab": null, "é": true}"#
        );
    }

    #[test]
    fn names_list_files() {
        assert_eq!(
            list_path("/d", "s", "Price List-2 é"),
            Path::new("/d/solutions/s/list-price_list_2__.csv")
        );
    }
}
