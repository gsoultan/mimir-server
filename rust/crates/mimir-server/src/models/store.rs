// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! Models, their versions, trials and cases, training runs and example files,
//! through stormbreaker.

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use chrono::{DateTime, Duration, DurationRound, Utc};
use kakarot::Error;
use mimir_store as tables;
use serde_json::Value;
use stormbreaker::aio::{AsyncCrud, AsyncDatabase, AsyncTransaction};
use stormbreaker::driver::postgres::AsyncPgDb;
use stormbreaker::prelude::*;
use stormbreaker::Assign;

use super::archs::Registry;
use super::proto;
use super::weights::{self, link_or_copy};
use crate::accounts::store::new_id;
use crate::auth::internal;
use crate::files::{self, aside};
use crate::light::light;

pub const JOB_QUEUED: i32 = 1;
pub const JOB_RUNNING: i32 = 2;
pub const JOB_SUCCEEDED: i32 = 3;

pub(super) const VERSION_UPLOADED: i32 = 1;
pub(super) const VERSION_TRAINED: i32 = 2;

/// Twice this many versions are listed.
pub const KEPT_VERSIONS: u64 = 20;

const MAX_KNOWN_ANSWERS: u64 = 1000;
pub const MAX_TEST_QUESTIONS: u64 = 500;

pub(super) fn db_err(what: &'static str) -> impl Fn(stormbreaker::Error) -> Error {
    move |e| internal(what, e)
}

fn is_foreign_key(e: &stormbreaker::Error) -> bool {
    matches!(
        e,
        stormbreaker::Error::Constraint(c) if matches!(c.kind, stormbreaker::ConstraintKind::ForeignKey)
    )
}

/// The time as the database keeps it, to the millisecond.
pub fn now() -> DateTime<Utc> {
    ms(Utc::now())
}

fn ms(t: DateTime<Utc>) -> DateTime<Utc> {
    t.duration_trunc(Duration::milliseconds(1)).unwrap_or(t)
}

/// A model's live weights.
pub fn weights_path(data: &str, id: &str) -> PathBuf {
    Path::new(data).join("models").join(format!("{id}.mim"))
}

/// A version's weights.
pub fn version_path(data: &str, id: &str) -> PathBuf {
    Path::new(data)
        .join("models")
        .join("versions")
        .join(format!("{id}.mim"))
}

/// What a run keeps while it learns.
pub fn job_dir(data: &str, id: &str) -> PathBuf {
    Path::new(data).join("training").join(id)
}

/// One model.
pub async fn model(db: &AsyncPgDb, id: &str) -> Result<Option<tables::MlModel>, Error> {
    tables::MlModel::query()
        .filter(tables::MlModel::ID.eq(id.to_owned()))
        .first_async(db)
        .await
        .map_err(db_err("get model"))
}

/// The most models listed of a team, the newest.
const MOST_MODELS: u64 = 1000;

/// A team's models, newest first.
pub async fn models(db: &AsyncPgDb, team: &str) -> Result<Vec<tables::MlModel>, Error> {
    tables::MlModel::query()
        .filter(tables::MlModel::TEAM_ID.eq(Some(team.to_owned())))
        .order_by(tables::MlModel::CREATE_TIME.desc())
        .order_by(tables::MlModel::ID.desc())
        .limit(MOST_MODELS)
        .all_async(db)
        .await
        .map_err(db_err("list models"))
}

/// What it takes to find a model by its name, or to say what it is called.
#[derive(Model, Debug, Clone, PartialEq)]
#[storm(table = "models")]
pub struct Named {
    #[storm(primary_key)]
    pub id: String,
    pub name: String,
    pub architecture: String,
    pub create_time: DateTime<Utc>,
    pub team_id: Option<String>,
}

/// The names of the models of [`models`], in the same order.
pub async fn named(db: &AsyncPgDb, team: &str) -> Result<Vec<Named>, Error> {
    Named::query()
        .filter(Named::TEAM_ID.eq(Some(team.to_owned())))
        .order_by(Named::CREATE_TIME.desc())
        .order_by(Named::ID.desc())
        .limit(MOST_MODELS)
        .all_async(db)
        .await
        .map_err(db_err("list the names of models"))
}

light! {
    /// A model as a list of them reads it. The values its columns may have
    /// can take hundreds of kilobytes, and a page that lists models shows
    /// neither them nor its features.
    struct Brief of MlModel in "models" {
        name: String,
        description: String,
        architecture: String,
        size_bytes: i64,
        sha256: String,
        create_time: DateTime<Utc>,
        update_time: DateTime<Utc>,
        input_shape: Vec<i64>,
        labels: Vec<String>,
        job_id: String,
        accuracy: f64,
        team_id: Option<String>,
        worker_id: String,
        instructions: String,
        temperature: f64,
        max_tokens: i32,
        on_device: bool,
        version_id: String,
        base_model_id: String,
        trial_version_id: String,
        trial_share: i32,
        trial_shadow: bool,
        trial_start: Option<DateTime<Utc>>,
        new_version_share: i32,
        renew_every_seconds: i64,
        renew_use: i32,
        renew_warned_for: Option<DateTime<Utc>>,
        cutoff_label: String,
        cutoff_percent: i32,
        review_below: i32,
        retrain_on_alert: bool,
        piece: i64,
        shown: i32,
    } without {
        columns: Value::Null,
        features: Vec::new(),
    }
}

