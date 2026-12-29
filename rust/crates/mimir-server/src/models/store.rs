// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! Models, their versions, trials and cases, training runs and example
//! files, through stormbreaker, as internal/store's store.go, versions.go,
//! trials.go, cases.go, answers.go, datachecks.go, renew.go and
//! training.go read and write them.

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
use crate::accounts::store::new_id;
use crate::auth::internal;

// Go's `JobRunning` and `JobSucceeded`.
pub const JOB_QUEUED: i32 = 1;
pub const JOB_RUNNING: i32 = 2;
pub const JOB_SUCCEEDED: i32 = 3;

// Go's `VersionUploaded` and `VersionTrained`.
const VERSION_UPLOADED: i32 = 1;
const VERSION_TRAINED: i32 = 2;

/// Go's `KeptVersions`: twice this many versions are listed.
const KEPT_VERSIONS: u64 = 20;

/// Go's `MaxKnownAnswers` and `MaxTestQuestions`.
const MAX_KNOWN_ANSWERS: u64 = 1000;
pub const MAX_TEST_QUESTIONS: u64 = 500;

/// Go's `tempPrefix`: what a file being written is called until it is
/// whole.
const TEMP_PREFIX: &str = ".upload-";

fn db_err(what: &'static str) -> impl Fn(stormbreaker::Error) -> Error {
    move |e| internal(what, e)
}

fn is_foreign_key(e: &stormbreaker::Error) -> bool {
    matches!(
        e,
        stormbreaker::Error::Constraint(c) if matches!(c.kind, stormbreaker::ConstraintKind::ForeignKey)
    )
}

/// Go's `now`: the time as the database keeps it, to the millisecond.
pub fn now() -> DateTime<Utc> {
    ms(Utc::now())
}

fn ms(t: DateTime<Utc>) -> DateTime<Utc> {
    t.duration_trunc(Duration::milliseconds(1)).unwrap_or(t)
}

/// Go's `path`: a model's live weights.
pub fn weights_path(data: &str, id: &str) -> PathBuf {
    Path::new(data).join("models").join(format!("{id}.mim"))
}

/// Go's `versionPath`: a version's weights.
pub fn version_path(data: &str, id: &str) -> PathBuf {
    Path::new(data)
        .join("models")
        .join("versions")
        .join(format!("{id}.mim"))
}

/// Go's `JobDir`: what a run keeps while it learns.
pub fn job_dir(data: &str, id: &str) -> PathBuf {
    Path::new(data).join("training").join(id)
}

/// Go's `linkOrCopy`: dst becomes src, by a hard link when it can, else a
/// copy, and never shows half written.
pub fn link_or_copy(src: &Path, dst: &Path) -> std::io::Result<()> {
    let dir = dst.parent().unwrap_or(Path::new("."));
    std::fs::create_dir_all(dir)?;
    let mut b = [0u8; 8];
    getrandom::fill(&mut b).map_err(|e| std::io::Error::other(e.to_string()))?;
    let tmp = dir.join(format!("{TEMP_PREFIX}{}", u64::from_le_bytes(b)));
    if std::fs::hard_link(src, &tmp).is_err() {
        let copied = std::fs::copy(src, &tmp)
            .and_then(|_| std::fs::File::open(&tmp))
            .and_then(|f| f.sync_all());
        if let Err(e) = copied {
            let _ = std::fs::remove_file(&tmp);
            return Err(e);
        }
    }
    if let Err(e) = std::fs::rename(&tmp, dst) {
        let _ = std::fs::remove_file(&tmp);
        return Err(e);
    }
    Ok(())
}

/// One model. Go's `Get`.
pub async fn model(db: &AsyncPgDb, id: &str) -> Result<Option<tables::MlModel>, Error> {
    tables::MlModel::query()
        .filter(tables::MlModel::ID.eq(id.to_owned()))
        .first_async(db)
        .await
        .map_err(db_err("get model"))
}

