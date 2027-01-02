// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! Kept answers, their daily counts and the checks made of them.

use std::collections::{BTreeMap, HashMap, HashSet};

use chrono::{DateTime, Utc};
use kakarot::Error;
use mimir_store as tables;
use mimir_store::batch::{filled_up, insert_all};
use stormbreaker::aio::{AsyncCrud, AsyncDatabase, AsyncTransaction};
use stormbreaker::driver::postgres::{AsyncPgDb, AsyncPgTx};
use stormbreaker::prelude::*;
use stormbreaker::{OnConflict, Select};

use super::answers::{kept_label, right, Answer};
use crate::auth::internal;
use crate::models::store::{day, now};

type A = tables::Answer;

/// How many answers are asked about and added at a time.
const CHUNK: usize = 1024;

fn failed(what: &'static str) -> impl Fn(stormbreaker::Error) -> Error {
    move |e| internal(what, e)
}

/// What to add to a model's counts for one day.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
struct Counts {
    answers: i64,
    feedback: i64,
    correct: i64,
}

type Days = BTreeMap<(String, DateTime<Utc>), Counts>;

/// Milliseconds are all the database's times keep.
fn ms(t: DateTime<Utc>) -> DateTime<Utc> {
    DateTime::from_timestamp_millis(t.timestamp_millis()).unwrap_or(t)
}

fn row(a: &Answer) -> A {
    A {
        id: a.id.clone(),
        create_time: ms(a.time),
        model_id: a.model_id.clone(),
        version_id: a.version_id.clone(),
        label: a.label.clone(),
        value: a.value,
        confidence: a.confidence,
        fields: serde_json::Value::Object(
            a.fields
                .iter()
                .map(|(k, v)| (k.clone(), v.clone().into()))
                .collect(),
        ),
        feedback_time: None,
        truth_label: String::new(),
        truth_value: 0.0,
        correct: false,
        shadow_of: a.shadow_of.clone(),
        agrees: a.agrees,
        looks: (!a.looks.is_empty()).then(|| {
            let looks = a.looks.iter().map(|(k, v)| ((*k).to_owned(), (*v).into()));
            serde_json::Value::Object(looks.collect())
        }),
    }
}

/// Stores answers and counts them on their days, in one transaction. An
/// answer stored before is neither stored nor counted again, so a flush
/// may be tried twice; one whose model was deleted since is let go, as
/// the model's other answers went. When it fails nothing is stored, and
/// [`refused`] says whether asking again could help.
pub async fn add(db: &AsyncPgDb, answers: &[Answer]) -> stormbreaker::Result<()> {
    let tx = db.begin().await?;
    let done = async {
        let models = models_there(&tx, answers).await?;
        let mut days = Days::new();
        for part in answers.chunks(CHUNK) {
            let had = stored(&tx, part).await?;
            let mut rows: Vec<A> = part
                .iter()
                .filter(|a| models.contains(&a.model_id) && !had.contains(&a.id))
                .map(row)
                .collect();
            for a in rows.iter().filter(|a| a.shadow_of.is_empty()) {
                let d = days
                    .entry((a.model_id.clone(), day(a.create_time)))
                    .or_default();
                d.answers += 1;
            }
            if !rows.is_empty() {
                insert_all(&mut rows, &tx).await?;
            }
        }
        count(&tx, &days).await
    }
    .await;
    settle(tx, done).await
}

/// Whether the database turned down what it was given, as it would each
/// time, rather than being out of reach or in trouble: a rule of the table
/// is broken, or a value is one its column can't hold.
pub fn refused(e: &stormbreaker::Error) -> bool {
    use dbio_postgres::Error as Pg;
    let stormbreaker::Error::Driver(why) = e else {
        return matches!(e, stormbreaker::Error::Constraint(_));
    };
    match why.downcast_ref::<Pg>() {
        // The driver knows some of them before it asks.
        Some(Pg::Conversion(_)) => true,
        // The classes of SQLSTATE for bad data and for broken rules.
        Some(e) => matches!(e.code().and_then(|c| c.get(..2)), Some("22" | "23")),
        None => false,
    }
}

/// Commits what went well and undoes the rest.
async fn settle<T>(tx: AsyncPgTx, done: stormbreaker::Result<T>) -> stormbreaker::Result<T> {
    match done {
        Ok(v) => tx.commit().await.map(|()| v),
        Err(e) => {
            let _ = tx.rollback().await;
            Err(e)
        }
    }
}

