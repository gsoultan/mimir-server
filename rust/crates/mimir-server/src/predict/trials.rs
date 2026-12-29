// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! A version of a model on trial: it answers part of the questions in
//! place of the live one, or a copy of each beside it (a shadow trial), as
//! internal/api's trials.go has it.

use std::rc::Rc;
use std::sync::atomic::Ordering;
use std::sync::Arc;
use std::time::{Duration, Instant};

use chrono::Utc;
use kakarot::{Ctx, Result};
use kinetio::time::timeout;
use mimir_api::mimir::v1 as pb;
use mimir_runtime::Answer;
use mimir_store as tables;
use stormbreaker::driver::postgres::AsyncPgDb;

use super::ask::{number, ready, size, Question, Said};
use super::{endpoint, Asks, Together};
use crate::asking::{Engine, Ready, Shelved};
use crate::log;
use crate::models::proto::{model_proto, trial_on};
use crate::models::service::{caller, not_found, ModelService, Models};
use crate::models::store;
use crate::quality::answers::{self, matches_truth};

/// How long a version on trial is trusted to be as it was read.
pub(super) const KEEP: Duration = Duration::from_secs(2);

/// How many shadow answers run at once. A question that comes while that
/// many run gets no shadow answer: a trial counts what it can, and never
/// slows the live answers.
const MAX_SHADOWS: usize = 8;

/// How long one shadow answer may take.
const SHADOW_TIMEOUT: Duration = Duration::from_secs(30);

/// What the caches load a model's version on trial under, so it stays
/// loaded beside the live one instead of replacing it.
fn trial_key(model_id: &str) -> String {
    format!("{model_id}/trial")
}

/// Lets go of a model's version on trial, here and on the workers: when the
/// trial ends, another version goes live or the model is deleted.
pub fn forget(engine: &Engine, model_id: &str) {
    engine.forget(&trial_key(model_id));
}

/// A model's row with another of its versions in place of the live one.
pub(super) fn with_version(m: &tables::MlModel, v: tables::ModelVersion) -> tables::MlModel {
    tables::MlModel {
        version_id: v.id,
        sha256: v.sha256,
        size_bytes: v.size_bytes,
        input_shape: v.input_shape,
        labels: v.labels,
        features: v.features,
        columns: v.columns,
        accuracy: v.accuracy,
        job_id: v.job_id,
        ..m.clone()
    }
}

/// A random number from 0 to 99.
fn percent() -> u32 {
    let mut b = [0u8; 8];
    // Without randomness the live version answers.
    match getrandom::fill(&mut b) {
        Ok(()) => u32::try_from(u64::from_le_bytes(b) % 100).unwrap_or(99),
        Err(_) => 99,
    }
}

/// One of the places for shadow answers, given back when dropped.
struct Place(Arc<Together>);

impl Place {
    fn take(together: &Arc<Together>) -> Option<Place> {
        let shadows = &together.shadows;
        // Counted first, so that two cores never both take the last one.
        let place = Place(together.clone());
        (shadows.fetch_add(1, Ordering::Relaxed) < MAX_SHADOWS).then_some(place)
    }
}

impl Drop for Place {
    fn drop(&mut self) {
        self.0.shadows.fetch_sub(1, Ordering::Relaxed);
    }
}

/// A question kept so that a shadow answer can be given to it after the
/// reply has gone.
pub(super) struct Copied {
    question: Question,
    /// The numbers sent, when it was sent as numbers.
    sent: Option<Vec<f32>>,
}

impl Asks {
    /// The version a model has on trial, ready to be asked; `None` when it
    /// is gone.
    async fn on_trial(
        &self,
        db: &AsyncPgDb,
        row: &tables::MlModel,
        m: &Ready,
    ) -> Option<Rc<Ready>> {
        let id = &row.trial_version_id;
        let found = self.tried.get(id, async || {
            let v = store::version(db, &row.id, id).await?;
            Ok(v.map(|v| {
                let theirs = with_version(row, v);
                let data = self.engine().data();
                Rc::new(Ready::version(data, &theirs, &m.kind, &trial_key(&row.id)))
            }))
        });
        let why = match found.await {
            Ok(v) => match v.as_ref() {
                Some(v) => return Some(v.clone()),
                None => "it is gone".to_owned(),
            },
            Err(e) => e.message.to_string(),
        };
        log::warn(
            "trial: version unavailable",
            &[
                ("model_id", (&row.id).into()),
                ("version_id", id.into()),
                ("error", why.into()),
            ],
        );
        None
    }

    /// The version on trial and the question as that version reads it:
    /// asked by column name, a photo or a sound, it is read by the
    /// version's own columns, which a keep-learning pass may have changed.
    /// `None` when the version can't answer it, such as when it is gone or
    /// reads another number of values.
    async fn as_tried(
        &self,
        db: &AsyncPgDb,
        row: &tables::MlModel,
        m: &Ready,
        q: &Question,
        sent: Option<&[f32]>,
    ) -> Option<(Rc<Ready>, Vec<f32>)> {
        let theirs = self.on_trial(db, row, m).await?;
        let input = match sent {
            Some(numbers) => numbers.to_vec(),
            None => q.read(&theirs).await.ok()?,
        };
        (size(&theirs.spec.input_shape) == input.len()).then_some((theirs, input))
    }

