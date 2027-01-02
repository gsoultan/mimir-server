// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! What one job of the queue does: reads its examples, has them taught, and
//! makes a model of what came out, or a new version of the model it went on
//! from.

use std::borrow::Cow;

use mimir_arch::registry::output;
use mimir_arch::{Architecture, Spec};
use mimir_data::text::go_quote;

use crate::error::{Error, Result};
use crate::exam::{take_file, unsupported};
use crate::frozen::{without_tests, LeftOut};
use crate::jobs::{Dataset, Datasets, Job, Level, Model, Ran, Workers};
use crate::load::Source;
use crate::memory::BUDGET_SHARE;
use crate::past::Past;
use crate::refresh::fetch_need;
use crate::renew::score_base;
use crate::runner::{Following, Runner};
use crate::settings::{DatasetKind, Settings};
use crate::task::{go_on, resolve, Base, Follow, Outcome, Task};

/// What a run goes on from, if anything.
#[derive(Default)]
struct Start {
    base: Option<Base>,
    /// The run that made the model it is of, "" when someone uploaded that.
    made_by: String,
    /// The model the pass becomes a version of.
    replaces: Option<Model>,
    /// The language model, or the fine-tune of one, a fine-tune starts
    /// from.
    tunes: Option<Model>,
}

/// What becomes of a pass that continued a model.
struct Verdict {
    /// It answers from now on; else it is only kept.
    live: bool,
    /// What the run's page says, and what the version's says.
    note: String,
    kept: &'static str,
}

/// A pass and the model it continued.
struct Pass<'a> {
    job: &'a Job,
    arch: &'a Architecture,
    dataset: &'a Dataset,
    source: &'a Source,
    /// The version answering now, as it was read when the run began; None
    /// when the run was asked to learn from scratch.
    base: Option<&'a Base>,
    past: &'a Past,
    was: &'a Model,
    /// The model the pass made.
    now: &'a Model,
    made: &'a Outcome,
}

impl Runner {
    /// Runs j, here or on a worker, and gives the id of the model it made;
    /// none for a study.
    pub(crate) fn train(&self, j: &Job, follow: &Following<'_>) -> Result<String> {
        let custom: Option<Architecture>;
        let a = match mimir_arch::lookup(&j.architecture) {
            Some(a) => a,
            None => {
                let workers = self.at.workers.as_ref();
                custom = workers.and_then(|w| w.custom(&j.architecture));
                custom.as_ref().ok_or_else(|| {
                    let name = go_quote(&j.architecture);
                    Error::Other(format!(
                        "the model type {name} isn't available on this server"
                    ))
                })?
            }
        };
        let datasets = &*self.at.datasets;
        let d = datasets
            .dataset(&j.dataset_id)
            .map_err(|e| e.during("the dataset is gone"))?;
        let mut source = datasets.source(&d)?;
        let benchmarked = match source.kind {
            DatasetKind::Table => leave_benchmarks_out(datasets, &d, &mut source)?,
            _ => LeftOut::default(),
        };
        let start = self.start_from(j, a)?;
        let from = start.base.as_ref().map(|_| start.made_by.as_str());
        let past = Past::of(&*self.at.jobs, j, a, &source, &benchmarked, from)?;
        let folder = self.at.jobs.folder(&j.id);
        let task = Task {
            arch: a,
            source: &source,
            settings: self.settings_here(j),
            history: j.history.clone(),
            checkpoints: folder.as_deref(),
            base: start.base.as_ref().filter(|_| !past.knows()),
            ready: None,
            group: None,
        };
        let mut made = self.teach(j, &d, &task, follow)?;
        let follow = &follow.storing();
        self.keep_report(j, &d, benchmarked, &past, &mut made);
        if !j.study_of.is_empty() {
            // A study's report is all it makes; the run it studies keeps
            // its model.
            return match made.report.is_some_and(|r| r.study.is_some()) {
                true => Ok(String::new()),
                false => Err(Error::other("the worker that ran it doesn't know how to find out whether more examples would help; update it")),
            };
        }
        let now = self.describe(j, a, start.tunes.as_ref(), &made);
        if let Some(was) = &start.replaces {
            let pass = Pass {
                job: j,
                arch: a,
                dataset: &d,
                source: &source,
                base: start.base.as_ref(),
                past: &past,
                was,
                now: &now,
                made: &made,
            };
            if self.add_version(&pass, follow)? {
                return Ok(was.id.clone());
            }
        }
        go_on(follow)?;
        if start.replaces.is_none() && start.tunes.is_none() && !j.start_from.is_empty() {
            self.set_note(j, &made, match made.fresh {
                _ if past.knows() => "The model to start from may know some of the examples this one is scored or tested on, so this one learned from scratch.",
                true => "The model to start from reads other columns or can't take new answers, so this one learned from scratch.",
                false => "Started from what the chosen model had learned.",
            });
        } else if made.devices > 1 {
            self.set_note(j, &made, "");
        }
        let created = self.at.models.create(&now, &made.weights);
        created.map_err(|e| e.during("couldn't store the model"))
    }

