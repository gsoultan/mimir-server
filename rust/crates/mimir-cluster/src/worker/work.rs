// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! Answering questions and loading models, on threads of their own.

use mimir_log as log;
use std::any::Any;
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::sync::Arc;

use mimir_api::mimir::v1 as pb;
use mimir_os::cpus;
use pb::link_request::Body as Say;
use sha2::{Digest, Sha256};

use super::session::Link;
use super::{Answers, Model, Tasks, Unanswered};
use crate::memguard::Level;

/// What a task turned down for memory says.
pub(super) const LOW_MEMORY: &str = "the worker is low on memory right now";

/// Runs `work` on a thread of its own. A panic in it becomes its error, so
/// that one bad task fails alone and the worker keeps serving.
pub(super) async fn aside<T: Send + 'static>(
    what: String,
    work: impl FnOnce() -> Result<T, String> + Send + 'static,
) -> Result<T, String> {
    let ran = cpus::aside(move || catch_unwind(AssertUnwindSafe(work))).await;
    ran.unwrap_or_else(|panic| {
        let panic = said(panic.as_ref());
        log::error(
            "worker: panic recovered; the worker carries on",
            &[("in", (&what).into()), ("panic", panic.to_string().into())],
        );
        Err(format!(
            "the worker hit an internal error in {what}: {panic}"
        ))
    })
}

fn said(panic: &(dyn Any + Send)) -> String {
    panic
        .downcast_ref::<String>()
        .cloned()
        .or_else(|| panic.downcast_ref::<&str>().map(|s| (*s).to_owned()))
        .unwrap_or_else(|| "it stopped without a word".to_owned())
}

fn hex(bytes: &[u8]) -> String {
    let digit = |n: u8| char::from_digit(u32::from(n), 16).unwrap_or('0');
    bytes
        .iter()
        .flat_map(|b| [digit(b >> 4), digit(b & 15)])
        .collect()
}

fn tensor(values: Vec<f32>) -> Option<pb::Tensor> {
    Some(pb::Tensor {
        shape: vec![i64::try_from(values.len()).unwrap_or(i64::MAX)],
        values,
    })
}

impl Link {
    /// Answers a question, or asks for the model it needs, as part of the
    /// request the server is answering.
    pub async fn predict(&self, task: pb::PredictTask) {
        let about = [
            ("mimir.model_id", (&task.model_id).into()),
            ("mimir.architecture", (&task.architecture).into()),
            ("mimir.weights_sent", (!task.weights.is_empty()).into()),
        ];
        let place = mimir_trace::extract(&task.trace);
        let mut span = mimir_trace::start_in(place, "predict on worker", &about);
        let result = span.around(self.predicted(task)).await;
        span.fail(&result.error);
        self.say(Say::PredictResult(result)).await;
    }

    async fn predicted(&self, task: pb::PredictTask) -> pb::PredictResult {
        let task_id = task.task_id.clone();
        match self.answer(task).await {
            Ok(prediction) => pb::PredictResult {
                task_id,
                output: tensor(prediction.output),
                probabilities: tensor(prediction.probabilities),
                ..pb::PredictResult::default()
            },
            Err(Unanswered::NeedWeights) => pb::PredictResult {
                task_id,
                need_weights: true,
                ..pb::PredictResult::default()
            },
            Err(Unanswered::Failed(error)) => pb::PredictResult {
                task_id,
                error,
                ..pb::PredictResult::default()
            },
        }
    }

    async fn answer(&self, task: pb::PredictTask) -> Result<super::Prediction, Unanswered> {
        let answers = self
            .answers(&task.architecture, !task.weights.is_empty())
            .map_err(Unanswered::Failed)?;
        let model = if task.weights.is_empty() {
            // Another version than the question names is as good as none.
            let held = self.models.borrow_mut().get(&task.model_id);
            held.filter(|m| task.version.is_empty() || m.server_version == task.version)
        } else {
            let (id, version) = (task.model_id, task.version);
            let named = named(id, version, &task.architecture, task.spec);
            Some(
                self.install(&answers, named, task.weights)
                    .await
                    .map_err(Unanswered::Failed)?,
            )
        };
        let model = model.ok_or(Unanswered::NeedWeights)?;
        let input = task.input.unwrap_or_default().values;
        let asked = model.clone();
        let what = format!("a prediction with {}", task.architecture);
        let answer = aside(what, move || {
            // The outer result is the thread's, the inner the model's.
            Ok(answers.answer(&asked, &input))
        });
        let answer = answer.await.map_err(Unanswered::Failed)?;
        if answer == Err(Unanswered::NeedWeights) {
            self.models.borrow_mut().remove(&model);
        }
        answer
    }

    /// Takes a model's weights ahead of its first question.
    pub async fn load(&self, task: pb::LoadTask) {
        let loaded = match self.answers(&task.architecture, true) {
            Ok(answers) => {
                let (id, version) = (task.model_id, task.version);
                let named = named(id, version, &task.architecture, task.spec);
                self.install(&answers, named, task.weights).await.err()
            }
            Err(error) => Some(error),
        };
        self.say(Say::LoadResult(pb::LoadResult {
            task_id: task.task_id,
            error: loaded.unwrap_or_default(),
        }))
        .await;
    }

    /// Who answers for this architecture, or why nobody does. Loading a
    /// model takes memory on top of its weights, so none is loaded while
    /// memory is critical; those already loaded keep answering.
    fn answers(&self, architecture: &str, loading: bool) -> Result<Arc<dyn Answers>, String> {
        if self.tasks == Tasks::Train {
            return Err("this worker only trains models; it doesn't answer predictions".to_owned());
        }
        let answers = self
            .machine
            .crew
            .answers
            .as_ref()
            .filter(|_| self.machine.answered.iter().any(|a| a == architecture))
            .ok_or_else(|| format!("this worker doesn't run {architecture}"))?;
        if loading && self.machine.memory.level() == Level::Critical {
            return Err(format!(
                "{LOW_MEMORY} to load another model; models it has loaded keep answering"
            ));
        }
        Ok(answers.clone())
    }

    /// Readies a model and keeps it in place of the version held before,
    /// letting go of others when it needs their room.
    async fn install(
        &self,
        answers: &Arc<dyn Answers>,
        mut model: Model,
        weights: Vec<u8>,
    ) -> Result<Arc<Model>, String> {
        let size = weights.len() as u64;
        let loads = answers.clone();
        let what = format!("loading a {} model", model.architecture);
        let model = aside(what, move || {
            model.version = hex(&Sha256::digest(&weights));
            loads.load(&model, weights)?;
            Ok(Arc::new(model))
        })
        .await?;
        let gone = self.models.borrow_mut().add(model.clone(), size);
        self.unload(gone);
        Ok(model)
    }
}

fn named(
    id: String,
    server_version: String,
    architecture: &str,
    spec: Option<pb::ModelSpec>,
) -> Model {
    let spec = spec.unwrap_or_default();
    Model {
        id,
        architecture: architecture.to_owned(),
        input_shape: spec.input_shape,
        labels: spec.labels,
        features: spec.features,
        version: String::new(),
        server_version,
    }
}
