// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! What this program does as a worker: it answers with the kinds of model the
//! server knows and teaches them, on this machine.

use std::collections::{HashMap, HashSet};
use std::path::{Component, Path, PathBuf};
use std::sync::{Mutex, MutexGuard, PoisonError};
use std::time::{Duration, SystemTime};

use mimir_api::mimir::v1 as pb;
use mimir_arch::gpu::learns_on_gpu;
use mimir_arch::registry::{self, output};
use mimir_arch::{Architecture, Spec};
use mimir_cluster::worker::{
    Answers, Group, Model, Prediction, Progress, Run, Teaches, Unanswered,
};
use mimir_cluster::{Guard, Level};
use mimir_runtime::{compute_budget_at, in_memory, set_compute_budget, Answer, Cache, Cancel};
use mimir_training::memory::BUDGET_SHARE;
use mimir_training::{DatasetKind, Epoch, Error, Follow, Task};

use super::{digits, starting, tasks};
use crate::training::wire;

/// How long the checkpoints of a run that was left half done are kept, for
/// when it comes again.
const KEPT: Duration = Duration::from_secs(30 * 24 * 60 * 60);

/// The models loaded on this worker, and what its runs keep on its disk.
///
/// The worker hands each model's weights over once and bounds how many
/// models stay loaded (`-model-cache-mb`), so the cache here has no limit
/// of its own.
pub struct Builtin {
    /// The data folder: checkpoints, the handwritten digits and ready-made
    /// networks go there.
    data: PathBuf,
    memory: Guard,
    cache: Cache,
    /// Which version of each model is loaded, by the model's id.
    held: Mutex<HashMap<String, String>>,
    /// The jobs taught now.
    taught: Mutex<HashSet<String>>,
    /// Whether it teaches only what learns on a GPU.
    only_on_gpu: bool,
}

/// A job that is taught now, until this is dropped.
struct Teaching<'a> {
    builtin: &'a Builtin,
    job: &'a str,
}

impl Drop for Teaching<'_> {
    fn drop(&mut self) {
        lock(&self.builtin.taught).remove(self.job);
    }
}

fn lock<T>(of: &Mutex<T>) -> MutexGuard<'_, T> {
    of.lock().unwrap_or_else(PoisonError::into_inner)
}

impl Builtin {
    /// One that keeps its files in `data`, and plans its runs to fit in
    /// the budget of `memory`.
    pub fn new(data: impl Into<PathBuf>, memory: Guard) -> Builtin {
        Builtin {
            data: data.into(),
            memory,
            cache: Cache::new(0),
            held: Mutex::default(),
            taught: Mutex::default(),
            only_on_gpu: false,
        }
    }

    /// Has it teach only the kinds that learn on a GPU, when `rented` says
    /// that this machine is paid for its GPU: any other run would keep the
    /// machine up while the GPU has nothing to do.
    #[must_use]
    pub fn only_on_gpu(mut self, rented: bool) -> Builtin {
        self.only_on_gpu = rented;
        self
    }

    fn held(&self) -> MutexGuard<'_, HashMap<String, String>> {
        lock(&self.held)
    }

    /// Notes that a job is taught, whose checkpoints are in use then.
    fn teaching<'a>(&'a self, job: &'a str) -> Teaching<'a> {
        lock(&self.taught).insert(job.to_owned());
        Teaching { builtin: self, job }
    }

    /// Removes the checkpoints of runs that didn't come again for [`KEPT`].
    /// The server tells of a run whose result it has stored; nobody does of
    /// one that was deleted, or went on elsewhere.
    fn tidy(&self) {
        let now = SystemTime::now();
        let Ok(folders) = std::fs::read_dir(self.data.join("training")) else {
            return; // nothing was ever taught here
        };
        for folder in folders.flatten() {
            let used = folder.metadata().and_then(|m| m.modified());
            let old = used.is_ok_and(|at| now.duration_since(at).is_ok_and(|past| past > KEPT));
            if !old {
                continue;
            }
            let job = folder.file_name();
            // Held until the folder is gone, so that its job can't begin
            // in the meantime.
            let taught = lock(&self.taught);
            if !job.to_str().is_some_and(|job| taught.contains(job)) {
                // One that can't be removed is only space.
                let _ = std::fs::remove_dir_all(folder.path());
            }
        }
    }

    /// The memory in bytes a run plans to fit, 0 for no plan. Each member
    /// of a group learns from its share of the rows, so the table it may
    /// plan for is that much larger.
    fn budget(&self, members: usize) -> i64 {
        #[allow(clippy::cast_possible_truncation, clippy::cast_precision_loss)] // bytes
        let own = (self.memory.limit().max(0) as f64 * BUDGET_SHARE) as i64;
        own.saturating_mul(i64::try_from(members).unwrap_or(1).max(1))
    }

    /// Where a job's checkpoints go; nowhere for one whose id isn't the
    /// name of a folder.
    fn checkpoints(&self, job: &str) -> Option<PathBuf> {
        let mut parts = Path::new(job).components();
        let named = matches!(
            (parts.next(), parts.next()),
            (Some(Component::Normal(name)), None) if name == job
        );
        named.then(|| self.data.join("training").join(job))
    }
}

