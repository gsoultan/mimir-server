// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! The kinds of model that are taught in a crate of their own,
//! mimir-teach: language models, the search models and rerankers made from
//! a table, those made from a ZIP of folders, and those that find things
//! in photos.
//!
//! This is the one place that calls it: it hands over a run's files, and
//! makes a run's outcome of what comes back.

use std::time::Instant;

use mimir_arch::media::SCENE_SIZE;
use mimir_arch::registry::output;
use mimir_arch::{Cells, Spec, Watch};
use mimir_data::schema::is_sound_name;
use mimir_runtime::LanguageModel;
use mimir_teach::writing::{Message, Writing};
use mimir_teach::{boxes, language, lora, masks, media, search, writing, BoxReport, Files};

use crate::archive::{photo_labels, sound_labels, Archive};
use crate::cells::read_cells;
use crate::error::{Error, Result};
use crate::memory::need_memory;
use crate::report::{ClassScore, Report};
use crate::settings::{DatasetKind, Epoch};
use crate::task::{millis, Base, Follow, Outcome, Task, Ticks};

/// The seed of the runs that make a model from folders.
const SEED: u64 = 42;

/// The kinds made from folders, and the one made from a table that reads a
/// question and a passage together.
const PHOTO_SEARCH: &str = "photo-search";
const SPEECH_TO_TEXT: &str = "speech-to-text";
const RERANKER: &str = "reranker";

impl From<mimir_teach::Error> for Error {
    fn from(e: mimir_teach::Error) -> Error {
        match e {
            mimir_teach::Error::Table(m) => Error::Table(m),
            mimir_teach::Error::Stopped => Error::Stopped,
            e => Error::Other(e.to_string()),
        }
    }
}

impl Files for Archive<'_> {
    fn names(&self) -> Vec<String> {
        Archive::names(self).map(str::to_owned).collect()
    }

    fn table(&self) -> Option<(String, Vec<u8>)> {
        Archive::table(self).ok()
    }

    fn find(&self, table: &str, cell: &str) -> Option<String> {
        Archive::find(self, table, cell).map(str::to_owned)
    }

    fn read(&self, name: &str, limit: usize) -> mimir_teach::Result<Vec<u8>> {
        Archive::read(self, name, limit).map_err(|e| match e {
            Error::Table(m) => mimir_teach::Error::Table(m),
            e => mimir_teach::Error::Other(e.to_string()),
        })
    }
}

/// How a language model spells what a fine-tune of it learns from.
struct Spelling(LanguageModel);

impl Spelling {
    fn of(base: &Base) -> Result<Spelling> {
        let model = LanguageModel::open(base.weights.clone());
        model.map(Spelling).map_err(|e| Error::Other(e.to_string()))
    }
}

fn spelled(got: mimir_runtime::Result<lora::Lesson>) -> mimir_teach::Result<lora::Lesson> {
    got.map_err(|e| mimir_teach::Error::Other(e.to_string()))
}

impl lora::Words for Spelling {
    fn context(&self) -> usize {
        self.0.context()
    }

    fn chat(&self, messages: &[Message]) -> mimir_teach::Result<lora::Lesson> {
        let messages: Vec<mimir_runtime::Message> = messages
            .iter()
            .map(|m| mimir_runtime::Message::new(&m.role, &m.content))
            .collect();
        spelled(self.0.chat_tokens(&messages))
    }

    fn completion(&self, prompt: &str, completion: &str) -> mimir_teach::Result<lora::Lesson> {
        spelled(self.0.completion_tokens(prompt, completion))
    }
}

/// Teaches a language model by fine-tuning it on written examples, or from
/// nothing without one to start from.
pub(crate) fn written(t: &Task<'_>, follow: &dyn Follow) -> Result<Outcome> {
    let writing = writing::parse(&t.source.file)?;
    let made = match t.base.filter(|b| !b.weights.is_empty()) {
        Some(base) => fine_tune(t, base, &writing, follow)?,
        None => {
            follow.progress(0, 0, 1, &[]);
            let (epochs, hold_out) = (t.settings.epochs, t.settings.hold_out);
            let watch = Within::new(t, follow, t.source.file.len());
            let made = language::teach(&writing, epochs, hold_out, &watch)?;
            follow.progress(1, 0, 1, &epochs_of(&made.history));
            made
        }
    };
    let r = made.report;
    Ok(Outcome {
        weights: made.file,
        history: epochs_of(&made.history),
        report: Some(Report {
            kind: "text".into(),
            examples: r.examples,
            on_training: r.on_training,
            log_loss: r.log_loss,
            tokens: r.tokens,
            accuracy: r.accuracy,
            before_loss: r.before_loss,
            before_accuracy: r.before_accuracy,
            size_bytes: r.size_bytes,
            ..Report::default()
        }),
        ..Outcome::default()
    })
}

