// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! The model types, as the model and training calls read them: Go's
//! `arch.Architecture` and what internal/api and internal/training ask of
//! one.
//!
//! The built-in types are the Go code's (`internal/arch`); what the calls
//! here need of each is in architectures.json beside this file, which the
//! Go code wrote from `arch.All()` (with `Trainable`, `Answers`,
//! `Splittable`, `SplitFrom`, `Shares`, `OnConsole`, `StudyFits` and the
//! dataset kinds `Studyable` takes). Write it again when a built-in type is
//! added or changed. The types people describe come from the
//! `architectures` table.

use std::sync::LazyLock;

use mimir_store as tables;
use serde_json::Value;

use mimir_api::mimir::v1 as pb;

// Go's `arch.Output` values these calls look at.
pub const CLASS: &str = "class";
pub const NUMBER: &str = "number";
pub const RANKED: &str = "ranked";
pub const WRITTEN: &str = "text";
pub const OUTLINE: &str = "outline";
pub const DETAILS: &str = "details";
pub const BOXES: &str = "boxes";

/// One model type.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Arch {
    pub name: String,
    pub title: String,
    pub description: String,
    /// Go's `Spec.InputShape`: set when the shape is built in (`Fixed`).
    pub input_shape: Vec<i64>,
    pub labels: Vec<String>,
    pub trainable: bool,
    pub input: String,
    /// Go's `Answers()`: the output, "class" when unset.
    pub answers: String,
    pub custom: bool,
    pub items: i32,
    pub designable: bool,
    pub learned: bool,
    pub target: String,
    pub algorithm: String,
    pub rules: bool,
    pub also: bool,
    pub groups: bool,
    pub days_off: bool,
    pub splits: bool,
    pub split_rows: i32,
    pub shares: bool,
    pub on_console: bool,
    /// Go's `training.StudyFits`.
    pub study_fits: i32,
    /// The dataset kinds Go's `training.Studyable` takes.
    pub studyable: Vec<i32>,
}

impl Arch {
    /// Go's `Fixed`: the shape and labels are built in.
    pub fn fixed(&self) -> bool {
        !self.input_shape.is_empty()
    }

    /// Go's `training.Studyable`.
    pub fn studyable(&self, kind: i32) -> bool {
        self.studyable.contains(&kind)
    }

    /// Go's `archProto`.
    pub fn proto(&self) -> pb::Architecture {
        pb::Architecture {
            name: self.name.clone(),
            title: self.title.clone(),
            description: self.description.clone(),
            input_shape: self.input_shape.clone(),
            labels: self.labels.clone(),
            trainable: self.trainable,
            input: self.input.clone(),
            output: self.answers.clone(),
            custom: self.custom,
            items: self.items,
            designable: self.designable,
            learned: self.learned,
            target: self.target.clone(),
            algorithm: self.algorithm.clone(),
            rules: self.rules,
            groups: self.groups,
            also: self.also,
            days_off: self.days_off,
            splits: self.splits,
            split_rows: self.split_rows,
            shares: self.shares,
        }
    }
}

fn int(v: &Value) -> i32 {
    v.as_i64()
        .and_then(|n| i32::try_from(n).ok())
        .unwrap_or_default()
}

/// The built-in model types, sorted by name, as Go's `arch.All` lists them.
pub static BUILT_IN: LazyLock<Vec<Arch>> = LazyLock::new(|| {
    let v: Value = serde_json::from_str(include_str!("architectures.json")).unwrap_or_default();
    let b = |t: &Value, k: &str| t[k].as_bool().unwrap_or(false);
    let s = |t: &Value, k: &str| t[k].as_str().unwrap_or("").to_owned();
    v.as_array()
        .map(|a| {
            a.iter()
                .map(|t| Arch {
                    name: s(t, "Name"),
                    title: s(t, "Title"),
                    description: s(t, "Description"),
                    input_shape: t["InputShape"]
                        .as_array()
                        .map(|a| a.iter().filter_map(Value::as_i64).collect())
                        .unwrap_or_default(),
                    labels: t["Labels"]
                        .as_array()
                        .map(|a| {
                            a.iter()
                                .filter_map(|x| x.as_str().map(str::to_owned))
                                .collect()
                        })
                        .unwrap_or_default(),
                    trainable: b(t, "Trainable"),
                    input: s(t, "Input"),
                    answers: s(t, "Output"),
                    custom: false,
                    items: int(&t["Items"]),
                    designable: b(t, "Designable"),
                    learned: b(t, "Learned"),
                    target: s(t, "Target"),
                    algorithm: s(t, "Algorithm"),
                    rules: b(t, "Rules"),
                    also: b(t, "Also"),
                    groups: b(t, "Groups"),
                    days_off: b(t, "DaysOff"),
                    splits: b(t, "Splits"),
                    split_rows: int(&t["SplitRows"]),
                    shares: b(t, "Shares"),
                    on_console: b(t, "OnConsole"),
                    study_fits: int(&t["StudyFits"]),
                    studyable: t["Studyable"]
                        .as_array()
                        .map(|a| a.iter().map(int).collect())
                        .unwrap_or_default(),
                })
                .collect()
        })
        .unwrap_or_default()
});