/// The same, telling what failed.
async fn finish<T>(
    tx: AsyncPgTx,
    done: stormbreaker::Result<T>,
    what: &'static str,
) -> Result<T, Error> {
    settle(tx, done).await.map_err(failed(what))
}

/// Which of the answers' models are still there, their rows locked in one
/// order until the transaction ends, so no other server can make a day's
/// counts of theirs meanwhile and two never wait on each other.
async fn models_there(tx: &AsyncPgTx, answers: &[Answer]) -> stormbreaker::Result<HashSet<String>> {
    let mut ids: Vec<&String> = answers.iter().map(|a| &a.model_id).collect();
    ids.sort_unstable();
    ids.dedup();
    let mut out = HashSet::new();
    for part in ids.chunks(CHUNK) {
        out.extend(lock_models(tx, part.iter().map(|id| (*id).clone()).collect()).await?);
    }
    Ok(out)
}

async fn lock_models(tx: &AsyncPgTx, ids: Vec<String>) -> stormbreaker::Result<Vec<String>> {
    tables::MlModel::query()
        .filter(tables::MlModel::ID.is_in(ids))
        .order_by(tables::MlModel::ID.asc())
        .for_update()
        .pluck_async(tx, tables::MlModel::ID)
        .await
}

/// Which of the answers a flush before this one stored.
async fn stored(tx: &AsyncPgTx, answers: &[Answer]) -> stormbreaker::Result<HashSet<String>> {
    let ids = answers.iter().map(|a| a.id.clone()).collect();
    Ok(A::query()
        .filter(A::ID.is_in(filled_up(ids)))
        .pluck_async(tx, A::ID)
        .await?
        .into_iter()
        .collect())
}

/// Adds to the counts of days of models whose rows are locked.
async fn count(tx: &AsyncPgTx, days: &Days) -> stormbreaker::Result<()> {
    type D = tables::AnswerDay;
    for ((model, day), n) in days {
        let one = || {
            D::query()
                .filter(D::MODEL_ID.eq(model.clone()))
                .filter(D::DAY.eq(*day))
        };
        let Some(had) = one().for_update().first_async(tx).await? else {
            D {
                model_id: model.clone(),
                day: *day,
                answers: n.answers,
                feedback: n.feedback.max(0),
                correct: n.correct.max(0),
            }
            .insert_async(tx)
            .await?;
            continue;
        };
        let sum = |a: i64, b: i64| a.saturating_add(b).max(0);
        one()
            .update_async(
                tx,
                vec![
                    D::ANSWERS.set(sum(had.answers, n.answers)),
                    D::FEEDBACK.set(sum(had.feedback, n.feedback)),
                    D::CORRECT.set(sum(had.correct, n.correct)),
                ],
            )
            .await?;
    }
    Ok(())
}

/// Adds times known answers were given to their counts. Ones deleted
/// since are skipped.
pub async fn count_hits(db: &AsyncPgDb, hits: Option<&HashMap<String, i64>>) -> Result<(), Error> {
    type K = tables::KnownAnswer;
    let mut hits: Vec<(&String, i64)> = hits.into_iter().flatten().map(|(k, n)| (k, *n)).collect();
    if hits.is_empty() {
        return Ok(());
    }
    hits.sort();
    let tx = db.begin().await.map_err(failed("begin"))?;
    let done = async {
        for (id, n) in hits {
            let one = || K::query().filter(K::ID.eq(id.clone()));
            let Some(had) = one().for_update().first_async(&tx).await? else {
                continue;
            };
            one()
                .update_async(
                    &tx,
                    vec![
                        K::HITS.set(had.hits.saturating_add(n)),
                        K::LAST_HIT_TIME.set(Some(now())),
                    ],
                )
                .await?;
        }
        Ok(())
    }
    .await;
    finish(tx, done, "count known answer hits").await
}

/// A kept answer: none when it never existed or is past its 30 days.
pub async fn get(db: &AsyncPgDb, id: &str) -> Result<Option<A>, Error> {
    A::query()
        .filter(A::ID.eq(id.to_owned()))
        .first_async(db)
        .await
        .map_err(failed("get answer"))
}