/// The models of [`models`] without their columns and features: to be shown,
/// never to be asked or remembered.
pub(super) async fn models_in_brief(
    db: &AsyncPgDb,
    team: &str,
) -> Result<Vec<tables::MlModel>, Error> {
    let all = Brief::query()
        .filter(Brief::TEAM_ID.eq(Some(team.to_owned())))
        .order_by(Brief::CREATE_TIME.desc())
        .order_by(Brief::ID.desc())
        .limit(MOST_MODELS)
        .all_async(db)
        .await
        .map_err(db_err("list models"))?;
    Ok(all.into_iter().map(Into::into).collect())
}

/// The models with these ids, in no order.
pub(super) async fn models_by_id(
    db: &AsyncPgDb,
    ids: &[String],
) -> Result<Vec<tables::MlModel>, Error> {
    tables::MlModel::query()
        .filter(tables::MlModel::ID.is_in(ids.iter().cloned()))
        .all_async(db)
        .await
        .map_err(db_err("list models"))
}

/// The model types people described, with the built-in ones.
pub async fn registry(db: &AsyncPgDb) -> Result<Registry, Error> {
    let rows = tables::Architecture::query()
        .order_by(tables::Architecture::NAME.asc())
        .limit(1000)
        .all_async(db)
        .await
        .map_err(db_err("list architectures"))?;
    Ok(Registry::new(&rows))
}

/// Changes a model's row, and reads it back; None when there is no such model.
pub async fn set_model(
    db: &AsyncPgDb,
    id: &str,
    sets: Vec<Assign<tables::MlModel>>,
) -> Result<Option<tables::MlModel>, Error> {
    let n = tables::MlModel::query()
        .filter(tables::MlModel::ID.eq(id.to_owned()))
        .update_async(db, sets)
        .await
        .map_err(db_err("update model"))?;
    if n == 0 {
        return Ok(None);
    }
    model(db, id).await
}

light! {
    /// A version as a list of a model's reads it. Each has the values that
    /// the model's columns may have, as the model has, and no list shows
    /// them.
    struct ListedVersion of ModelVersion in "model_versions" {
        create_time: DateTime<Utc>,
        model_id: String,
        number: i32,
        source: i32,
        size_bytes: i64,
        sha256: String,
        input_shape: Vec<i64>,
        labels: Vec<String>,
        job_id: String,
        accuracy: f64,
        note: String,
        piece: i64,
        shown: i32,
    } without {
        columns: Value::Null,
        features: Vec::new(),
    }
}

/// A model's versions, newest first, without their columns and features.
pub async fn versions(db: &AsyncPgDb, model_id: &str) -> Result<Vec<tables::ModelVersion>, Error> {
    let all = ListedVersion::query()
        .filter(ListedVersion::MODEL_ID.eq(model_id.to_owned()))
        .order_by(ListedVersion::NUMBER.desc())
        .limit(KEPT_VERSIONS * 2)
        .all_async(db)
        .await
        .map_err(db_err("list versions"))?;
    Ok(all.into_iter().map(Into::into).collect())
}

/// One of a model's versions.
pub async fn version(
    db: &AsyncPgDb,
    model_id: &str,
    id: &str,
) -> Result<Option<tables::ModelVersion>, Error> {
    let v = tables::ModelVersion::query()
        .filter(tables::ModelVersion::ID.eq(id.to_owned()))
        .first_async(db)
        .await
        .map_err(db_err("get version"))?;
    Ok(v.filter(|v| v.model_id == model_id))
}

pub async fn lock_model<E>(tx: &E, id: &str) -> Result<Option<tables::MlModel>, Error>
where
    E: stormbreaker::aio::AsyncExecutor
        + stormbreaker::shard::Reaches<stormbreaker::shard::Unsharded>
        + ?Sized,
{
    tables::MlModel::query()
        .filter(tables::MlModel::ID.eq(id.to_owned()))
        .for_update()
        .first_async(tx)
        .await
        .map_err(db_err("lock model"))
}

