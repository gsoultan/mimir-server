// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! A run's settings and what its passes gave with a job.

use mimir_arch::{starting, Architecture};
use serde::{Deserialize, Serialize};

use crate::json::{empty, or_empty};

/// Where a dataset's examples come from.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
#[repr(i32)]
pub enum DatasetKind {
    /// A CSV someone uploaded.
    #[default]
    Table = 1,
    /// The built-in handwritten digits.
    Mnist = 2,
    /// A ZIP of photos, one folder per answer.
    Photos = 3,
    /// A ZIP of a data.csv and the photos it names.
    PhotoTable = 4,
    /// Writing a language model learns from.
    Text = 5,
    /// A ZIP of WAV sounds, one folder per answer.
    Sounds = 6,
    /// A ZIP of photos and the boxes around the things in them.
    Boxes = 7,
}

impl DatasetKind {
    /// The kind the database keeps as n.
    pub fn of(n: i32) -> Option<DatasetKind> {
        use DatasetKind::*;
        [Table, Mnist, Photos, PhotoTable, Text, Sounds, Boxes]
            .into_iter()
            .find(|k| *k as i32 == n)
    }

    /// Whether the file is a ZIP rather than text.
    pub fn archive(self) -> bool {
        use DatasetKind::*;
        matches!(self, Photos | PhotoTable | Sounds | Boxes)
    }
}

/// A day, or days in a row to `end`, nobody works, such as a holiday, that
/// a forecast over time learns around. Dates are YYYY-MM-DD; `end` is
/// empty for one day.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct DayOff {
    pub date: String,
    #[serde(rename = "end_date", skip_serializing_if = "String::is_empty")]
    pub end: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub name: String,
}

/// A job's training knobs.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "PascalCase")]
pub struct Settings {
    /// Above 0, the memory in bytes a run here may use: a table that needs
    /// more is narrowed to the rows that fit. It is set as the run starts
    /// here, and never kept.
    pub budget: i64,
    pub epochs: usize,
    pub batch_size: usize,
    pub learning_rate: f64,
    pub hold_out: f64,
    /// A designed table model's shape, as `mimir_arch::layers::format`
    /// writes it; empty is the usual shape.
    pub layers: String,
    /// Makes up extra rows of each rare answer of a table, between real
    /// rows with that answer (SMOTE), until each answer has as many rows
    /// to learn from as the most common one. The rows kept aside for
    /// scoring stay real. Of photos and sounds none are made up: the fewer an
    /// answer has, the more each of them counts.
    pub balance: bool,
    /// The column of a table whose rows with the same value, such as those of
    /// one customer, are all kept aside for scoring or all learned from. A
    /// model is then scored on customers it never saw. It goes before keeping
    /// the latest rows aside; empty parts each row by itself.
    pub keep_together: String,
    /// Teaches the model once more after it is scored, on every row, the
    /// ones kept aside for scoring too, so the model it makes learned from
    /// all of them. Its scores are still the ones from before.
    pub learn_all: bool,
    /// Keeps a boosted-tree model's answer going one way as a number
    /// column rises, as `mimir_arch::rules` writes them; empty is none.
    pub rules: String,
    /// More number columns a model learns to answer beside the dataset's
    /// answer column, one per line; empty is none.
    pub also: String,
    /// From 2 to 8, how many groups a grouping makes, in place of the
    /// number that fits best; 0 picks the best.
    pub groups: usize,
    /// From 1 to 16, how many workers the run is split between, in place
    /// of the server's setting; 0 follows the setting. 2 or more splits it
    /// even on a table smaller than splitting usually waits for.
    pub workers: usize,
    /// The days nobody works, past and coming, that a forecast over time
    /// learns around.
    #[serde(deserialize_with = "or_empty")]
    pub days_off: Vec<DayOff>,
    /// Teaches the run's model again on parts of its examples instead of
    /// making a model (see [`crate::study`]).
    pub study: bool,
    /// Above 0, a photo model looks at photos closely: each is cut into
    /// pieces this many of its own dots a side, overlapping by half, so a
    /// small thing in a big photo stays big enough to see. A photo's answer
    /// is then its pieces' answers together. 0 looks at each photo whole,
    /// except photos with boxes, which are always cut, into pieces that fit
    /// the boxes when this is 0.
    pub look_closely: usize,
    /// Lets how many examples there are say which are kept aside, as it did
    /// before they drew tickets for it (`tickets.rs`), to part them as a run
    /// from then did. It is never kept.
    #[serde(skip)]
    pub by_count: bool,
}

