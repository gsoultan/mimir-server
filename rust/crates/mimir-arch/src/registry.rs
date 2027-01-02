// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! Every kind of model, by name.
//!
//! What people read of each, and what the server asks of it, is in
//! architectures.json beside this file. How each is opened and taught is
//! in [`crate::kinds`].

use std::sync::LazyLock;

use serde_json::Value;

use crate::media::{PHOTO_SIZE, PICTURE_SIZE, WIDE_SCENE_SIZE};
use crate::starting;

/// What a kind reads.
pub mod input {
    /// A picture, 48 by 48 dots of three colours unless its shape is built
    /// in.
    pub const IMAGE: &str = "image";
    /// One row of numbers.
    pub const TABLE: &str = "table";
    /// A photo and a row of numbers, end to end.
    pub const PHOTO_TABLE: &str = "photo_table";
    /// A whole photo to find things in, stretched to a square.
    pub const SCENE: &str = "scene";
    /// A second of sound: 16,000 samples from -1 to 1.
    pub const SOUND: &str = "sound";
    /// Raw numbers in the shape a file declares.
    pub const TENSOR: &str = "tensor";
    /// Text to carry on writing.
    pub const PROMPT: &str = "text";
}

/// What a kind answers.
pub mod output {
    /// Which label fits, with a chance for each.
    pub const CLASS: &str = "class";
    /// One number.
    pub const NUMBER: &str = "number";
    /// Text, one token at a time.
    pub const WRITTEN: &str = "text";
    /// The labels that fit best, most likely first.
    pub const RANKED: &str = "ranked";
    /// Several named numbers, one per label; the first is the main one.
    pub const SEVERAL: &str = "numbers";
    /// The things found in a photo, and where.
    pub const BOXES: &str = "boxes";
    /// Outlines around the things in a photo.
    pub const OUTLINE: &str = "outline";
    /// Details pulled out of a text.
    pub const DETAILS: &str = "details";
}

/// What the answer column is to a kind.
pub mod target {
    /// The answer to learn to give.
    pub const ANSWER: &str = "";
    /// Nothing: it learns from every column, without answers.
    pub const NONE: &str = "none";
    /// The item someone picked.
    pub const ITEM: &str = "item";
    /// What was done, one of the labels.
    pub const ACTION: &str = "action";
    /// A value measured over time.
    pub const VALUE: &str = "value";
}

/// One kind of model.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Architecture {
    pub name: String,
    pub title: String,
    pub description: String,
    /// One of [`input`].
    pub input: String,
    /// One of [`output`].
    pub answers: String,
    /// One of [`target`].
    pub target: String,
    /// The shape of a question and the labels, when they are built in.
    pub input_shape: Vec<usize>,
    pub labels: Vec<String>,
    /// How its algorithm is called.
    pub algorithm: String,
    /// It is made for rows with free text.
    pub text: bool,
    /// It is made for rows with or without free text.
    pub any_text: bool,
    /// Its hidden layers can be designed.
    pub designable: bool,
    /// It is fitted to the whole table at once, not trained step by step.
    pub learned: bool,
    /// A network is taught on the same rows, and the better one kept.
    pub rival: bool,
    /// Its answer can be kept going one way as a column rises.
    pub rules: bool,
    /// It can learn more number columns beside the answer.
    pub also: bool,
    /// It sorts rows into groups, and can be told how many.
    pub groups: bool,
    /// It forecasts, and can learn around days nobody works.
    pub days_off: bool,
    /// The server can teach it.
    pub trainable: bool,
    /// It is built from a table's own text, as a whole file.
    pub teach: bool,
    /// It is built from a ZIP of folders of photos or sounds.
    pub from_folders: bool,
    /// Its model is a whole file, graph and all.
    pub file: bool,
    /// Someone described it to the server.
    pub custom: bool,
    /// How many a ranked answer lists.
    pub items: i32,
    /// The answer column holds numbers though the answer isn't one.
    pub number_target: bool,
    /// It learns from rows without an answer too.
    pub unanswered: bool,
    /// The answer column is how each row turned out.
    pub outcome: bool,
    /// Its answers come in an order, like 1 to 5 stars.
    pub scale: bool,
    /// It puts the rows of a list in order.
    pub order: bool,
    /// Several workers can teach it, each on a share of the rows.
    pub splits: bool,
    /// The fewest rows that is worth it for; 0 for the usual.
    pub split_rows: i32,
    /// Those workers grow one model together.
    pub shares: bool,
    /// It is taught on the console, not by workers.
    pub on_console: bool,
    /// How many fits a study of it takes.
    pub study_fits: i32,
    /// The dataset kinds it can be studied on.
    pub studyable: Vec<i32>,
}

