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

use mimir_arch::registry::output;
use mimir_arch::{Spec, Watch};
use mimir_data::schema::is_sound_name;
use mimir_runtime::LanguageModel;
use mimir_teach::boxes::Sees;
use mimir_teach::writing::{Message, Writing};
use mimir_teach::{boxes, language, lora, masks, media, search, writing, BoxReport, Files};

use crate::archive::{photo_labels, sound_labels, Archive};
use crate::cells::read_cells;
use crate::error::{Error, Result};
use crate::report::{ClassScore, Report};
use crate::room::beside;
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
    whole(&Within::new(t, follow, cells.rows.bytes()), |watch| {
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
    /// beside it.
    fn new(t: &Task<'_>, follow: &'a dyn Follow, read: usize) -> Within<'a> {
        let held = t.source.file.memory().saturating_add(read);
        Within {
            follow,
            ticks: Ticks::new(follow),
            budget: beside(&t.settings, held),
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
    let side = t.arch.photo_size();
    let sees = Sees {
        side,
        start: t.knows()?,
    };
    let made = match outline {
        true => masks::outline(&zip, t.settings.hold_out, sees, &watch)?,
        false => boxes::find(&zip, t.settings.hold_out, sees, &watch)?,
    };
    let history = one_epoch(start, made.accuracy);
    follow.progress(1, 0, 1, &history);
    // Outlines aren't scored one by one, but what was left out is always said.
    let scored = made.report.map(found_report);
    let report = scored.or_else(|| (made.left > 0).then(Report::default));
    Ok(Outcome {
        weights: made.file,
        history,
        spec: Spec {
            input_shape: vec![3, side, side],
            labels: made.labels,
            ..Spec::default()
        },
        report: report.map(|r| Report {
            left: made.left,
            ..r
        }),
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
    use std::sync::atomic::{AtomicUsize, Ordering};

    use image::codecs::png::PngEncoder;
    use image::{ExtendedColorType, ImageEncoder, Rgb, RgbImage};

    use super::*;
    use crate::closely::tests::with_boxes;
    use crate::load::Source;
    use crate::network::resnet;
    use crate::settings::Settings;
    use crate::task::Nobody;
    use crate::{fit, Error};

    /// Stops a run once it has taken a step, of so many in all.
    struct Stops(AtomicUsize);

    impl Follow for Stops {
        fn progress(&self, _: usize, step: usize, steps: usize, _: &[Epoch]) {
            if step > 0 {
                self.0.store(steps, Ordering::SeqCst);
            }
        }

        fn stopped(&self) -> bool {
            self.0.load(Ordering::SeqCst) > 0
        }
    }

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
            file: vec![b'x'; 1000].into(),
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
        let roomy = task(1 << 30);
        let watch = Within::new(&roomy, &Quiet, 500);
        let all = beside(&roomy.settings, 0).unwrap();
        assert_eq!(watch.budget(), Some(all - 1000 - 500));
        assert_eq!(watch.room(), Some(42));
        assert_eq!(Within::new(&task(0), &Quiet, 500).budget(), None);
        assert_eq!(Within::new(&task(1000), &Quiet, 0).budget(), Some(0));
    }

    /// Photos that are half one colour, and the masks that say so.
    fn with_masks() -> Source {
        let png = |left: [u8; 3], right: [u8; 3]| {
            let of = |x, _| Rgb(if x < 32 { left } else { right });
            let mut b = Vec::new();
            PngEncoder::new(&mut b)
                .write_image(
                    &RgbImage::from_fn(64, 48, of),
                    64,
                    48,
                    ExtendedColorType::Rgb8,
                )
                .unwrap();
            b
        };
        let mut files = vec![(
            "labels.csv".to_owned(),
            b"colour,what\n#ff0000,damp\n".to_vec(),
        )];
        for i in 0..12 {
            files.push((format!("w{i}.png"), png([90, 60, 9 * i], [200; 3])));
            files.push((format!("masks/w{i}.png"), png([255, 0, 0], [0; 3])));
        }
        let named: Vec<(&str, &[u8])> = files.iter().map(|(n, b)| (&**n, &**b)).collect();
        Source {
            kind: DatasetKind::Boxes,
            file: crate::zip::tests::zip(&named).into(),
            ..Source::default()
        }
    }

    #[test]
    fn things_are_looked_for_from_the_ready_made_network() {
        let folder = std::env::temp_dir().join(format!("mimir-eyes-{}", std::process::id()));
        std::fs::create_dir_all(&folder).unwrap();
        let file = folder.join("net.safetensors");
        std::fs::write(&file, resnet::resnet18()).unwrap();
        let (boxes, masks) = (with_boxes(), with_masks());
        for (kind, source) in [("find-pretrained", &boxes), ("outline-pretrained", &masks)] {
            let task = |ready| Task {
                arch: mimir_arch::lookup(kind).unwrap(),
                source,
                settings: Settings {
                    hold_out: 0.2,
                    ..Settings::default()
                },
                history: Vec::new(),
                checkpoints: None,
                base: None,
                ready,
                group: None,
            };
            // It is stopped once it learns, which would take minutes here.
            let learns = Stops(AtomicUsize::new(0));
            let stopped = fit(&task(Some(&file)), &learns).unwrap_err();
            assert!(matches!(stopped, Error::Stopped), "{kind}: {stopped}");
            // Ten photos, gone over as often as so few are.
            assert_eq!(learns.0.load(Ordering::SeqCst), 180, "{kind}");
            let why = fit(&task(None), &Nobody).unwrap_err().to_string();
            assert!(why.contains("couldn't start from ResNet-18"), "{why}");
        }
        std::fs::remove_dir_all(folder).unwrap();
    }
}