    /// Reads what j's run goes on from.
    fn start_from(&self, j: &Job, a: &Architecture) -> Result<Start> {
        let models = &self.at.models;
        if a.answers == output::WRITTEN && !j.base_model_id.is_empty() {
            return self.fine_tune(j);
        }
        // What a model's weights carry over to: its answers and columns
        // both have to match.
        let base = |m: &Model, what: &str| -> Result<Base> {
            let weights = models.weights(&m.id).map_err(|e| e.during(what))?;
            let own = Spec {
                input_shape: m.input_shape.clone(),
                labels: m.labels.clone(),
                ..Spec::default()
            };
            Ok(Base {
                weights,
                labels: resolve(a, &own).labels,
                features: m.features.clone(),
                adapter: Vec::new(),
            })
        };
        if !j.base_model_id.is_empty() {
            // A keep-learning pass continues from the model the chain
            // made, unless asked to learn from scratch: it still becomes a
            // version.
            const WHAT: &str = "couldn't read the model to continue from";
            let was = match models.model(&j.base_model_id) {
                Ok(m) => m,
                // Deleted since: start fresh, as a new model.
                Err(Error::NotFound) => return Ok(Start::default()),
                Err(e) => return Err(e.during(WHAT)),
            };
            let base = (!j.fresh).then(|| base(&was, WHAT)).transpose()?;
            return Ok(Start {
                base,
                made_by: was.job_id.clone(),
                replaces: Some(was),
                tunes: None,
            });
        }
        if !j.start_from.is_empty() {
            // A new model that starts from what another one learned; it
            // replaces nothing.
            let from = models
                .model(&j.start_from)
                .map_err(|e| e.during("the model to start from is gone"))?;
            return Ok(Start {
                base: Some(base(&from, "couldn't read the model to start from")?),
                made_by: from.job_id,
                ..Start::default()
            });
        }
        Ok(Start::default())
    }

    /// Reads the language model a fine-tune starts from: its file or, for
    /// a fine-tune of a fine-tune, the first one's language model with
    /// what that one learned.
    fn fine_tune(&self, j: &Job) -> Result<Start> {
        let models = &self.at.models;
        let from = models
            .model(&j.base_model_id)
            .map_err(|e| e.during("the language model to fine-tune is gone"))?;
        let mut adapter = Vec::new();
        let mut root = Cow::Borrowed(&from.id);
        if !from.base_model_id.is_empty() {
            let gone = format!(
                "the language model {} was fine-tuned from is gone",
                from.name
            );
            let first = models.model(&from.base_model_id);
            root = Cow::Owned(first.map_err(|e| e.during(&gone))?.id);
            let learned = models.weights(&from.id);
            adapter = learned
                .map_err(|e| e.during("couldn't read the fine-tune to continue from"))?
                .bytes()
                .to_vec();
        }
        let weights = models
            .weights(&root)
            .map_err(|e| e.during("couldn't read the language model to fine-tune"))?;
        Ok(Start {
            base: Some(Base {
                weights,
                labels: Vec::new(),
                features: Vec::new(),
                adapter,
            }),
            made_by: from.job_id.clone(),
            replaces: None,
            tunes: Some(from),
        })
    }