/// A model from before versions were kept gets its weights kept as version 1.
/// None when the model is gone.
pub async fn ensure_version(
    db: &AsyncPgDb,
    data: &str,
    m: tables::MlModel,
) -> Result<Option<tables::MlModel>, Error> {
    if !m.version_id.is_empty() {
        return Ok(Some(m));
    }
    let id = new_id();
    let path = version_path(data, &id);
    let (from, to) = (weights_path(data, &m.id), path.clone());
    aside(move || link_or_copy(&from, &to))
        .await
        .map_err(|e| internal("keep version", e))?;
    let tx = db.begin().await.map_err(db_err("begin"))?;
    let done = keep_first_version(&tx, &m.id, &id).await;
    let kept = matches!(done, Ok(Kept::Now(_)));
    let out = match done {
        Ok(k) => match tx.commit().await {
            Ok(()) => Ok(k),
            Err(e) => Err(internal("commit", e)),
        },
        Err(e) => {
            let _ = tx.rollback().await;
            Err(e)
        }
    };
    if !kept || out.is_err() {
        aside(move || weights::remove(&[path])).await;
    }
    match out? {
        Kept::Now(m) | Kept::Before(m) => Ok(Some(*m)),
        Kept::Missing => Ok(None),
    }
}

enum Kept {
    Now(Box<tables::MlModel>),
    /// Another call recorded it first.
    Before(Box<tables::MlModel>),
    Missing,
}

async fn keep_first_version<E>(tx: &E, model_id: &str, id: &str) -> Result<Kept, Error>
where
    E: stormbreaker::aio::AsyncExecutor
        + stormbreaker::shard::Reaches<stormbreaker::shard::Unsharded>
        + ?Sized,
{
    let Some(mut r) = lock_model(tx, model_id).await? else {
        return Ok(Kept::Missing);
    };
    if !r.version_id.is_empty() {
        return Ok(Kept::Before(Box::new(r)));
    }
    let mut v = tables::ModelVersion {
        id: id.to_owned(),
        create_time: ms(r.update_time),
        model_id: r.id.clone(),
        number: 1,
        source: if r.job_id.is_empty() {
            VERSION_UPLOADED
        } else {
            VERSION_TRAINED
        },
        size_bytes: r.size_bytes,
        sha256: r.sha256.clone(),
        input_shape: r.input_shape.clone(),
        labels: r.labels.clone(),
        features: r.features.clone(),
        columns: proto::columns_doc(&proto::columns(&r.columns, &r.features)),
        job_id: r.job_id.clone(),
        accuracy: r.accuracy,
        note: String::new(),
        piece: r.piece,
        shown: r.shown,
    };
    v.insert_async(tx).await.map_err(db_err("insert version"))?;
    tables::MlModel::query()
        .filter(tables::MlModel::ID.eq(model_id.to_owned()))
        .update_async(tx, vec![tables::MlModel::VERSION_ID.set(id.to_owned())])
        .await
        .map_err(db_err("set version"))?;
    r.version_id = id.to_owned();
    Ok(Kept::Now(Box::new(r)))
}

/// What deleting a version came to.
pub enum VersionDelete {
    Done,
    /// The model answers with it, or tries it.
    InUse,
    NoModel,
    NoVersion,
}

/// A version neither live nor tried, and its weights.
pub async fn delete_version(
    db: &AsyncPgDb,
    data: &str,
    model_id: &str,
    version_id: &str,
) -> Result<VersionDelete, Error> {
    let tx = db.begin().await.map_err(db_err("begin"))?;
    let done = delete_version_in(&tx, model_id, version_id).await;
    match done {
        Ok(VersionDelete::Done) => {
            tx.commit().await.map_err(db_err("commit"))?;
            let path = version_path(data, version_id);
            aside(move || weights::remove(&[path])).await;
            Ok(VersionDelete::Done)
        }
        Ok(other) => {
            let _ = tx.rollback().await;
            Ok(other)
        }
        Err(e) => {
            let _ = tx.rollback().await;
            Err(e)
        }
    }
}

async fn delete_version_in<E>(tx: &E, model_id: &str, id: &str) -> Result<VersionDelete, Error>
where
    E: stormbreaker::aio::AsyncExecutor
        + stormbreaker::shard::Reaches<stormbreaker::shard::Unsharded>
        + ?Sized,
{
    let Some(r) = lock_model(tx, model_id).await? else {
        return Ok(VersionDelete::NoModel);
    };
    if r.version_id == id || r.trial_version_id == id {
        return Ok(VersionDelete::InUse);
    }
    let n = tables::ModelVersion::query()
        .filter(tables::ModelVersion::ID.eq(id.to_owned()))
        .delete_async(tx)
        .await
        .map_err(db_err("delete version"))?;
    Ok(if n == 0 {
        VersionDelete::NoVersion
    } else {
        VersionDelete::Done
    })
}