/// What a model reads and answers: its kind's own where that is built in,
/// or else what the server says.
fn spec(a: &Architecture, m: &Model) -> Spec {
    if a.fixed() {
        return Spec {
            input_shape: a.input_shape.clone(),
            labels: a.labels.clone(),
            ..Spec::default()
        };
    }
    let shape = m.input_shape.iter();
    Spec {
        input_shape: shape.map(|&n| usize::try_from(n).unwrap_or(0)).collect(),
        labels: m.labels.clone(),
        ..Spec::default()
    }
}

fn kind(name: &str) -> Result<&'static Architecture, String> {
    mimir_arch::lookup(name).ok_or_else(|| format!("this worker doesn't know {name}"))
}

impl Answers for Builtin {
    fn architectures(&self) -> Vec<String> {
        registry::all().iter().map(|a| a.name.clone()).collect()
    }

    fn load(&self, model: &Model, weights: Vec<u8>) -> Result<(), String> {
        let a = kind(&model.architecture)?;
        if a.answers == output::WRITTEN {
            return Ok(()); // `answer` says where they run
        }
        // The budget goes by how short memory is now.
        set_compute_budget(room(&self.memory));
        let file = || in_memory(&weights);
        let (id, version) = (&model.id, &model.version);
        self.cache
            .load(&Cancel::new(), id, version, a, &spec(a, model), &file)
            .map_err(|e| e.to_string())?;
        self.held().insert(id.clone(), version.clone());
        Ok(())
    }

    fn unload(&self, model: &Model) {
        let mut held = self.held();
        // A newer version may have come in its place.
        if held.get(&model.id) == Some(&model.version) {
            held.remove(&model.id);
            self.cache.forget(&model.id);
        }
    }

    fn answer(&self, model: &Model, input: &[f32]) -> Result<Prediction, Unanswered> {
        let a = kind(&model.architecture).map_err(Unanswered::Failed)?;
        if a.answers == output::WRITTEN {
            let why = "language models run on the console, not on workers";
            return Err(Unanswered::Failed(why.to_owned()));
        }
        set_compute_budget(room(&self.memory));
        let spec = spec(a, model);
        self.cache
            .ask(&Cancel::new(), &model.id, &model.version, &spec, input)
            .ok_or(Unanswered::NeedWeights)?
            .and_then(|reply| reply.wait())
            .map(|output| {
                let answer = Answer::new(output);
                Prediction {
                    output: answer.output,
                    probabilities: answer.probability,
                }
            })
            .map_err(|e| Unanswered::Failed(e.to_string()))
    }
}

impl Teaches for Builtin {
    /// All of them, but on a machine rented for its GPU: a worker says of
    /// the whole of what it knows whether it teaches. A kind that can't be
    /// taught yet fails its run saying so.
    fn architectures(&self) -> Vec<String> {
        let mut all = Answers::architectures(self);
        if self.only_on_gpu {
            all.retain(|kind| learns_on_gpu(kind, true));
        }
        all
    }

    /// All but the language models, whose fine-tunes take one worker. None
    /// on a machine rented for its GPU, as those that share a run teach it
    /// on their processors.
    fn in_groups(&self) -> Vec<String> {
        if self.only_on_gpu {
            return Vec::new();
        }
        let all = registry::all().iter();
        all.filter(|a| a.answers != output::WRITTEN)
            .map(|a| a.name.clone())
            .collect()
    }