fn fine_tune(
    t: &Task<'_>,
    base: &Base,
    writing: &Writing,
    follow: &dyn Follow,
) -> Result<mimir_teach::Written> {
    let before: Vec<mimir_teach::Epoch> = t.history.iter().map(epoch_to).collect();
    let from = lora::Base {
        model: &base.weights,
        adapter: Some(base.adapter.as_slice()).filter(|a| !a.is_empty()),
        history: &before,
        checkpoints: t.checkpoints,
    };
    let settings = lora::Settings {
        epochs: t.settings.epochs,
        batch: t.settings.batch_size,
        learning_rate: t.settings.learning_rate,
        hold_out: t.settings.hold_out,
    };
    let watch = Within::new(t, follow, t.source.file.len());
    // It is told after every step: the end of an epoch always goes on, the
    // steps between about once a second.
    let mut told = |epoch, step, steps, history: &[mimir_teach::Epoch]| {
        if step == 0 || watch.ticks.due() {
            follow.progress(epoch, step, steps, &epochs_of(history));
        }
    };
    let words = Spelling::of(base)?;
    let made = lora::fine_tune(&from, &words, writing, &settings, &mut told, &watch)?;
    Ok(made)
}

fn epochs_of(history: &[mimir_teach::Epoch]) -> Vec<Epoch> {
    history
        .iter()
        .map(|e| Epoch {
            epoch: e.epoch,
            loss: e.loss,
            accuracy: e.accuracy,
            val_loss: e.val_loss,
            millis: e.millis,
            ..Epoch::default()
        })
        .collect()
}

fn epoch_to(e: &Epoch) -> mimir_teach::Epoch {
    mimir_teach::Epoch {
        epoch: e.epoch,
        loss: e.loss,
        accuracy: e.accuracy,
        val_loss: e.val_loss,
        millis: e.millis,
    }
}

/// Makes a search model or a reranker from a table of passages.
pub(crate) fn file(t: &Task<'_>, follow: &dyn Follow) -> Result<Outcome> {
    if t.source.kind != DatasetKind::Table {
        return Err(Error::Table(format!(
            "{} learns from a table; upload a CSV",
            t.arch.title
        )));
    }
    let cells = read_cells(t.source)?;
    whole(&Within::new(t, follow, cells_bytes(&cells)), |watch| {
        search::teach(&cells, t.arch.name == RERANKER, watch).map_err(|e| match e {
            // The person who uploaded the table is told what went wrong,
            // whatever it was.
            mimir_teach::Error::Table(m) | mimir_teach::Error::Other(m) => Error::Table(m),
            e => e.into(),
        })
    })
}

/// Makes a model from a ZIP of folders of photos or sounds.
pub(crate) fn folders(t: &Task<'_>, follow: &dyn Follow) -> Result<Outcome> {
    let zip = Archive::open(&t.source.file)?;
    let name = t.arch.name.as_str();
    whole(&Within::new(t, follow, 0), |watch| {
        match (name, t.source.kind) {
            (PHOTO_SEARCH, DatasetKind::Photos) => {
                let (folders, _) = zip.folders();
                photo_labels(&folders)?;
                Ok(media::photo_search(&zip, &folders, SEED, watch)?)
            }
            (SPEECH_TO_TEXT, DatasetKind::Sounds) => {
                let (folders, _) = zip.folders_of(is_sound_name);
                sound_labels(&folders)?;
                Ok(media::speech(&zip, &folders, SEED, watch)?)
            }
            _ => {
                let what = match name {
                    SPEECH_TO_TEXT => "WAV recordings",
                    _ => "photos",
                };
                Err(Error::Table(format!(
                    "{} learns from a ZIP of {what} in folders",
                    t.arch.title
                )))
            }
        }
    })
}

/// Has a model made in one go, as the run's one epoch.
fn whole(
    watch: &Within<'_>,
    teach: impl FnOnce(&Within<'_>) -> Result<mimir_teach::Taught>,
) -> Result<Outcome> {
    let start = Instant::now();
    watch.follow.progress(0, 0, 1, &[]);
    let made = teach(watch)?;
    let history = one_epoch(start, made.accuracy);
    watch.follow.progress(1, 0, 1, &history);
    Ok(Outcome {
        weights: made.file,
        history,
        ..Outcome::default()
    })
}

/// How a run that teaches here is followed, with the memory it may use.
struct Within<'a> {
    follow: &'a dyn Follow,
    ticks: Ticks<'a>,
    budget: Option<usize>,
}

impl<'a> Within<'a> {
    /// For a run of t that holds read bytes of what it made of the upload
    /// beside it. What the run may use for what it learns from and for its
    /// steps is its budget less what the server takes for any run, half of
    /// the budget at most, and the upload itself.
    fn new(t: &Task<'_>, follow: &'a dyn Follow, read: usize) -> Within<'a> {
        let budget = usize::try_from(t.settings.budget).ok().filter(|&b| b > 0);
        let base = usize::try_from(need_memory(t.arch, 0, 0)).unwrap_or(usize::MAX);
        let held = t.source.file.len().saturating_add(read);
        Within {
            follow,
            ticks: Ticks::new(follow),
            budget: budget.map(|b| (b - base.min(b / 2)).saturating_sub(held)),
        }
    }
}