/// The model tries version `v` on `share` percent of its questions, or on a
/// copy of each when `shadow`. None when the model is gone.
pub async fn start_trial(
    db: &AsyncPgDb,
    data: &str,
    model_id: &str,
    v: &tables::ModelVersion,
    share: i32,
    shadow: bool,
) -> Result<Option<tables::MlModel>, Error> {
    if let Err(e) = std::fs::metadata(version_path(data, &v.id)) {
        return Err(internal("version weights", e));
    }
    let share = if shadow { 0 } else { share };
    let tx = db.begin().await.map_err(db_err("begin"))?;
    let done = async {
        if lock_model(&tx, model_id).await?.is_none() {
            return Ok(false);
        }
        tables::MlModel::query()
            .filter(tables::MlModel::ID.eq(model_id.to_owned()))
            .update_async(
                &tx,
                vec![
                    tables::MlModel::TRIAL_VERSION_ID.set(v.id.clone()),
                    tables::MlModel::TRIAL_SHARE.set(share),
                    tables::MlModel::TRIAL_SHADOW.set(shadow),
                    tables::MlModel::TRIAL_START.set(Some(now())),
                ],
            )
            .await
            .map_err(db_err("start trial"))?;
        Ok::<bool, Error>(true)
    }
    .await;
    match done {
        Ok(true) => tx.commit().await.map_err(db_err("commit"))?,
        Ok(false) => {
            let _ = tx.rollback().await;
            return Ok(None);
        }
        Err(e) => {
            let _ = tx.rollback().await;
            return Err(e);
        }
    }
    model(db, model_id).await
}

/// The live version answers every question again. `None` when the model is
/// gone.
pub async fn stop_trial(db: &AsyncPgDb, model_id: &str) -> Result<Option<tables::MlModel>, Error> {
    let none = vec![
        tables::MlModel::TRIAL_VERSION_ID.set(String::new()),
        tables::MlModel::TRIAL_SHARE.set(0),
        tables::MlModel::TRIAL_SHADOW.set(false),
        tables::MlModel::TRIAL_START.set(None),
    ];
    set_model(db, model_id, none).await
}

/// What one version answered since a time.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Tally {
    pub answers: i64,
    pub feedback: i64,
    pub correct: i64,
    pub shadow: i64,
    pub agree: i64,
}

/// Each version's answers since `since`.
pub async fn tallies(
    db: &AsyncPgDb,
    model_id: &str,
    since: DateTime<Utc>,
) -> Result<HashMap<String, Tally>, Error> {
    let base = || {
        tables::Answer::query()
            .filter(tables::Answer::MODEL_ID.eq(model_id.to_owned()))
            .filter(tables::Answer::CREATE_TIME.ge(since))
    };
    let mut out: HashMap<String, Tally> = HashMap::new();
    let count = |q: stormbreaker::Select<tables::Answer>| async move {
        q.count_by_async(db, tables::Answer::VERSION_ID)
            .await
            .map_err(db_err("trial tallies"))
    };
    for (v, n) in count(base()).await? {
        out.entry(v).or_default().answers = n;
    }
    for (v, n) in count(base().filter(tables::Answer::FEEDBACK_TIME.is_not_null())).await? {
        out.entry(v).or_default().feedback = n;
    }
    for (v, n) in count(base().filter(tables::Answer::CORRECT.eq(true))).await? {
        out.entry(v).or_default().correct = n;
    }
    for (v, n) in count(base().filter(tables::Answer::AGREES.eq(true))).await? {
        out.entry(v).or_default().agree = n;
    }
    for (v, n) in count(base().filter(tables::Answer::SHADOW_OF.ne(String::new()))).await? {
        out.entry(v).or_default().shadow = n;
    }
    Ok(out)
}

/// The UTC day a time falls on.
pub fn day(t: DateTime<Utc>) -> DateTime<Utc> {
    t.duration_trunc(Duration::days(1)).unwrap_or(t)
}

/// Its days from the one `since` falls on.
pub async fn answer_days(
    db: &AsyncPgDb,
    model_id: &str,
    since: DateTime<Utc>,
) -> Result<Vec<tables::AnswerDay>, Error> {
    tables::AnswerDay::query()
        .filter(tables::AnswerDay::MODEL_ID.eq(model_id.to_owned()))
        .filter(tables::AnswerDay::DAY.ge(day(since)))
        .order_by(tables::AnswerDay::DAY.asc())
        .order_by(tables::AnswerDay::MODEL_ID.asc())
        .limit(100_000)
        .all_async(db)
        .await
        .map_err(db_err("answer days"))
}

pub async fn data_check(
    db: &AsyncPgDb,
    model_id: &str,
) -> Result<Option<tables::DataCheck>, Error> {
    tables::DataCheck::query()
        .filter(tables::DataCheck::MODEL_ID.eq(model_id.to_owned()))
        .first_async(db)
        .await
        .map_err(db_err("get data check"))
}

pub async fn known_answers(
    db: &AsyncPgDb,
    model_id: &str,
) -> Result<Vec<tables::KnownAnswer>, Error> {
    tables::KnownAnswer::query()
        .filter(tables::KnownAnswer::MODEL_ID.eq(model_id.to_owned()))
        .order_by(tables::KnownAnswer::CREATE_TIME.asc())
        .order_by(tables::KnownAnswer::ID.asc())
        .limit(MAX_KNOWN_ANSWERS)
        .all_async(db)
        .await
        .map_err(db_err("list known answers"))
}