    fn teach(&self, mut task: pb::TrainTask, run: &Run) -> Result<pb::TrainResult, String> {
        let job = std::mem::take(&mut task.job_id);
        let _taught = self.teaching(&job);
        self.tidy();
        let arch = kind(&task.architecture)?;
        let digits = self.data.join("datasets").join("mnist");
        let source = tasks::source(&mut task, &digits);
        if source.kind == DatasetKind::Mnist {
            digits::fetch(&digits, run.stop())?;
        }
        let ready = mimir_arch::starting::of(&arch.name)
            .map(|known| starting::fetch(&starting::folder(&self.data), known, run.stop()))
            .transpose()?;
        let base = tasks::base(&mut task)?;
        let group = run.group().map(|group| Together { group, run });
        let mut settings = tasks::settings(task.settings.take().unwrap_or_default());
        settings.budget = self.budget(group.as_ref().map_or(1, |g| g.group.size));
        let checkpoints = self.checkpoints(&job);
        let taught = mimir_training::fit(
            &Task {
                arch,
                source: &source,
                settings,
                history: wire::history(task.history),
                checkpoints: checkpoints.as_deref(),
                base: base.as_ref(),
                ready: ready.as_deref(),
                group: group.as_ref().map(|g| g as &dyn mimir_training::Group),
            },
            &Following {
                run,
                memory: &self.memory,
            },
        );
        Ok(tasks::made(taught.map_err(|e| e.to_string())?))
    }

    /// Removes the job's checkpoints.
    fn forget(&self, job_id: &str) {
        if let Some(folder) = self.checkpoints(job_id) {
            let _ = std::fs::remove_dir_all(folder);
        }
    }
}

/// A run of the link, as teaching sees it.
struct Following<'a> {
    run: &'a Run,
    memory: &'a Guard,
}

impl Follow for Following<'_> {
    fn progress(&self, epoch: usize, step: usize, steps: usize, history: &[Epoch]) {
        let small = |n| i32::try_from(n).unwrap_or(i32::MAX);
        self.run.progress(Progress {
            epoch: small(epoch),
            step: small(step),
            steps: small(steps),
            history: wire::epochs(history),
        });
    }

    fn stopped(&self) -> bool {
        self.run.stopped().is_some()
    }

    fn room(&self) -> Option<usize> {
        let room = room(self.memory);
        (room > 0).then(|| usize::try_from(room).unwrap_or(usize::MAX))
    }
}

/// The part of a memory budget that computations may hold at once, less of
/// it while memory is critically short; 0 for no bound. The rest is for
/// loaded models, requests and the program itself.
fn room(memory: &Guard) -> u64 {
    let normal = u64::try_from(memory.limit()).unwrap_or(0) / 4 * 3;
    compute_budget_at(memory.level() == Level::Critical, normal)
}

/// A group of the link, as teaching sees it.
struct Together<'a> {
    group: &'a Group,
    run: &'a Run,
}