/// Records what an answer should have been and gives the answer judged by
/// it. Feedback sent again replaces the earlier one, and the day's counts
/// follow. The answers versions on trial gave to copies of the question
/// are judged by it too; they aren't counted. The label is cut as the
/// answers' own were, so that a long one matches and fits its column.
pub async fn set_feedback(
    db: &AsyncPgDb,
    id: &str,
    label: &str,
    value: f64,
) -> Result<Option<A>, Error> {
    let label = &*kept_label(label);
    let tx = db.begin().await.map_err(failed("begin"))?;
    let done = async {
        // The model first, as a flush locks them.
        let of = A::query()
            .filter(A::ID.eq(id.to_owned()))
            .pluck_async(&tx, A::MODEL_ID)
            .await?;
        lock_models(&tx, of).await?;
        let found = A::query()
            .filter(A::ID.eq(id.to_owned()))
            .for_update()
            .first_async(&tx)
            .await?;
        let Some(mut a) = found else {
            return Ok(None);
        };
        let (was, was_right) = (a.feedback_time.is_some(), a.correct);
        judge(&tx, &mut a, label, value).await?;
        let right = i64::from(a.correct);
        let add = if was {
            Counts {
                correct: right - i64::from(was_right),
                ..Counts::default()
            }
        } else {
            Counts {
                feedback: 1,
                correct: right,
                ..Counts::default()
            }
        };
        let days = Days::from([((a.model_id.clone(), day(a.create_time)), add)]);
        count(&tx, &days).await?;
        let shadows = A::query()
            .filter(A::SHADOW_OF.eq(id.to_owned()))
            .for_update()
            .all_async(&tx)
            .await?;
        for mut s in shadows {
            judge(&tx, &mut s, label, value).await?;
        }
        Ok(Some(a))
    }
    .await;
    finish(tx, done, "set feedback").await
}

async fn judge(tx: &AsyncPgTx, a: &mut A, label: &str, value: f64) -> stormbreaker::Result<()> {
    a.feedback_time = Some(now());
    a.truth_label = label.to_owned();
    a.truth_value = value;
    a.correct = right(a, label, value);
    A::query()
        .filter(A::ID.eq(a.id.clone()))
        .update_async(
            tx,
            vec![
                A::FEEDBACK_TIME.set(a.feedback_time),
                A::TRUTH_LABEL.set(label.to_owned()),
                A::TRUTH_VALUE.set(value),
                A::CORRECT.set(a.correct),
            ],
        )
        .await?;
    Ok(())
}

/// Every model's daily counts from the day `since` falls on, oldest first.
pub async fn days(db: &AsyncPgDb, since: DateTime<Utc>) -> Result<Vec<tables::AnswerDay>, Error> {
    type D = tables::AnswerDay;
    D::query()
        .filter(D::DAY.ge(day(since)))
        .order_by(D::DAY.asc())
        .order_by(D::MODEL_ID.asc())
        .limit(100_000)
        .all_async(db)
        .await
        .map_err(failed("answer days"))
}

/// Up to `limit` of a model's answers waiting for review, newest first,
/// and how many wait in all: labels picked less than `below` sure (0 to
/// 1), with no feedback yet.
pub async fn review_queue(
    db: &AsyncPgDb,
    model: &str,
    below: f64,
    limit: usize,
) -> Result<(Vec<A>, i64), Error> {
    let unsure = || {
        A::query()
            .filter(A::MODEL_ID.eq(model.to_owned()))
            .filter(A::SHADOW_OF.eq(String::new()))
            .filter(A::LABEL.ne(String::new()))
            .filter(A::FEEDBACK_TIME.is_null())
            .filter(A::CONFIDENCE.lt(below))
    };
    let rows = unsure()
        .order_by(A::CREATE_TIME.desc())
        .order_by(A::ID.desc())
        .limit(limit as u64)
        .all_async(db)
        .await
        .map_err(failed("review queue"))?;
    let n = if rows.len() < limit {
        i64::try_from(rows.len()).unwrap_or(i64::MAX)
    } else {
        unsure()
            .count_async(db)
            .await
            .map_err(failed("review queue"))?
    };
    Ok((rows, n))
}

/// The newest `limit` of a model's answers that have feedback, newest first.
fn with_feedback(model: &str, limit: usize) -> Select<A> {
    A::query()
        .filter(A::MODEL_ID.eq(model.to_owned()))
        .filter(A::SHADOW_OF.eq(String::new()))
        .filter(A::FEEDBACK_TIME.is_not_null())
        .order_by(A::CREATE_TIME.desc())
        .order_by(A::ID.desc())
        .limit(limit as u64)
}

/// Up to `limit` of a model's answers that have feedback, newest first,
/// leaving out those kept without their question: rows it can learn from.
pub async fn checked(db: &AsyncPgDb, model: &str, limit: usize) -> Result<Vec<A>, Error> {
    let rows = with_feedback(model, limit)
        .all_async(db)
        .await
        .map_err(failed("checked answers"))?;
    Ok(rows
        .into_iter()
        .filter(|a| fields(&a.fields).is_some())
        .collect())
}