/// How many times a study teaches a model of a type without a learner of
/// its own, as every described type is: Go's `StudyFits`.
const NETWORK_STUDY_FITS: i32 = 11;

/// A model type someone described: Go's `customArch`, with what Go's
/// helpers say of a type that is no file and has no learner.
pub fn custom(a: &tables::Architecture) -> Arch {
    Arch {
        name: a.name.clone(),
        title: a.title.clone(),
        description: a.description.clone(),
        trainable: true,
        input: a.input.clone(),
        answers: if a.output.is_empty() {
            CLASS.to_owned()
        } else {
            a.output.clone()
        },
        custom: true,
        items: a.items,
        splits: true,
        study_fits: NETWORK_STUDY_FITS,
        ..Arch::default()
    }
}

/// The model types the server knows: the built-in ones and those people
/// described, as Go's `arch.Lookup` and `arch.Every` see them.
#[derive(Clone, Debug, Default)]
pub struct Registry {
    /// Sorted by name, without names a built-in type has.
    pub customs: Vec<Arch>,
}

impl Registry {
    /// The registry with `rows`, the `architectures` table: Go's
    /// `LoadArchitectures` and `SetCustom`.
    pub fn new(rows: &[tables::Architecture]) -> Registry {
        let mut customs: Vec<Arch> = rows
            .iter()
            .filter(|a| !BUILT_IN.iter().any(|b| b.name == a.name))
            .map(custom)
            .collect();
        customs.sort_by(|a, b| a.name.cmp(&b.name));
        Registry { customs }
    }

    /// Go's `arch.Lookup`.
    pub fn lookup(&self, name: &str) -> Option<&Arch> {
        BUILT_IN
            .iter()
            .find(|a| a.name == name)
            .or_else(|| self.customs.iter().find(|a| a.name == name))
    }

    /// Go's `arch.Every`: the built-in types, then the described ones.
    pub fn every(&self) -> impl Iterator<Item = &Arch> {
        BUILT_IN.iter().chain(self.customs.iter())
    }
}

/// Go's `arch.Resolve`: the built-in shape and labels of a fixed type, else
/// the stored ones.
pub fn resolve<'a>(
    a: Option<&'a Arch>,
    shape: &'a [i64],
    labels: &'a [String],
) -> (&'a [i64], &'a [String]) {
    match a {
        Some(a) if a.fixed() => (&a.input_shape, &a.labels),
        _ => (shape, labels),
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::panic)]
mod tests {
    use super::*;

    #[test]
    fn built_in_types_load() {
        assert!(BUILT_IN.len() >= 50);
        let names: Vec<&str> = BUILT_IN.iter().map(|a| a.name.as_str()).collect();
        let mut sorted = names.clone();
        sorted.sort_unstable();
        assert_eq!(names, sorted);
        let cnn = BUILT_IN.iter().find(|a| a.name == "mnist-cnn").unwrap();
        assert!(cnn.fixed());
        assert_eq!(cnn.input_shape, vec![1, 28, 28]);
        assert_eq!(cnn.labels.len(), 10);
        assert!(cnn.studyable(1) && !cnn.studyable(2));
        let lm = BUILT_IN
            .iter()
            .find(|a| a.name == "language-model")
            .unwrap();
        assert_eq!(lm.answers, WRITTEN);
        assert!(lm.on_console);
    }

    #[test]
    fn described_types_follow_the_built_in_ones() {
        let row = |name: &str, output: &str| tables::Architecture {
            id: name.into(),
            create_time: chrono::Utc::now(),
            name: name.into(),
            title: "T".into(),
            description: String::new(),
            input: "table".into(),
            output: output.into(),
            items: 0,
            created_by: String::new(),
        };
        let r = Registry::new(&[
            row("zeta", ""),
            row("table-forest", "number"),
            row("alpha", "number"),
        ]);
        let names: Vec<&str> = r.customs.iter().map(|a| a.name.as_str()).collect();
        assert_eq!(names, ["alpha", "zeta"]);
        assert_eq!(r.lookup("zeta").unwrap().answers, CLASS);
        assert!(!r.lookup("table-forest").unwrap().custom);
        assert!(r.lookup("nope").is_none());
        assert_eq!(r.every().last().unwrap().name, "zeta");
        let cnn = r.lookup("mnist-cnn");
        let labels = vec!["a".to_owned()];
        assert_eq!(resolve(cnn, &[3], &labels).0, &[1, 28, 28]);
        assert_eq!(resolve(r.lookup("alpha"), &[3], &labels).0, &[3]);
    }
}
