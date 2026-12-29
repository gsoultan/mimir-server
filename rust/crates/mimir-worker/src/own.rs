// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! What the link to the server asks for, answered by models of one's own.

use std::any::Any;
use std::collections::HashMap;
use std::sync::{Arc, PoisonError, RwLock};

use mimir_api::mimir::v1 as pb;
use mimir_cluster::worker::{Answers, Model, Prediction, Run, Teaches, Unanswered};

use crate::{Predict, Train, Trained};

type Ready = Arc<dyn Any + Send + Sync>;

/// A [`Predict`] of any type.
trait Kind: Send + Sync {
    fn load(&self, about: &Model, weights: Vec<u8>) -> Result<Ready, String>;
    fn predict(
        &self,
        model: &Ready,
        about: &Model,
        input: &[f32],
    ) -> Result<Prediction, Unanswered>;
}

impl<P: Predict> Kind for P {
    fn load(&self, about: &Model, weights: Vec<u8>) -> Result<Ready, String> {
        Ok(Arc::new(Predict::load(self, about, weights)?))
    }

    fn predict(
        &self,
        model: &Ready,
        about: &Model,
        input: &[f32],
    ) -> Result<Prediction, Unanswered> {
        // It was loaded by the same type, unless the model's type changed
        // since: then its file is needed again.
        let model = model
            .downcast_ref::<P::Loaded>()
            .ok_or(Unanswered::NeedWeights)?;
        Predict::predict(self, model, about, input).map_err(Unanswered::Failed)
    }
}

/// The model types that answer, and their models that are loaded, by id.
#[derive(Default)]
pub(crate) struct Answering {
    kinds: HashMap<String, Box<dyn Kind>>,
    loaded: RwLock<HashMap<String, (String, Ready)>>,
}

impl Answering {
    pub(crate) fn add(&mut self, name: &str, model: impl Predict) {
        self.kinds.insert(name.to_owned(), Box::new(model));
    }

    pub(crate) fn some(self) -> Option<Arc<dyn Answers>> {
        (!self.kinds.is_empty()).then(|| Arc::new(self) as Arc<dyn Answers>)
    }

    fn kind(&self, about: &Model) -> Result<&dyn Kind, String> {
        let kind = self.kinds.get(&about.architecture);
        let kind = kind.ok_or_else(|| format!("this worker doesn't run {}", about.architecture))?;
        Ok(kind.as_ref())
    }
}

impl Answers for Answering {
    fn architectures(&self) -> Vec<String> {
        self.kinds.keys().cloned().collect()
    }

    fn load(&self, about: &Model, weights: Vec<u8>) -> Result<(), String> {
        let ready = self.kind(about)?.load(about, weights)?;
        let mut loaded = self.loaded.write().unwrap_or_else(PoisonError::into_inner);
        loaded.insert(about.id.clone(), (about.version.clone(), ready));
        Ok(())
    }

    fn unload(&self, about: &Model) {
        let mut loaded = self.loaded.write().unwrap_or_else(PoisonError::into_inner);
        if loaded
            .get(&about.id)
            .is_some_and(|(version, _)| *version == about.version)
        {
            loaded.remove(&about.id);
        }
    }

    fn answer(&self, about: &Model, input: &[f32]) -> Result<Prediction, Unanswered> {
        let kind = self.kind(about).map_err(Unanswered::Failed)?;
        let ready = {
            let loaded = self.loaded.read().unwrap_or_else(PoisonError::into_inner);
            let model = loaded.get(&about.id);
            let model = model.filter(|(version, _)| *version == about.version);
            model.map(|(_, ready)| ready.clone())
        };
        let ready = ready.ok_or(Unanswered::NeedWeights)?;
        kind.predict(&ready, about, input)
    }
}

/// The model types that are taught.
#[derive(Default)]
pub(crate) struct Teaching(HashMap<String, Box<dyn Train>>);

impl Teaching {
    pub(crate) fn add(&mut self, name: &str, teacher: impl Train) {
        self.0.insert(name.to_owned(), Box::new(teacher));
    }