/// How many answers one statement looks at by their ids. Each number of them
/// is a statement of its own, whose text the process keeps.
const IDS_AT_ONCE: usize = 100;

/// How many answers [`checked`] gives, reading no more of them than their
/// ids. The database goes through a month of the model's answers to find
/// those with feedback, so it is asked for that once, and then counts among
/// those. One kept without its question has no fields.
pub async fn count_checked(db: &AsyncPgDb, model: &str, limit: usize) -> Result<i64, Error> {
    let ids = with_feedback(model, limit)
        .pluck_async(db, A::ID)
        .await
        .map_err(failed("checked answers"))?;
    let mut counted = 0;
    for some in ids.chunks(IDS_AT_ONCE) {
        counted += A::query()
            .filter(A::ID.is_in(filled_up(some.to_vec())))
            .filter(A::FIELDS.ne(serde_json::json!({})))
            .count_async(db)
            .await
            .map_err(failed("count checked answers"))?;
    }
    Ok(counted)
}

/// A kept question's cells by column, or none when it was kept without.
pub fn fields(v: &serde_json::Value) -> Option<HashMap<String, String>> {
    let out: HashMap<String, String> = v
        .as_object()?
        .iter()
        .filter_map(|(k, v)| Some((k.clone(), v.as_str()?.to_owned())))
        .collect();
    (!out.is_empty()).then_some(out)
}

/// The questions a model's version was asked since a time, newest first,
/// at most `limit`, leaving out those kept without their fields.
pub async fn questions(
    db: &AsyncPgDb,
    model: &str,
    version: &str,
    since: DateTime<Utc>,
    limit: usize,
) -> Result<Vec<HashMap<String, String>>, Error> {
    let mut q = A::query()
        .filter(A::MODEL_ID.eq(model.to_owned()))
        .filter(A::CREATE_TIME.ge(since));
    if !version.is_empty() {
        q = q.filter(A::VERSION_ID.eq(version.to_owned()));
    }
    let rows = q
        .order_by(A::CREATE_TIME.desc())
        .limit(limit as u64)
        .pluck_async(db, A::FIELDS)
        .await
        .map_err(failed("recent questions"))?;
    Ok(rows.iter().filter_map(fields).collect())
}

/// The answers a model's version gave about photos or sounds since a time,
/// newest first, at most `limit`, each with what was told of those.
pub async fn looks(
    db: &AsyncPgDb,
    model: &str,
    version: &str,
    since: DateTime<Utc>,
    limit: usize,
) -> Result<Vec<(String, serde_json::Value)>, Error> {
    let rows = A::query()
        .filter(A::MODEL_ID.eq(model.to_owned()))
        .filter(A::VERSION_ID.eq(version.to_owned()))
        .filter(A::CREATE_TIME.ge(since))
        .filter(A::LOOKS.is_not_null())
        .order_by(A::CREATE_TIME.desc())
        .limit(limit as u64)
        .project_async(db, (A::LABEL, A::LOOKS))
        .await
        .map_err(failed("recent photos and sounds"))?;
    let told = |(label, looks): (String, Option<serde_json::Value>)| Some((label, looks?));
    Ok(rows.into_iter().filter_map(told).collect())
}

/// The answers a model's version gave and how sure it was of them: its first
/// ones, or with a time the newest since then.
pub async fn sure(
    db: &AsyncPgDb,
    model: &str,
    version: &str,
    since: Option<DateTime<Utc>>,
    limit: usize,
) -> Result<Vec<(String, f64)>, Error> {
    let q = A::query()
        .filter(A::MODEL_ID.eq(model.to_owned()))
        .filter(A::VERSION_ID.eq(version.to_owned()))
        .filter(A::LABEL.ne(String::new()));
    let q = match since {
        Some(at) => q
            .filter(A::CREATE_TIME.ge(at))
            .order_by(A::CREATE_TIME.desc()),
        None => q.order_by(A::CREATE_TIME.asc()),
    };
    q.limit(limit as u64)
        .project_async(db, (A::LABEL, A::CONFIDENCE))
        .await
        .map_err(failed("how sure it was"))
}

/// Writes a model's data check over its last one.
pub async fn save_check(db: &AsyncPgDb, mut d: tables::DataCheck) -> Result<(), Error> {
    d.upsert_async(
        db,
        OnConflict::columns([tables::DataCheck::MODEL_ID.any()]).update_all(),
    )
    .await
    .map(drop)
    .map_err(failed("save data check"))
}