/// A new one, or a change to one, which keeps its hits.
pub async fn save_known_answer(
    db: &AsyncPgDb,
    k: NewCase<'_>,
) -> Result<CaseWrite<tables::KnownAnswer>, Error> {
    type T = tables::KnownAnswer;
    if k.id.is_empty() {
        let n = T::query()
            .filter(T::MODEL_ID.eq(k.model_id.to_owned()))
            .count_async(db)
            .await
            .map_err(db_err("count known answers"))?;
        if u64::try_from(n).unwrap_or(0) >= MAX_KNOWN_ANSWERS {
            return Ok(CaseWrite::TooMany);
        }
        let mut row = T {
            id: new_id(),
            create_time: now(),
            model_id: k.model_id.to_owned(),
            match_: fields_doc(k.fields),
            label: k.label.to_owned(),
            value: k.value,
            note: k.note.to_owned(),
            hits: 0,
            last_hit_time: None,
            created_by: k.created_by.to_owned(),
        };
        return match row.insert_async(db).await {
            Ok(()) => Ok(CaseWrite::Done(Box::new(row))),
            Err(e) if is_foreign_key(&e) => Ok(CaseWrite::NoModel),
            Err(e) => Err(internal("add known answer", e)),
        };
    }
    let Some(mut was) = known_answer(db, k.model_id, k.id).await? else {
        return Ok(CaseWrite::NotFound);
    };
    let n = T::query()
        .filter(T::ID.eq(k.id.to_owned()))
        .update_async(
            db,
            vec![
                T::MATCH_.set(fields_doc(k.fields)),
                T::LABEL.set(k.label.to_owned()),
                T::VALUE.set(k.value),
                T::NOTE.set(k.note.to_owned()),
            ],
        )
        .await
        .map_err(db_err("change known answer"))?;
    if n == 0 {
        return Ok(CaseWrite::NotFound);
    }
    was.match_ = fields_doc(k.fields);
    was.label = k.label.to_owned();
    was.value = k.value;
    was.note = k.note.to_owned();
    Ok(CaseWrite::Done(Box::new(was)))
}

/// One of a model's known answers.
async fn known_answer(
    db: &AsyncPgDb,
    model_id: &str,
    id: &str,
) -> Result<Option<tables::KnownAnswer>, Error> {
    let k = tables::KnownAnswer::query()
        .filter(tables::KnownAnswer::ID.eq(id.to_owned()))
        .first_async(db)
        .await
        .map_err(db_err("get known answer"))?;
    Ok(k.filter(|k| k.model_id == model_id))
}

/// False when the model has no such one.
pub async fn delete_known_answer(db: &AsyncPgDb, model_id: &str, id: &str) -> Result<bool, Error> {
    if known_answer(db, model_id, id).await?.is_none() {
        return Ok(false);
    }
    let n = tables::KnownAnswer::query()
        .filter(tables::KnownAnswer::ID.eq(id.to_owned()))
        .delete_async(db)
        .await
        .map_err(db_err("delete known answer"))?;
    Ok(n > 0)
}

pub async fn test_questions(
    db: &AsyncPgDb,
    model_id: &str,
) -> Result<Vec<tables::TestQuestion>, Error> {
    tables::TestQuestion::query()
        .filter(tables::TestQuestion::MODEL_ID.eq(model_id.to_owned()))
        .order_by(tables::TestQuestion::CREATE_TIME.asc())
        .order_by(tables::TestQuestion::ID.asc())
        .limit(MAX_TEST_QUESTIONS)
        .all_async(db)
        .await
        .map_err(db_err("list test questions"))
}

fn fields_doc(f: &std::collections::BTreeMap<String, String>) -> Value {
    Value::Object(
        f.iter()
            .map(|(k, v)| (k.clone(), Value::String(v.clone())))
            .collect(),
    )
}

/// What saving a known answer or a test question came to.
pub enum CaseWrite<T> {
    Done(Box<T>),
    NotFound,
    TooMany,
    NoModel,
}

/// A known answer or test question to save: a new one when `id` is empty.
pub struct NewCase<'a> {
    pub id: &'a str,
    pub model_id: &'a str,
    pub fields: &'a std::collections::BTreeMap<String, String>,
    pub label: &'a str,
    pub value: f64,
    pub note: &'a str,
    pub created_by: &'a str,
}