impl Watch for Within<'_> {
    fn progress(&self, done: usize, total: usize) {
        self.ticks.progress(done, total);
    }

    fn stopped(&self) -> bool {
        self.ticks.stopped()
    }

    fn budget(&self) -> Option<usize> {
        self.budget
    }

    fn room(&self) -> Option<usize> {
        self.follow.room()
    }
}

/// About the bytes the cells of a table hold.
fn cells_bytes(cells: &Cells) -> usize {
    let cell = |c: &String| c.capacity() + std::mem::size_of::<String>();
    let row =
        |r: &Vec<String>| r.iter().map(cell).sum::<usize>() + std::mem::size_of::<Vec<String>>();
    cells.rows.iter().map(row).sum()
}

fn one_epoch(start: Instant, accuracy: f64) -> Vec<Epoch> {
    vec![Epoch {
        epoch: 1,
        millis: millis(start),
        accuracy,
        ..Epoch::default()
    }]
}

/// Teaches a kind that finds or outlines things in photos.
pub(crate) fn boxes(t: &Task<'_>, follow: &dyn Follow) -> Result<Outcome> {
    if t.source.kind != DatasetKind::Boxes {
        return Err(Error::Table(format!(
            "{} learns from photos and their boxes; upload a ZIP of the photos and a boxes.csv",
            t.arch.title
        )));
    }
    let zip = Archive::open(&t.source.file)?;
    let outline = t.arch.answers == output::OUTLINE;
    if outline && !masks::has_masks(&zip) {
        return Err(Error::Table(format!(
            "{} learns from photos and a mask for each; add a masks folder and a labels.csv to the ZIP",
            t.arch.title
        )));
    }
    let start = Instant::now();
    follow.progress(0, 0, 1, &[]);
    let watch = Within::new(t, follow, 0);
    let made = match outline {
        true => masks::outline(&zip, t.settings.hold_out, &watch)?,
        false => boxes::find(&zip, t.settings.hold_out, &watch)?,
    };
    let history = one_epoch(start, made.accuracy);
    follow.progress(1, 0, 1, &history);
    Ok(Outcome {
        weights: made.file,
        history,
        spec: Spec {
            input_shape: vec![3, SCENE_SIZE, SCENE_SIZE],
            labels: made.labels,
            ..Spec::default()
        },
        report: made.report.map(found_report),
        ..Outcome::default()
    })
}

fn found_report(r: BoxReport) -> Report {
    let classes = r.classes.into_iter().map(|c| ClassScore {
        label: c.label,
        precision: c.precision,
        recall: c.recall,
        f1: c.f1,
        ap: c.ap,
        support: c.support,
        ..ClassScore::default()
    });
    Report {
        kind: "boxes".into(),
        examples: r.examples,
        ap50: r.ap50,
        ap75: r.ap75,
        size_bytes: r.size_bytes,
        classes: classes.collect(),
        ..Report::default()
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;
    use crate::load::Source;
    use crate::settings::Settings;

    struct Quiet;

    impl Follow for Quiet {
        fn room(&self) -> Option<usize> {
            Some(42)
        }
    }

    #[test]
    fn a_run_here_may_use_its_budget_less_the_server_and_the_upload() {
        let source = Source {
            kind: DatasetKind::Table,
            file: vec![b'x'; 1000],
            ..Source::default()
        };
        let task = |budget: i64| Task {
            arch: mimir_arch::lookup(RERANKER).unwrap(),
            source: &source,
            settings: Settings {
                budget,
                ..Settings::default()
            },
            history: Vec::new(),
            checkpoints: None,
            base: None,
            ready: None,
            group: None,
        };
        let base = need_memory(mimir_arch::lookup(RERANKER).unwrap(), 0, 0) as usize;
        let roomy = task(1 << 30);
        let watch = Within::new(&roomy, &Quiet, 500);
        assert_eq!(watch.budget(), Some((1 << 30) - base - 1000 - 500));
        assert_eq!(watch.room(), Some(42));
        assert_eq!(Within::new(&task(0), &Quiet, 500).budget(), None);
        assert_eq!(Within::new(&task(1000), &Quiet, 0).budget(), Some(0));
        // A small server has room for small runs.
        let small = task(base as i64 + 1000);
        let left = Within::new(&small, &Quiet, 500).budget();
        assert_eq!(left, Some((base + 1000) / 2 - 1000 - 500));

        let cells = Cells {
            rows: vec![vec!["ab".into(), String::new()]],
            ..Cells::default()
        };
        let one = std::mem::size_of::<String>();
        assert!(cells_bytes(&cells) >= 2 + 2 * one);
    }
}