impl Settings {
    const fn usual(epochs: usize, batch_size: usize, learning_rate: f64, hold_out: f64) -> Self {
        Settings {
            budget: 0,
            epochs,
            batch_size,
            learning_rate,
            hold_out,
            layers: String::new(),
            balance: false,
            keep_together: String::new(),
            learn_all: false,
            rules: String::new(),
            also: String::new(),
            groups: 0,
            workers: 0,
            days_off: Vec::new(),
            study: false,
            look_closely: 0,
            by_count: false,
        }
    }

    /// The settings where a job leaves one at zero, for a dataset of kind k.
    pub fn defaults_for(k: DatasetKind) -> Settings {
        match k {
            DatasetKind::Table => TABLE_DEFAULTS,
            DatasetKind::Photos
            | DatasetKind::PhotoTable
            | DatasetKind::Sounds
            | DatasetKind::Boxes => PHOTO_DEFAULTS,
            DatasetKind::Text => TEXT_DEFAULTS,
            DatasetKind::Mnist => DEFAULTS,
        }
    }

    /// The defaults for a dataset of kind k with this many rows. A large table
    /// takes larger batches: a step costs nearly the same for 32 rows as for a
    /// few hundred. It still takes at least a thousand steps an epoch, enough
    /// to learn as well. A few photos or sounds are gone over more often, see
    /// [`times_over`].
    pub fn for_rows(k: DatasetKind, rows: i64) -> Settings {
        let mut s = Settings::defaults_for(k);
        match k {
            DatasetKind::Table => {
                while s.batch_size < MAX_TABLE_BATCH && (s.batch_size * 2 * 1000) as i64 <= rows {
                    s.batch_size *= 2;
                }
            }
            DatasetKind::Photos | DatasetKind::PhotoTable | DatasetKind::Sounds => {
                s.epochs = times_over(s.epochs, rows);
            }
            _ => {}
        }
        s
    }

    /// The defaults for a model of kind a on such a dataset.
    pub fn for_kind(a: &Architecture, k: DatasetKind, rows: i64) -> Settings {
        let usual = match a.name == starting::PHOTOS {
            true => READY_DEFAULTS,
            false => Settings::for_rows(k, rows),
        };
        Settings {
            learning_rate: Settings::own_rate(a).unwrap_or(usual.learning_rate),
            ..usual
        }
    }

    /// The learning rate of a kind that learns best with other steps than its
    /// data usually takes. The teach page shows it as the usual one.
    pub fn own_rate(a: &Architecture) -> Option<f64> {
        match a.name == starting::PHOTOS {
            true => Some(READY_DEFAULTS.learning_rate),
            false => (a.name == "photo-resnet").then_some(DEEP_RATE),
        }
    }

    /// The columns to learn beside the answer.
    pub(crate) fn also_columns(&self) -> Vec<String> {
        self.also
            .split('\n')
            .map(str::trim)
            .filter(|c| !c.is_empty())
            .map(str::to_owned)
            .collect()
    }
}

/// How many passes do for this many photos or sounds what `passes` do for
/// [`PLENTY`] of them: as many times more as there are fewer, up to
/// [`MOST_TIMES`]. What a network learns goes by its steps, and a small set has
/// few of those in a pass. Of photos of stripes nobody had shown it, one taught
/// with 100 told 41% in 10 passes and 86% in 40, and with 200 52% in 10 and 90%
/// in 30. The teach page works its choices out the same way (`timesOver`).
fn times_over(passes: usize, n: i64) -> usize {
    if n <= 0 {
        return passes;
    }
    let times = (PLENTY as f64 / n as f64).clamp(1.0, MOST_TIMES);
    (passes as f64 * times).round() as usize
}

/// So many photos or sounds make enough steps in the usual passes.
const PLENTY: i64 = 600;
const MOST_TIMES: f64 = 4.0;