impl mimir_training::Group for Together<'_> {
    fn rank(&self) -> usize {
        self.group.rank
    }

    fn size(&self) -> usize {
        self.group.size
    }

    fn mean(&self, values: &[f32], weight: f64) -> mimir_training::Result<Vec<f32>> {
        let mean = self.group.mean(values.to_vec(), weight);
        mean.map_err(|why| match self.run.stopped() {
            Some(_) => Error::Stopped,
            None => Error::Other(why),
        })
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;
    use mimir_cluster::{Stop, Why};
    use std::sync::Arc;

    fn builtin(name: &str) -> Builtin {
        let id = uuid::Uuid::now_v7();
        let data = std::env::temp_dir().join(format!("mimir-builtin-{name}-{id}"));
        Builtin::new(data, Guard::default())
    }

    /// People who buy when they are older than forty.
    fn task(architecture: &str, epochs: i32) -> pb::TrainTask {
        let rows = (0..240u32).map(|n| {
            let (age, height) = (20 + n * 7 % 41, 150 + n * 13 % 47);
            let bought = if age > 40 { "yes" } else { "no" };
            format!("{age},{height},{bought}\n")
        });
        let csv: String = std::iter::once("age,height,bought\n".to_owned())
            .chain(rows)
            .collect();
        pb::TrainTask {
            job_id: "019b0000-0000-7000-8000-000000000001".to_owned(),
            architecture: architecture.to_owned(),
            settings: Some(pb::TrainingSettings {
                epochs,
                batch_size: 16,
                learning_rate: 0.01,
                hold_out: 0.2,
                ..pb::TrainingSettings::default()
            }),
            dataset_kind: pb::DatasetKind::Table,
            csv: csv.into_bytes(),
            target: "bought".to_owned(),
            ..pb::TrainTask::default()
        }
    }

    fn model(architecture: &str, version: &str, made: &pb::TrainResult) -> Model {
        let spec = made.spec.clone().unwrap();
        Model {
            id: "m".to_owned(),
            architecture: architecture.to_owned(),
            input_shape: spec.input_shape,
            labels: spec.labels,
            features: spec.features,
            version: version.to_owned(),
            server_version: String::new(),
        }
    }

    #[test]
    fn it_teaches_a_table_and_answers_with_what_it_made() {
        let b = builtin("teaches");
        for architecture in ["table-mlp", "table-linear", "table-forest"] {
            let heard = Arc::new(Mutex::new(Vec::new()));
            let run = Run::new(Stop::new(), {
                let heard = heard.clone();
                move |p| heard.lock().unwrap().push(p)
            });
            let made = b.teach(task(architecture, 5), &run).unwrap();
            assert!(!heard.lock().unwrap().is_empty(), "{architecture}");
            // The next run of this job is of another kind.
            b.forget(&task(architecture, 5).job_id);
            let report: serde_json::Value = serde_json::from_slice(&made.report).unwrap();
            assert_eq!(report["kind"], "class");
            let m = model(architecture, "1", &made);
            assert_eq!(b.answer(&m, &[58.0, 170.0]), Err(Unanswered::NeedWeights));
            b.load(&m, made.weights.clone()).unwrap();
            let yes = m.labels.iter().position(|l| l == "yes").unwrap();
            let chance = |age| b.answer(&m, &[age, 170.0]).unwrap().probabilities[yes];
            assert!(chance(58.0) > chance(22.0), "{architecture}");

            // Of two versions, letting go of the old keeps the new.
            let newer = model(architecture, "2", &made);
            b.load(&newer, made.weights).unwrap();
            b.unload(&m);
            assert_eq!(b.answer(&m, &[58.0, 170.0]), Err(Unanswered::NeedWeights));
            assert!(b.answer(&newer, &[58.0, 170.0]).is_ok());
            b.unload(&newer);
            let gone = b.answer(&newer, &[58.0, 170.0]);
            assert_eq!(gone, Err(Unanswered::NeedWeights));
        }
        // Runs whose results arrived leave no checkpoints.
        let left = std::fs::read_dir(b.data.join("training"));
        assert!(left.map_or(0, Iterator::count) == 0);
        let _ = std::fs::remove_dir_all(&b.data);
    }

    /// A run whose result was lost on the way comes again with the passes
    /// it took, and takes none of them twice.
    #[test]
    fn a_run_that_comes_again_goes_on_from_what_was_kept() {
        let b = builtin("again");
        let teach = |history| {
            let run = Run::new(Stop::new(), |_| {});
            let task = pb::TrainTask {
                history,
                ..task("table-mlp", 3)
            };
            b.teach(task, &run).unwrap()
        };
        let first = teach(Vec::new());
        let mut told = first.history.clone();
        for pass in &mut told {
            pass.loss = 99.0; // which no pass of this table comes to
        }
        let again = teach(told.clone());
        assert_eq!(
            (again.history, again.weights),
            (told.clone(), first.weights)
        );
        b.forget(&task("table-mlp", 3).job_id);
        let anew = teach(told).history;
        assert_eq!(anew.len(), 3);
        assert!(anew.iter().all(|pass| pass.loss < 99.0));
        let _ = std::fs::remove_dir_all(&b.data);
    }

    /// The server only tells of a run whose model it has stored.
    #[cfg(unix)]
    #[test]
    fn checkpoints_nobody_came_back_for_are_removed() {
        let b = builtin("tidy");
        let ours = task("table-mlp", 2);
        let left = |job: &str, days: u64| {
            let folder = b.data.join("training").join(job);
            std::fs::create_dir_all(&folder).unwrap();
            std::fs::write(folder.join("kept"), "").unwrap();
            let at = SystemTime::now() - Duration::from_secs(days * 24 * 60 * 60);
            let opened = std::fs::File::open(&folder).unwrap();
            opened.set_modified(at).unwrap();
            folder
        };
        let (old, newer) = (left("old", 31), left("newer", 29));
        // One that comes again at last, and one that is taught beside it.
        let (again, beside) = (left(&ours.job_id, 31), left("beside", 31));
        let _taught = b.teaching("beside");
        b.teach(ours, &Run::new(Stop::new(), |_| {})).unwrap();
        assert!(!old.exists());
        for folder in [newer, beside, again.clone()] {
            assert!(folder.join("kept").exists(), "{folder:?}");
        }
        // Each pass that is kept makes the folder new.
        let used = again.metadata().and_then(|m| m.modified()).unwrap();
        assert!(used.elapsed().unwrap() < Duration::from_secs(60 * 60));
        let _ = std::fs::remove_dir_all(&b.data);
    }

    #[test]
    fn mistakes_and_stops_end_a_run() {
        let b = builtin("ends");
        let run = Run::new(Stop::new(), |_| {});
        let mut wrong = task("table-mlp", 2);
        wrong.target = "nothing".to_owned();
        let why = b.teach(wrong, &run).unwrap_err();
        assert!(why.starts_with("training: bad table: "), "{why}");
        assert!(why.contains("nothing"), "{why}");
        let why = b.teach(task("no-such-kind", 2), &run).unwrap_err();
        assert_eq!(why, "this worker doesn't know no-such-kind");

        let stop = Stop::new();
        let stopping = stop.clone();
        let run = Run::new(stop, move |_| {
            stopping.stop(Why::Asked);
        });
        let why = b.teach(task("table-mlp", 1_000_000), &run).unwrap_err();
        assert_eq!(why, "context canceled");
        let _ = std::fs::remove_dir_all(&b.data);
    }

    #[test]
    fn language_models_are_not_asked_here() {
        let b = builtin("language");
        let written = registry::all()
            .iter()
            .find(|a| a.answers == output::WRITTEN)
            .unwrap();
        let m = Model {
            id: "m".to_owned(),
            architecture: written.name.clone(),
            ..Model::default()
        };
        b.load(&m, vec![1, 2, 3]).unwrap();
        let why = "language models run on the console, not on workers";
        assert_eq!(
            b.answer(&m, &[1.0]),
            Err(Unanswered::Failed(why.to_owned()))
        );
        assert!(Teaches::architectures(&b).contains(&written.name));
        assert!(!b.in_groups().contains(&written.name));
    }

    #[test]
    fn a_machine_rented_for_its_gpu_teaches_what_learns_on_one() {
        let b = Builtin::new("data", Guard::default());
        let all = Teaches::architectures(&b);
        assert!(!b.in_groups().is_empty());
        let b = b.only_on_gpu(true);
        let taught = Teaches::architectures(&b);
        for kind in ["table-boost", "time-to-event", "language-model"] {
            assert!(taught.iter().any(|t| t == kind), "{kind}");
        }
        let left = all.iter().filter(|kind| !taught.contains(kind));
        assert!(left.clone().any(|kind| kind == "table-forest"));
        assert!(left.clone().any(|kind| kind == "table-mlp"));
        assert!(b.in_groups().is_empty());
        // It answers with whatever it is asked, as before.
        assert_eq!(Answers::architectures(&b), all);
    }

    #[test]
    fn a_job_keeps_its_checkpoints_in_its_own_folder_or_nowhere() {
        let b = Builtin::new("data", Guard::default());
        let folder = Path::new("data/training/019b").to_path_buf();
        assert_eq!(b.checkpoints("019b"), Some(folder));
        for job in ["", ".", "..", "../x", "/etc", "a/b", "a/"] {
            assert_eq!(b.checkpoints(job), None, "{job:?}");
        }
    }
}