/// A team's models, newest first. Go's `List`.
pub async fn models(db: &AsyncPgDb, team: &str) -> Result<Vec<tables::MlModel>, Error> {
    tables::MlModel::query()
        .filter(tables::MlModel::TEAM_ID.eq(Some(team.to_owned())))
        .order_by(tables::MlModel::CREATE_TIME.desc())
        .order_by(tables::MlModel::ID.desc())
        .limit(1000)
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

/// Changes a model's row, as Go's `MutateKey(id)...Update` does, and reads
/// it back; None when there is no such model.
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

/// A model's versions, newest first. Go's `ListVersions` after
/// `ensureVersion`.
pub async fn versions(db: &AsyncPgDb, model_id: &str) -> Result<Vec<tables::ModelVersion>, Error> {
    tables::ModelVersion::query()
        .filter(tables::ModelVersion::MODEL_ID.eq(model_id.to_owned()))
        .order_by(tables::ModelVersion::NUMBER.desc())
        .limit(KEPT_VERSIONS * 2)
        .all_async(db)
        .await
        .map_err(db_err("list versions"))
}

/// One of a model's versions. Go's `GetVersion`.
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

async fn lock_model<E>(tx: &E, id: &str) -> Result<Option<tables::MlModel>, Error>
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

/// Go's `ensureVersion`: a model from before versions were kept gets its
/// weights kept as version 1. None when the model is gone.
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
    link_or_copy(&weights_path(data, &m.id), &path).map_err(|e| internal("keep version", e))?;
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
        let _ = std::fs::remove_file(&path);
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

/// Go's `DeleteVersion`: a version neither live nor tried, and its
/// weights.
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
            let _ = std::fs::remove_file(version_path(data, version_id));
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

/// Go's `StartTrial`: the model tries version `v` on `share` percent of
/// its questions, or on a copy of each when `shadow`. None when the
/// model is gone.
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

/// Go's `StopTrial`: the live version answers every question again. `None`
/// when the model is gone.
pub async fn stop_trial(db: &AsyncPgDb, model_id: &str) -> Result<Option<tables::MlModel>, Error> {
    let none = vec![
        tables::MlModel::TRIAL_VERSION_ID.set(String::new()),
        tables::MlModel::TRIAL_SHARE.set(0),
        tables::MlModel::TRIAL_SHADOW.set(false),
        tables::MlModel::TRIAL_START.set(None),
    ];
    set_model(db, model_id, none).await
}

/// Go's `VersionTally`: what one version answered since a time.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Tally {
    pub answers: i64,
    pub feedback: i64,
    pub correct: i64,
    pub shadow: i64,
    pub agree: i64,
}

/// Go's `TrialTallies`: each version's answers since `since`.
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

/// Go's `Day`: the UTC day a time falls on.
pub fn day(t: DateTime<Utc>) -> DateTime<Utc> {
    t.duration_trunc(Duration::days(1)).unwrap_or(t)
}

/// Go's `AnswerDays` for one model: its days from the one `since` falls
/// on.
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

/// Go's `GetDataCheck`.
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

/// Go's `ListKnownAnswers`.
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

/// Go's `SaveKnownAnswer`: a new one, or a change to one, which keeps its
/// hits.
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

/// Go's `DeleteKnownAnswer`: false when the model has no such one.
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

/// Go's `ListTestQuestions`.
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

/// Go's `jsonFields`.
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

/// Go's `SaveTestQuestion`.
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

/// Go's `testQuestion`: one of a model's test questions.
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

/// Go's `DeleteTestQuestion`: false when the model has no such question.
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

/// One training run. Go's `GetJob`.
pub async fn job(db: &AsyncPgDb, id: &str) -> Result<Option<tables::TrainingJob>, Error> {
    tables::TrainingJob::query()
        .filter(tables::TrainingJob::ID.eq(id.to_owned()))
        .first_async(db)
        .await
        .map_err(db_err("get job"))
}

/// A team's runs that aren't studies, newest first. Go's `ListJobs`.
pub async fn jobs(db: &AsyncPgDb, team: &str) -> Result<Vec<tables::TrainingJob>, Error> {
    tables::TrainingJob::query()
        .filter(tables::TrainingJob::TEAM_ID.eq(Some(team.to_owned())))
        .filter(tables::TrainingJob::STUDY_OF.eq(String::new()))
        .order_by(tables::TrainingJob::CREATE_TIME.desc())
        .order_by(tables::TrainingJob::ID.desc())
        .limit(1000)
        .all_async(db)
        .await
        .map_err(db_err("list jobs"))
}