/// Defaults for the built-in digits. Tables are usually small, so they
/// take smaller steps more often and learn a bit faster. A table network's
/// epochs is the most it trains: with rows kept aside it stops once they
/// go [`STOP_AFTER`](crate::STOP_AFTER) epochs without doing better, and keeps
/// the epoch that did best.
pub const DEFAULTS: Settings = Settings::usual(5, 64, 1e-3, 0.2);
pub const TABLE_DEFAULTS: Settings = Settings::usual(40, 32, 5e-3, 0.2);
/// These suit a few hundred photos per answer: smaller batches and a
/// larger step than the digits need, so it settles in a few passes.
pub const PHOTO_DEFAULTS: Settings = Settings::usual(10, 32, 3e-3, 0.2);
/// These suit a network that already knows how things look: with steps as
/// large as [`PHOTO_DEFAULTS`]' it forgets that again.
pub const READY_DEFAULTS: Settings = Settings::usual(8, 32, 3e-4, 0.2);
/// The steps an 18-layer network takes from nothing. With those of
/// [`PHOTO_DEFAULTS`] it knew 60% of 500 satellite photos it never saw and 52%
/// of 400 flowers, and with these 71% and 66%. Steps three times as large or as
/// small did worse or no better. The smaller photo networks don't gain by them.
const DEEP_RATE: f64 = 3e-4;
/// These suit fine-tuning a language model with LoRA: a few passes of
/// small batches at the usual rate.
pub const TEXT_DEFAULTS: Settings = Settings::usual(3, 4, 2e-4, 0.1);

/// The largest batch [`Settings::for_rows`] picks for a large table.
pub const MAX_TABLE_BATCH: usize = 512;

/// How one pass over the examples went.
#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Epoch {
    pub epoch: usize,
    pub loss: f64,
    pub accuracy: f64,
    pub val_loss: f64,
    pub millis: i64,
    /// How far a number model's answers are off on average.
    #[serde(skip_serializing_if = "empty")]
    pub mae: f64,
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    #[test]
    fn a_large_table_takes_larger_batches() {
        for (rows, want) in [
            (0, 32),
            (1000, 32),
            (63_999, 32),
            (64_000, 64),
            (200_000, 128),
            (500_000, 256),
            (1_000_000, 512),
            (50_000_000, 512),
        ] {
            let s = Settings::for_rows(DatasetKind::Table, rows);
            assert_eq!(s.batch_size, want, "{rows} rows");
            assert_eq!(s.epochs, 40);
        }
        assert_eq!(
            Settings::for_rows(DatasetKind::Photos, 1_000_000),
            PHOTO_DEFAULTS
        );
    }

    #[test]
    fn a_few_photos_are_gone_over_more_often() {
        for (photos, want) in [
            (0, 10),
            (20, 40),
            (150, 40),
            (200, 30),
            (300, 20),
            (400, 15),
            (600, 10),
            (30_000, 10),
        ] {
            for k in [DatasetKind::Photos, DatasetKind::Sounds] {
                let s = Settings::for_rows(k, photos);
                assert_eq!(s.epochs, want, "{photos} of {k:?}");
                assert_eq!(s.batch_size, 32);
            }
        }
        // One that already knows how things look needs no more.
        let a = mimir_arch::lookup("photo-pretrained").unwrap();
        let s = Settings::for_kind(a, DatasetKind::Photos, 100);
        assert_eq!(s, READY_DEFAULTS);
    }

    #[test]
    fn a_deep_network_takes_smaller_steps() {
        let of = |kind, k| Settings::for_kind(mimir_arch::lookup(kind).unwrap(), k, 1000);
        let deep = of("photo-resnet", DatasetKind::Photos);
        assert_eq!(deep.learning_rate, 3e-4);
        assert_eq!((deep.epochs, deep.batch_size), (10, 32));
        for (kind, k) in [
            ("photo-cnn", DatasetKind::Photos),
            ("photo-mobilenet", DatasetKind::Photos),
            ("sound", DatasetKind::Sounds),
            ("photo-table", DatasetKind::PhotoTable),
        ] {
            assert_eq!(of(kind, k), Settings::for_rows(k, 1000), "{kind}");
        }
    }

    #[test]
    fn settings_read_what_go_wrote() {
        let s: Settings = serde_json::from_str(
            r#"{"Budget":0,"Epochs":3,"BatchSize":32,"LearningRate":0.005,"HoldOut":0.2,"DaysOff":null,"LearnAll":true}"#,
        )
        .unwrap();
        assert_eq!((s.epochs, s.batch_size, s.learn_all), (3, 32, true));
        assert!(s.days_off.is_empty());
    }
}