pub async fn save_test_question(
    db: &AsyncPgDb,
    q: NewCase<'_>,
) -> Result<CaseWrite<tables::TestQuestion>, Error> {
    if q.id.is_empty() {
        let n = tables::TestQuestion::query()
            .filter(tables::TestQuestion::MODEL_ID.eq(q.model_id.to_owned()))
            .count_async(db)
            .await
            .map_err(db_err("count test questions"))?;
        if u64::try_from(n).unwrap_or(0) >= MAX_TEST_QUESTIONS {
            return Ok(CaseWrite::TooMany);
        }
        let mut row = tables::TestQuestion {
            id: new_id(),
            create_time: now(),
            model_id: q.model_id.to_owned(),
            fields: fields_doc(q.fields),
            label: q.label.to_owned(),
            value: q.value,
            note: q.note.to_owned(),
            created_by: q.created_by.to_owned(),
        };
        return match row.insert_async(db).await {
            Ok(()) => Ok(CaseWrite::Done(Box::new(row))),
            Err(e) if is_foreign_key(&e) => Ok(CaseWrite::NoModel),
            Err(e) => Err(internal("add test question", e)),
        };
    }
    let Some(mut was) = test_question(db, q.model_id, q.id).await? else {
        return Ok(CaseWrite::NotFound);
    };
    let n = tables::TestQuestion::query()
        .filter(tables::TestQuestion::ID.eq(q.id.to_owned()))
        .update_async(
            db,
            vec![
                tables::TestQuestion::FIELDS.set(fields_doc(q.fields)),
                tables::TestQuestion::LABEL.set(q.label.to_owned()),
                tables::TestQuestion::VALUE.set(q.value),
                tables::TestQuestion::NOTE.set(q.note.to_owned()),
            ],
        )
        .await
        .map_err(db_err("change test question"))?;
    if n == 0 {
        return Ok(CaseWrite::NotFound);
    }
    was.fields = fields_doc(q.fields);
    was.label = q.label.to_owned();
    was.value = q.value;
    was.note = q.note.to_owned();
    Ok(CaseWrite::Done(Box::new(was)))
}

/// One of a model's test questions.
async fn test_question(
    db: &AsyncPgDb,
    model_id: &str,
    id: &str,
) -> Result<Option<tables::TestQuestion>, Error> {
    let q = tables::TestQuestion::query()
        .filter(tables::TestQuestion::ID.eq(id.to_owned()))
        .first_async(db)
        .await
        .map_err(db_err("get test question"))?;
    Ok(q.filter(|q| q.model_id == model_id))
}

/// False when the model has no such question.
pub async fn delete_test_question(db: &AsyncPgDb, model_id: &str, id: &str) -> Result<bool, Error> {
    if test_question(db, model_id, id).await?.is_none() {
        return Ok(false);
    }
    let n = tables::TestQuestion::query()
        .filter(tables::TestQuestion::ID.eq(id.to_owned()))
        .delete_async(db)
        .await
        .map_err(db_err("delete test question"))?;
    Ok(n > 0)
}

/// One training run.
pub async fn job(db: &AsyncPgDb, id: &str) -> Result<Option<tables::TrainingJob>, Error> {
    tables::TrainingJob::query()
        .filter(tables::TrainingJob::ID.eq(id.to_owned()))
        .first_async(db)
        .await
        .map_err(db_err("get job"))
}

light! {
    /// A run as a list of them reads it. Its history and its report can
    /// take hundreds of kilobytes once read, and only the run's own page
    /// shows them.
    struct Listed of TrainingJob in "training_jobs" {
        name: String,
        description: String,
        architecture: String,
        dataset_id: String,
        epochs: i64,
        batch_size: i64,
        learning_rate: f64,
        hold_out: f64,
        status: i32,
        error: String,
        epoch: i64,
        step: i64,
        steps_per_epoch: i64,
        model_id: String,
        worker: String,
        created_by: String,
        create_time: DateTime<Utc>,
        start_time: Option<DateTime<Utc>>,
        end_time: Option<DateTime<Utc>>,
        repeat_seconds: i64,
        next_run: Option<DateTime<Utc>>,
        parent_id: String,
        base_model_id: String,
        note: String,
        team_id: Option<String>,
        run_on: String,
        layers: String,
        min_new_rows: i64,
        trained_rows: i64,
        check_time: Option<DateTime<Utc>>,
        check_note: String,
        start_from: String,
        balance: bool,
        rules: String,
        groups: i64,
        study_of: String,
        also: String,
        days_off: Value,
        workers: i64,
        fresh: bool,
        forecast_id: String,
        learn_all: bool,
        look_closely: i64,
        keep_together: String,
        accuracy: Option<f64>,
    } without {
        history: Value::Null,
        report: Value::Null,
    }
}

/// How many runs' histories are read at a time: of a hundred passes, each
/// takes some ten kilobytes.
const HISTORIES_AT_ONCE: usize = 20;

/// The most runs listed of a team, the newest.
const MOST_RUNS: u64 = 1000;

/// The newest `most` of the runs `which` picks, newest first, without their
/// histories and reports.
async fn newest(
    db: &AsyncPgDb,
    which: Pred<Listed>,
    most: u64,
) -> stormbreaker::Result<Vec<tables::TrainingJob>> {
    let runs = Listed::query()
        .filter(which)
        .order_by(Listed::CREATE_TIME.desc())
        .order_by(Listed::ID.desc())
        .limit(most)
        .all_async(db)
        .await?;
    Ok(runs.into_iter().map(Into::into).collect())
}