/// The newest study of a run. Go's `LatestStudy`.
pub async fn latest_study(db: &AsyncPgDb, id: &str) -> Result<Option<tables::TrainingJob>, Error> {
    tables::TrainingJob::query()
        .filter(tables::TrainingJob::STUDY_OF.eq(id.to_owned()))
        .order_by(tables::TrainingJob::CREATE_TIME.desc())
        .order_by(tables::TrainingJob::ID.desc())
        .first_async(db)
        .await
        .map_err(db_err("latest study"))
}

/// The passes that continued a model, newest first. Go's `PassesOf`.
pub async fn passes_of(db: &AsyncPgDb, model_id: &str) -> Result<Vec<tables::TrainingJob>, Error> {
    tables::TrainingJob::query()
        .filter(tables::TrainingJob::BASE_MODEL_ID.eq(model_id.to_owned()))
        .order_by(tables::TrainingJob::CREATE_TIME.desc())
        .order_by(tables::TrainingJob::ID.desc())
        .limit(100)
        .all_async(db)
        .await
        .map_err(db_err("passes of model"))
}

/// Go's `SetRepeat`: a run learns again every `seconds`, once
/// `min_new_rows` are in; 0 stops it.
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

/// Go's `SetTrainedRows`.
pub async fn set_trained_rows(db: &AsyncPgDb, id: &str, rows: i64) -> Result<(), Error> {
    tables::TrainingJob::query()
        .filter(tables::TrainingJob::ID.eq(id.to_owned()))
        .update_async(db, vec![tables::TrainingJob::TRAINED_ROWS.set(rows)])
        .await
        .map_err(db_err("set trained rows"))?;
    Ok(())
}

/// Go's `DeleteJob`: a run that isn't running and its studies that
/// aren't, then what it kept while it learned; false when it is gone or
/// running.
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
    match std::fs::remove_dir_all(job_dir(data, id)) {
        Ok(()) => Ok(true),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(true),
        Err(e) => Err(internal("delete job files", e)),
    }
}

/// A model's newer example files, newest first. Go's `ExampleFiles`.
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

/// The file a pass of a model learned from. Go's `ExampleFileOf`.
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

/// The models that expect newer files, in every team. Go's
/// `RenewingModels`.
pub async fn renewing(db: &AsyncPgDb) -> Result<Vec<tables::MlModel>, Error> {
    tables::MlModel::query()
        .filter(tables::MlModel::RENEW_EVERY_SECONDS.gt(0))
        .order_by(tables::MlModel::ID.asc())
        .limit(10_000)
        .all_async(db)
        .await
        .map_err(db_err("renewing models"))
}

/// Records that a model's file due at `due` is late; false when that was
/// already, here or by another server, so each late file is told of once.
/// Go's `ClaimRenewWarning`.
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

/// The names of a team's datasets by id, for the runs that learned from
/// them. Go's `datasetNames`.
pub async fn dataset_names(db: &AsyncPgDb, team: &str) -> Result<HashMap<String, String>, Error> {
    Ok(crate::datasets::store::list(db, team)
        .await?
        .into_iter()
        .map(|d| (d.id, d.name))
        .collect())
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

    #[test]
    fn weights_are_linked_or_copied_whole() {
        let dir = std::env::temp_dir().join(format!("mimir-rs-link-{}", new_id()));
        std::fs::create_dir_all(&dir).unwrap();
        let src = dir.join("a.mim");
        std::fs::write(&src, b"weights").unwrap();
        let dst = dir.join("versions").join("b.mim");
        link_or_copy(&src, &dst).unwrap();
        assert_eq!(std::fs::read(&dst).unwrap(), b"weights");
        let left: Vec<_> = std::fs::read_dir(dir.join("versions")).unwrap().collect();
        assert_eq!(left.len(), 1);
        assert!(link_or_copy(&dir.join("none.mim"), &dir.join("c.mim")).is_err());
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