    pub(crate) fn some(self) -> Option<Arc<dyn Teaches>> {
        (!self.0.is_empty()).then(|| Arc::new(self) as Arc<dyn Teaches>)
    }
}

impl Teaches for Teaching {
    fn architectures(&self) -> Vec<String> {
        self.0.keys().cloned().collect()
    }

    fn in_groups(&self) -> Vec<String> {
        let together = self.0.iter().filter(|(_, teacher)| teacher.in_groups());
        together.map(|(name, _)| name.clone()).collect()
    }

    fn teach(&self, task: pb::TrainTask, run: &Run) -> Result<pb::TrainResult, String> {
        let teacher = self.0.get(&task.architecture);
        let teacher =
            teacher.ok_or_else(|| format!("this worker doesn't train {}", task.architecture))?;
        let Trained {
            weights,
            history,
            input_shape,
            labels,
            features,
            columns,
            fresh,
        } = teacher.train(&task, run)?;
        Ok(pb::TrainResult {
            weights,
            history,
            fresh,
            spec: Some(pb::ModelSpec {
                input_shape,
                labels,
                features,
                columns,
            }),
            ..pb::TrainResult::default()
        })
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    struct Adds;

    impl Predict for Adds {
        type Loaded = f32;
        fn load(&self, _: &Model, weights: Vec<u8>) -> Result<f32, String> {
            let first = weights.first().ok_or("an empty file")?;
            Ok(f32::from(*first))
        }
        fn predict(&self, add: &f32, _: &Model, input: &[f32]) -> Result<Prediction, String> {
            Ok(Prediction {
                output: input.iter().map(|v| v + add).collect(),
                ..Prediction::default()
            })
        }
    }

    impl Train for Adds {
        fn train(&self, task: &pb::TrainTask, _: &Run) -> Result<Trained, String> {
            Ok(Trained {
                weights: task.csv.clone(),
                labels: vec!["a".to_owned()],
                ..Trained::default()
            })
        }
    }

    fn model(version: &str) -> Model {
        Model {
            id: "m".to_owned(),
            architecture: "adds".to_owned(),
            version: version.to_owned(),
            ..Model::default()
        }
    }

    #[test]
    fn a_model_answers_until_it_is_let_go() {
        let mut own = Answering::default();
        own.add("adds", Adds);
        let (old, new) = (model("1"), model("2"));
        assert_eq!(own.answer(&old, &[1.0]), Err(Unanswered::NeedWeights));
        assert_eq!(own.load(&old, vec![]), Err("an empty file".to_owned()));
        own.load(&old, vec![2]).unwrap();
        assert_eq!(own.answer(&old, &[1.0]).unwrap().output, [3.0]);
        // Taught again: the old version is gone, and letting go of it
        // leaves the new one.
        own.load(&new, vec![5]).unwrap();
        own.unload(&old);
        assert_eq!(own.answer(&old, &[1.0]), Err(Unanswered::NeedWeights));
        assert_eq!(own.answer(&new, &[1.0]).unwrap().output, [6.0]);
        own.unload(&new);
        assert_eq!(own.answer(&new, &[1.0]), Err(Unanswered::NeedWeights));
        let other = Model {
            architecture: "other".to_owned(),
            ..model("1")
        };
        assert!(matches!(
            own.answer(&other, &[]),
            Err(Unanswered::Failed(_))
        ));
    }

    #[test]
    fn a_teacher_teaches_its_own_type() {
        assert!(Teaching::default().some().is_none());
        let mut own = Teaching::default();
        own.add("adds", Adds);
        assert_eq!(own.in_groups(), Vec::<String>::new());
        let run = Run::new(mimir_cluster::Stop::new(), |_| {});
        let task = |architecture: &str| pb::TrainTask {
            architecture: architecture.to_owned(),
            csv: vec![7],
            ..pb::TrainTask::default()
        };
        let made = own.teach(task("adds"), &run).unwrap();
        assert_eq!(
            (made.weights, made.spec.unwrap().labels),
            (vec![7], vec!["a".to_owned()])
        );
        let why = own.teach(task("other"), &run).unwrap_err();
        assert_eq!(why, "this worker doesn't train other");
    }
}