/// The histories of the runs with these ids, in no order.
pub async fn histories(
    db: &AsyncPgDb,
    ids: impl IntoIterator<Item = String>,
) -> stormbreaker::Result<Vec<(String, Value)>> {
    type J = tables::TrainingJob;
    J::query()
        .filter(J::ID.is_in(ids))
        .project_async(db, (J::ID, J::HISTORY))
        .await
}

/// These runs with their histories, which are read a few at a time.
async fn with_histories(
    db: &AsyncPgDb,
    mut runs: Vec<tables::TrainingJob>,
) -> stormbreaker::Result<Vec<tables::TrainingJob>> {
    for some in runs.chunks_mut(HISTORIES_AT_ONCE) {
        let read = histories(db, some.iter().map(|j| j.id.clone())).await?;
        let mut read: HashMap<String, Value> = read.into_iter().collect();
        for j in some {
            j.history = read.remove(&j.id).unwrap_or_default();
        }
    }
    Ok(runs)
}

/// A team's runs that aren't studies, newest first, without their histories
/// and reports.
pub(super) async fn jobs_in_brief(
    db: &AsyncPgDb,
    team: &str,
) -> Result<Vec<tables::TrainingJob>, Error> {
    let theirs = Listed::TEAM_ID.eq(Some(team.to_owned()));
    let which = theirs.and(Listed::STUDY_OF.eq(String::new()));
    newest(db, which, MOST_RUNS)
        .await
        .map_err(db_err("list jobs"))
}

/// A team's runs that aren't studies, newest first, without their reports.
pub async fn jobs(db: &AsyncPgDb, team: &str) -> Result<Vec<tables::TrainingJob>, Error> {
    let runs = jobs_in_brief(db, team).await?;
    with_histories(db, runs).await.map_err(db_err("list jobs"))
}

/// A run as the guess of how long another takes reads it.
#[derive(Model, Debug, Clone, PartialEq)]
#[storm(table = "training_jobs")]
pub struct Timed {
    #[storm(primary_key)]
    pub id: String,
    pub architecture: String,
    pub dataset_id: String,
    pub status: i32,
    pub worker: String,
    pub create_time: DateTime<Utc>,
    pub start_time: Option<DateTime<Utc>>,
    pub end_time: Option<DateTime<Utc>>,
    pub team_id: Option<String>,
    pub trained_rows: i64,
    pub study_of: String,
}

/// The runs of [`jobs`] as such a guess reads them, in the same order.
pub async fn timed(db: &AsyncPgDb, team: &str) -> Result<Vec<Timed>, Error> {
    Timed::query()
        .filter(Timed::TEAM_ID.eq(Some(team.to_owned())))
        .filter(Timed::STUDY_OF.eq(String::new()))
        .order_by(Timed::CREATE_TIME.desc())
        .order_by(Timed::ID.desc())
        .limit(MOST_RUNS)
        .all_async(db)
        .await
        .map_err(db_err("list the times of jobs"))
}

/// The newest study of a run.
pub async fn latest_study(db: &AsyncPgDb, id: &str) -> Result<Option<tables::TrainingJob>, Error> {
    tables::TrainingJob::query()
        .filter(tables::TrainingJob::STUDY_OF.eq(id.to_owned()))
        .order_by(tables::TrainingJob::CREATE_TIME.desc())
        .order_by(tables::TrainingJob::ID.desc())
        .first_async(db)
        .await
        .map_err(db_err("latest study"))
}

/// The dataset that the newest pass that continued a model learned from.
pub(super) async fn latest_examples(
    db: &AsyncPgDb,
    model_id: &str,
) -> Result<Option<String>, Error> {
    type J = tables::TrainingJob;
    let newest = J::query()
        .filter(J::BASE_MODEL_ID.eq(model_id.to_owned()))
        .order_by(J::CREATE_TIME.desc())
        .order_by(J::ID.desc())
        .limit(1)
        .pluck_async(db, J::DATASET_ID)
        .await
        .map_err(db_err("latest pass of model"))?;
    Ok(newest.into_iter().next())
}

/// The passes that continued a model, newest first, without their reports.
pub async fn passes_of(db: &AsyncPgDb, model_id: &str) -> Result<Vec<tables::TrainingJob>, Error> {
    let which = Listed::BASE_MODEL_ID.eq(model_id.to_owned());
    let passes = async { with_histories(db, newest(db, which, 100).await?).await };
    passes.await.map_err(db_err("passes of model"))
}

/// A run learns again every `seconds`, once `min_new_rows` are in; 0 stops it.
pub async fn set_repeat(
    db: &AsyncPgDb,
    id: &str,
    seconds: i64,
    min_new_rows: i64,
) -> Result<(), Error> {
    let next = (seconds > 0).then(|| now() + Duration::seconds(seconds));
    tables::TrainingJob::query()
        .filter(tables::TrainingJob::ID.eq(id.to_owned()))
        .update_async(
            db,
            vec![
                tables::TrainingJob::REPEAT_SECONDS.set(seconds),
                tables::TrainingJob::MIN_NEW_ROWS.set(min_new_rows),
                tables::TrainingJob::NEXT_RUN.set(next),
            ],
        )
        .await
        .map_err(db_err("set repeat"))?;
    Ok(())
}