    /// Has t taught by a worker, or several together, or else here.
    fn teach(&self, j: &Job, d: &Dataset, t: &Task<'_>, follow: &Following<'_>) -> Result<Outcome> {
        let ran = self.workers_for(&j.id).and_then(|w| {
            let _waits = follow.waits();
            let together = self.teach_together(w, j, d, t, follow);
            together.or_else(|| w.train(&j.id, &j.run_on, t, follow))
        });
        match ran {
            Some((_, Err(Error::WaitForWorkers))) => return Err(Error::NoWorker),
            Some((worker, made)) => {
                // A run may end before a worker has it.
                if !worker.is_empty() {
                    let noted = self.at.jobs.set_worker(&j.id, &worker);
                    self.note(&j.id, "the worker that ran it", noted);
                }
                return made;
            }
            None => {}
        }
        // The code of a custom kind is only on the workers that run it.
        if !self.at.host.trains_here() || !j.run_on.is_empty() || t.arch.custom {
            return Err(Error::NoWorker);
        }
        self.teach_here(&j.id, t, follow)
    }

    /// Has t taught by several workers together, when it is to be split: a
    /// network trains on all of them, and trees or a straight line on a
    /// big table are learned in parts, a share of the rows each, and the
    /// parts merged.
    fn teach_together(
        &self,
        w: &dyn Workers,
        j: &Job,
        d: &Dataset,
        t: &Task<'_>,
        follow: &dyn Follow,
    ) -> Ran {
        if !j.run_on.is_empty() || !j.study_of.is_empty() {
            return None;
        }
        let rows = usize::try_from(d.rows).unwrap_or(0);
        let (most, asked) = self.group_size(j, t.arch, rows);
        if most < 2 {
            return None;
        }
        let least = if asked { most } else { 0 };
        w.train_group(&j.id, most, least, t, follow)
    }

    /// Stores the run's report, with what only the queue knows.
    fn keep_report(
        &self,
        j: &Job,
        d: &Dataset,
        benchmarked: LeftOut,
        past: &Past,
        made: &mut Outcome,
    ) {
        let Some(r) = &mut made.report else {
            return;
        };
        (r.benchmark, r.benchmarks) = (benchmarked.rows, benchmarked.benchmarks);
        r.new_to_it = *past != Past::Anew && (made.fresh || !past.spoilt(r));
        r.skipped = d.skipped;
        if let Some(s) = &d.sample {
            (r.query_seen, r.query_kept) = (s.seen, s.kept);
        }
        let kept = self.at.jobs.set_report(&j.id, r);
        self.note(&j.id, "the run's report", kept);
    }

    /// The model j's run made, as it is stored.
    fn describe(&self, j: &Job, a: &Architecture, tunes: Option<&Model>, made: &Outcome) -> Model {
        let mut m = Model {
            name: j.name.clone(),
            description: j.description.clone(),
            architecture: a.name.clone(),
            job_id: j.id.clone(),
            team_id: j.team_id.clone(),
            accuracy: made.right().unwrap_or_default(),
            ..Model::default()
        };
        // A model taught on a worker stays there, unless that worker only
        // teaches, and then it runs wherever there is room. Language,
        // search and speech models run on the console, as the ones
        // uploaded do.
        let workers = self.at.workers.as_ref();
        let teaches_only =
            !j.run_on.is_empty() && workers.is_some_and(|w| w.training_only(&j.run_on));
        if tunes.is_none() && !a.on_console && !teaches_only {
            m.worker_id.clone_from(&j.run_on);
        }
        if let Some(from) = tunes {
            // It keeps the chat settings of the model it came from.
            m.language = from.language.clone();
            m.base_model_id = match from.base_model_id.as_str() {
                "" => from.id.clone(),
                root => root.to_owned(),
            };
        }
        if !a.fixed() {
            m.input_shape.clone_from(&made.spec.input_shape);
            m.labels.clone_from(&made.spec.labels);
            m.features.clone_from(&made.features);
            m.columns.clone_from(&made.columns);
            if a.reads_photos() {
                (m.piece, m.shown) = crate::closely::looks(&made.weights);
            }
        }
        m
    }

    /// Notes what a run did with its result, after what its job already
    /// says.
    fn set_note(&self, j: &Job, made: &Outcome, note: &str) {
        let spread = match made.devices {
            0 | 1 => String::new(),
            n => format!("Trained on {n} GPUs at once."),
        };
        let mut parts = vec![j.note.as_str(), note, spread.as_str()];
        parts.retain(|p| !p.is_empty());
        let noted = self.at.jobs.set_note(&j.id, &parts.join(" "));
        self.note(&j.id, "the run's note", noted);
    }