    /// The version on trial, when it is the one to answer this question:
    /// its share of them is picked at random.
    pub(super) async fn trial_ask(
        &self,
        db: &AsyncPgDb,
        row: &tables::MlModel,
        m: &Ready,
        q: &Question,
        sent: Option<&[f32]>,
    ) -> Option<(Rc<Ready>, Vec<f32>)> {
        if !trial_on(row) || row.trial_shadow {
            return None;
        }
        if percent() >= u32::try_from(row.trial_share).unwrap_or(0) {
            return None;
        }
        self.as_tried(db, row, m, q, sent).await
    }

    /// The question kept for a shadow answer, when the model has a shadow
    /// trial.
    pub(super) fn shadow_copy(
        &self,
        row: &tables::MlModel,
        q: &Question,
        input: &[f32],
    ) -> Option<Copied> {
        (trial_on(row) && row.trial_shadow).then(|| Copied {
            question: q.clone(),
            sent: q.numbers.then(|| input.to_vec()),
        })
    }

    /// Has the version on trial answer a copy of a question in the
    /// background, and keeps its answer beside the live one, kept as
    /// `live_id`, for the trial's results.
    pub(super) fn shadow(self: &Rc<Self>, s: &Rc<Shelved>, q: Copied, live: Said, live_id: String) {
        let Some(place) = Place::take(&self.together) else {
            return;
        };
        let (asks, s) = (self.clone(), s.clone());
        drop(kinetio::spawn(async move {
            let _place = place;
            let answer = asks.shadow_answer(&s, q, live, live_id);
            // One that takes longer isn't counted.
            let _ = timeout(SHADOW_TIMEOUT, answer).await;
        }));
    }

    async fn shadow_answer(
        &self,
        s: &Shelved,
        q: Copied,
        live: Said,
        live_id: String,
    ) -> Option<()> {
        let until = Instant::now() + SHADOW_TIMEOUT;
        let db = self.db().await.ok()?;
        let m = ready(s).ok()?;
        let sent = q.sent.as_deref();
        let (theirs, input) = self.as_tried(&db, &s.row, m, &q.question, sent).await?;
        let a: Answer = self.engine().answer(&theirs, input, until).await.ok()?;
        let said = Said::of(&theirs, &a)?;
        self.answers.keep(answers::Answer {
            model_id: m.id.clone(),
            version_id: theirs.version_id.clone(),
            time: Utc::now(),
            agrees: matches_truth(
                number(m),
                (&live.label, live.value),
                (&said.label, said.value),
            ),
            label: said.label,
            value: said.value,
            confidence: said.confidence,
            shadow_of: live_id,
            ..answers::Answer::default()
        });
        Some(())
    }
}

/// Go's `StopModelTrial`: the live version answers every question again.
async fn stop(
    asks: &Asks,
    models: &Models,
    ctx: Ctx,
    req: pb::StopModelTrialRequest,
) -> Result<pb::StopModelTrialResponse> {
    let p = caller(&ctx)?;
    let db = models.db().await?;
    let reg = store::registry(&db).await?;
    let mut m = models.get(&db, p, &req.model_id).await?;
    if trial_on(&m) {
        let ended = store::stop_trial(&db, &m.id).await?;
        m = ended.ok_or_else(|| not_found(&req.model_id))?;
        forget(asks.engine(), &m.id);
        models.trial_changed(&db, p, &m, "stopped the trial").await;
    }
    Ok(pb::StopModelTrialResponse {
        model: Some(model_proto(&m, &reg)),
    })
}

/// Adds `StopModelTrial` to `ModelService`.
pub(super) fn add_calls(
    asks: &Rc<Asks>,
    svc: &kakarot::grpcx::Service<ModelService>,
    models: &Models,
) {
    let models = models.clone();
    svc.unary(
        "StopModelTrial",
        endpoint(asks, async move |asks: &Rc<Asks>, ctx, req| {
            stop(asks, &models, ctx, req).await
        }),
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_so_many_shadow_answers_run_at_once() {
        let together = Arc::new(Together::default());
        let mut places: Vec<_> = (0..MAX_SHADOWS).map(|_| Place::take(&together)).collect();
        assert!(places.iter().all(Option::is_some));
        assert!(Place::take(&together).is_none());
        places.pop();
        assert!(Place::take(&together).is_some());
        drop(places);
        assert_eq!(together.shadows.load(Ordering::Relaxed), 0);
    }

    #[test]
    fn a_share_is_picked_of_a_hundred() {
        let picks: Vec<u32> = (0..2000).map(|_| percent()).collect();
        assert!(picks.iter().all(|p| *p < 100));
        let low = picks.iter().filter(|p| **p < 30).count();
        assert!((450..750).contains(&low), "{low} of 2000 below 30");
    }
}