impl Architecture {
    /// Whether the shape and labels are built in.
    pub fn fixed(&self) -> bool {
        !self.input_shape.is_empty()
    }

    /// Whether its questions are a photo, or have one beside a row.
    pub fn reads_photos(&self) -> bool {
        let photos = [input::IMAGE, input::PHOTO_TABLE, input::SCENE];
        !self.fixed() && photos.contains(&self.input.as_str())
    }

    /// Whether it can look at a photo closely, piece by piece: a picture
    /// classifier that reads photos as small as the pieces are.
    pub fn looks_closely(&self) -> bool {
        self.input == input::IMAGE && self.photo_size() == PHOTO_SIZE
    }

    /// How many dots wide and high the photos are that it learns from. A model
    /// notes its own, which may be fewer for one from before.
    pub fn photo_size(&self) -> usize {
        if self.input == input::SCENE {
            return WIDE_SCENE_SIZE;
        }
        match starting::of(&self.name) {
            Some(_) => PICTURE_SIZE,
            None => PHOTO_SIZE,
        }
    }
}

/// The kinds a table can teach a rival network for.
const RIVALS: [&str; 2] = ["table-either", "number-either"];

/// The kinds whose models are whole Mimir Model files.
const FILES: [&str; 6] = [
    "language-model",
    "mim",
    "photo-search",
    "reranker",
    "speech-to-text",
    "text-embedding",
];

fn read(t: &Value) -> Architecture {
    let b = |k: &str| t[k].as_bool().unwrap_or(false);
    let s = |k: &str| t[k].as_str().unwrap_or("").to_owned();
    let n = |k: &str| {
        t[k].as_i64()
            .and_then(|n| i32::try_from(n).ok())
            .unwrap_or_default()
    };
    let list = |k: &str| t[k].as_array().into_iter().flatten();
    let name = s("Name");
    Architecture {
        title: s("Title"),
        description: s("Description"),
        input: s("Input"),
        answers: s("Answers"),
        target: s("Target"),
        input_shape: list("InputShape")
            .filter_map(|d| usize::try_from(d.as_u64()?).ok())
            .collect(),
        labels: list("Labels")
            .filter_map(|l| l.as_str().map(str::to_owned))
            .collect(),
        algorithm: s("Algorithm"),
        text: b("Text"),
        any_text: b("AnyText"),
        designable: b("Designable"),
        learned: b("Learned"),
        rival: RIVALS.contains(&name.as_str()),
        rules: b("Rules"),
        also: b("Also"),
        groups: b("Groups"),
        days_off: b("DaysOff"),
        trainable: b("Trainable"),
        teach: b("Teach"),
        from_folders: b("FromFolders"),
        file: FILES.contains(&name.as_str()),
        custom: false,
        items: n("Items"),
        number_target: b("NumberTarget"),
        unanswered: b("Unanswered"),
        outcome: b("Outcome"),
        scale: b("Scale"),
        order: b("Order"),
        splits: b("Splits"),
        split_rows: n("SplitRows"),
        shares: b("Shares"),
        on_console: b("OnConsole"),
        study_fits: n("StudyFits"),
        studyable: list("Studyable")
            .filter_map(|k| i32::try_from(k.as_i64()?).ok())
            .collect(),
        name,
    }
}

static ALL: LazyLock<Vec<Architecture>> = LazyLock::new(|| {
    let v: Value = serde_json::from_str(include_str!("architectures.json")).unwrap_or_default();
    v.as_array()
        .map(|a| a.iter().map(read).collect())
        .unwrap_or_default()
});

/// Every built-in kind, sorted by name.
pub fn all() -> &'static [Architecture] {
    &ALL
}

/// The built-in kind called name.
pub fn lookup(name: &str) -> Option<&'static Architecture> {
    ALL.iter().find(|a| a.name == name)
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
mod tests {
    use super::*;

    #[test]
    fn every_kind_is_read() {
        assert_eq!(all().len(), 64);
        assert!(all().is_sorted_by(|a, b| a.name < b.name));
        for a in all() {
            assert!(
                !a.title.is_empty() && !a.input.is_empty() && !a.answers.is_empty(),
                "{a:?}"
            );
        }
        let a = lookup("mnist-cnn").unwrap();
        assert!(a.fixed() && a.labels.len() == 10);
        assert!(lookup("table-either").unwrap().rival);
        assert_eq!(all().iter().filter(|a| a.file).count(), FILES.len());
        assert!(lookup("nothing").is_none());
    }
}