    /// Stores the pass as a version of the model it continued; false when
    /// that one was deleted while it ran.
    fn add_version(&self, p: &Pass<'_>, follow: &dyn Follow) -> Result<bool> {
        let mut v = self.judge(p, follow);
        go_on(follow)?;
        // A model set to try new versions first puts a better pass on
        // trial on a share of its questions, for someone to put live.
        let share = p.was.new_version_share;
        let trying = v.live && share > 0;
        if trying {
            v = Verdict {
                live: false,
                note: format!("Trying it on {share}% of the questions first; put it live from the model's page."),
                kept: "Made to be tried on part of the questions before it goes live.",
            };
        }
        let (models, id) = (&self.at.models, &p.was.id);
        let version = match models.add_version(id, p.now, &p.made.weights, v.live, v.kept) {
            Ok(version) => version,
            Err(Error::NotFound) => return Ok(false),
            Err(e) => return Err(e.during("couldn't update the model")),
        };
        if trying {
            if let Err(e) = models.start_trial(id, &version.id, share) {
                let what = format!("couldn't start the new version's trial: {e}");
                self.log(Level::Warn, &p.job.id, &what);
                v.note = "Kept it as a new version, but couldn't start trying it; put it live from the model's page.".to_owned();
            }
        }
        let note = format!("{} This pass is version {}.", v.note, version.number);
        self.set_note(p.job, p.made, &note);
        Ok(true)
    }

    /// Whether a pass replaces the version answering now: only when it did
    /// at least as well, so apps never get a worse answer without someone
    /// choosing it.
    fn judge(&self, p: &Pass<'_>, follow: &dyn Follow) -> Verdict {
        let mut v = self.compare(p, follow);
        if !v.live {
            return v;
        }
        // It must also get as many of the model's test questions right.
        match self.examine(p, follow) {
            Exam::None => {}
            Exam::Passed(how) => {
                v.note.push(' ');
                v.note.push_str(&how);
            }
            Exam::Failed(why) => {
                v = Verdict {
                    live: false,
                    note: why,
                    kept: "Not put live: it got fewer of its test questions right than the version answering then.",
                }
            }
        }
        v
    }

    /// Compares how the pass did with how the version answering now does
    /// on the same rows kept aside, when that one can read them and never
    /// learned from them: a newer file's rows aren't the ones its own score
    /// came from.
    fn compare(&self, p: &Pass<'_>, follow: &dyn Follow) -> Verdict {
        let live = |note: &str, kept| Verdict {
            live: true,
            note: note.to_owned(),
            kept,
        };
        if p.job.fresh {
            // A pass asked to start over replaces examples that were
            // wrong, so the version answering now scored on wrong rows:
            // its score can't hold the pass back.
            return live(
                "Learned from scratch, as asked, and replaced the model.",
                "Learned from scratch, as asked.",
            );
        }
        if *p.past == Past::Flattered {
            return live(
                "This pass learned from scratch and replaced the model. The version before may have known some of the examples it was scored on, so the two can't be compared.",
                "Learned from scratch: the version before may have known some of the examples it was scored on.",
            );
        }
        let report = p.made.report.as_ref();
        if !p.made.fresh && report.is_some_and(|r| p.past.spoilt(r)) {
            return Verdict {
                live: false,
                note: "Kept the previous version: an older worker taught this pass and scored it on examples the model already knew. Update that worker.".to_owned(),
                kept: "Not put live: an older worker scored it on examples the model already knew.",
            };
        }
        let same = match p.base {
            Some(base) if !p.made.fresh => self.score_base(p, base, follow),
            _ => None,
        };
        let was = same.unwrap_or(p.was.accuracy);
        let (before, now) = (was * 100.0, p.now.accuracy * 100.0);
        if p.now.accuracy + 1e-9 < was {
            let on = match same {
                Some(_) => "on the same examples kept aside it got",
                None => "it got",
            };
            return Verdict {
                live: false,
                note: format!(
                    "Kept the previous version: {on} {before:.0}% right, this pass {now:.0}%."
                ),
                kept: "Not put live: it did worse than the version answering then.",
            };
        }
        if p.made.fresh {
            return live(
                "The columns or answers changed, so it learned from scratch and replaced the model.",
                "Learned from scratch: the columns or answers changed.",
            );
        }
        if p.past.knows() {
            return live(
                "This pass learned from scratch, as the version before may know some of the examples it is scored or tested on. It did at least as well and replaced the model.",
                "Learned from scratch: the version before may know some of the examples it is scored or tested on.",
            );
        }
        match same {
            Some(_) => live(&format!("Updated the model with what it learned from the latest examples: {now:.0}% right on the examples kept aside, where the previous version got {before:.0}%."), ""),
            None => live("Updated the model with what it learned from the latest examples.", ""),
        }
    }