pub async fn set_trained_rows(db: &AsyncPgDb, id: &str, rows: i64) -> Result<(), Error> {
    tables::TrainingJob::query()
        .filter(tables::TrainingJob::ID.eq(id.to_owned()))
        .update_async(db, vec![tables::TrainingJob::TRAINED_ROWS.set(rows)])
        .await
        .map_err(db_err("set trained rows"))?;
    Ok(())
}

/// A run that isn't running and its studies that aren't, then what it kept
/// while it learned; false when it is gone or running.
pub async fn delete_job(db: &AsyncPgDb, data: &str, id: &str) -> Result<bool, Error> {
    let tx = db.begin().await.map_err(db_err("begin"))?;
    let done = async {
        let found = tables::TrainingJob::query()
            .filter(tables::TrainingJob::ID.eq(id.to_owned()))
            .filter(tables::TrainingJob::STATUS.ne(JOB_RUNNING))
            .for_update()
            .first_async(&tx)
            .await
            .map_err(db_err("delete job"))?;
        if found.is_none() {
            return Ok(false);
        }
        let n = tables::TrainingJob::query()
            .filter(tables::TrainingJob::ID.eq(id.to_owned()))
            .delete_async(&tx)
            .await
            .map_err(db_err("delete job"))?;
        if n == 0 {
            return Ok(false);
        }
        tables::TrainingJob::query()
            .filter(tables::TrainingJob::STUDY_OF.eq(id.to_owned()))
            .filter(tables::TrainingJob::STATUS.ne(JOB_RUNNING))
            .delete_async(&tx)
            .await
            .map_err(db_err("delete job's studies"))?;
        Ok::<bool, Error>(true)
    }
    .await;
    match done {
        Ok(true) => tx.commit().await.map_err(db_err("commit"))?,
        Ok(false) => {
            let _ = tx.rollback().await;
            return Ok(false);
        }
        Err(e) => {
            let _ = tx.rollback().await;
            return Err(e);
        }
    }
    match files::remove([job_dir(data, id)]).await {
        Ok(()) => Ok(true),
        Err(e) => Err(internal("delete job files", e)),
    }
}

/// A model's newer example files, newest first.
pub async fn example_files(
    db: &AsyncPgDb,
    model_id: &str,
    limit: u64,
) -> Result<Vec<tables::ExampleFile>, Error> {
    tables::ExampleFile::query()
        .filter(tables::ExampleFile::MODEL_ID.eq(model_id.to_owned()))
        .order_by(tables::ExampleFile::CREATE_TIME.desc())
        .order_by(tables::ExampleFile::ID.desc())
        .limit(limit)
        .all_async(db)
        .await
        .map_err(db_err("example files"))
}

/// The file a pass of a model learned from.
pub async fn example_file_of(
    db: &AsyncPgDb,
    model_id: &str,
    job_id: &str,
) -> Result<Option<tables::ExampleFile>, Error> {
    if model_id.is_empty() || job_id.is_empty() {
        return Ok(None);
    }
    tables::ExampleFile::query()
        .filter(tables::ExampleFile::MODEL_ID.eq(model_id.to_owned()))
        .filter(tables::ExampleFile::JOB_ID.eq(job_id.to_owned()))
        .first_async(db)
        .await
        .map_err(db_err("example file of"))
}

/// The models that expect newer files, in every team, without their columns
/// and features.
pub async fn renewing(db: &AsyncPgDb) -> Result<Vec<tables::MlModel>, Error> {
    let all = Brief::query()
        .filter(Brief::RENEW_EVERY_SECONDS.gt(0))
        .order_by(Brief::ID.asc())
        .limit(10_000)
        .all_async(db)
        .await
        .map_err(db_err("renewing models"))?;
    Ok(all.into_iter().map(Into::into).collect())
}

/// Records that a model's file due at `due` is late; false when that was
/// already, here or by another server, so each late file is told of once.
pub async fn claim_renew_warning(
    db: &AsyncPgDb,
    model_id: &str,
    due: DateTime<Utc>,
) -> Result<bool, Error> {
    let told = tables::MlModel::RENEW_WARNED_FOR;
    let claimed = tables::MlModel::query()
        .filter(tables::MlModel::ID.eq(model_id.to_owned()))
        .filter(told.is_null().or(told.lt(Some(due))))
        .update_async(db, vec![told.set(Some(due))])
        .await
        .map_err(db_err("claim renew warning"))?;
    Ok(claimed > 0)
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::panic)]
mod tests {
    use super::*;

    #[test]
    fn days_are_utc_days() {
        let t = DateTime::parse_from_rfc3339("2026-03-04T23:59:59.999+05:00")
            .unwrap()
            .with_timezone(&Utc);
        assert_eq!(day(t).to_rfc3339(), "2026-03-04T00:00:00+00:00");
    }
}