    /// The settings of j for a run here, which plans to fit the memory it may
    /// use.
    fn settings_here(&self, j: &Job) -> Settings {
        let mut settings = j.settings.clone();
        if let Some(most) = self.at.host.memory_limit() {
            settings.budget = (most as f64 * BUDGET_SHARE) as i64;
        }
        settings
    }

    /// Scores the version answering now on the rows the pass was scored
    /// on, when memory allows reading the examples again and that version
    /// didn't learn from them; else the pass is judged against the score that
    /// version had when it was made.
    fn score_base(&self, p: &Pass<'_>, base: &Base, follow: &dyn Follow) -> Option<f64> {
        if !self.at.host.admit(fetch_need(p.dataset)) {
            return None;
        }
        let settings = self.settings_here(p.job);
        // Of a run that is gone it is unknown what it learned from.
        let run = (!p.was.job_id.is_empty()).then(|| self.at.jobs.report(&p.was.job_id));
        let made = run.map(Result::unwrap_or_default);
        score_base(p.source, p.arch, &settings, base, made.as_ref(), follow).unwrap_or_else(|e| {
            let what = format!("couldn't score the version answering now on the new examples: {e}");
            self.log(Level::Warn, &p.job.id, &what);
            None
        })
    }

    /// Has the pass and the version answering now answer the test
    /// questions saved for the model.
    fn examine(&self, p: &Pass<'_>, follow: &dyn Follow) -> Exam {
        let (was, now) = (p.was.asked(), p.now.asked());
        if unsupported(&was, p.arch)
            .or(unsupported(&now, p.arch))
            .is_some()
            || p.made.weights.is_empty()
        {
            return Exam::None;
        }
        let couldnt = |what: &str, e: Error| {
            let what = format!("couldn't read {what}: {e}");
            self.log(Level::Warn, &p.job.id, &what);
        };
        let models = &self.at.models;
        let questions = match models.questions(&p.was.id) {
            Ok(q) if q.is_empty() => return Exam::None,
            Ok(q) => q,
            Err(e) => {
                couldnt("the model's test questions", e);
                return Exam::None;
            }
        };
        let score =
            |v, weights: &[u8]| take_file(p.arch, v, &p.was.cutoff, &questions, weights, follow);
        let now = score(&now, &p.made.weights);
        let how = format!(
            "It got {} of its {} test questions right.",
            now.right, now.total
        );
        let weights = match p.base {
            Some(b) => b.weights.clone(),
            None => match models.weights(&p.was.id) {
                Ok(w) => w,
                Err(e) => {
                    couldnt("the version answering now for its test questions", e);
                    return Exam::Passed(how);
                }
            },
        };
        let was = score(&was, weights.bytes());
        if now.fewer(&was) {
            return Exam::Failed(format!(
                "Kept the previous version: it got {} of the {} test questions right, this pass {}.",
                was.right, was.total, now.right
            ));
        }
        Exam::Passed(how)
    }
}

/// How a pass did on its model's test questions, for the run's page.
enum Exam {
    /// There are none, or they couldn't be asked.
    None,
    Passed(String),
    Failed(String),
}

/// Takes the rows a dataset's benchmarks froze, which nothing may learn
/// from, out of its table, and says how many that was and whose.
pub fn leave_benchmarks_out(
    datasets: &dyn Datasets,
    d: &Dataset,
    table: &mut Source,
) -> Result<LeftOut> {
    let (mut tests, mut out) = (Vec::new(), LeftOut::default());
    for b in datasets.benchmarks(&d.id)? {
        if let Some(rows) = b.rows {
            tests.push(rows);
            out.benchmarks.push(b.id);
        }
    }
    if let Some((left, rows)) = without_tests(&table.file, &tests, &d.fixes)? {
        (table.file, out.rows) = (left.into(), rows);
    }
    Ok(out)
}
