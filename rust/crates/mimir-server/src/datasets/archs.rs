// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! Which model types can learn from a dataset: Go's
//! `training.Architectures`.
//!
//! The built-in model types are the Go code's (`internal/arch`); what this
//! needs of each is in architectures.json beside this file, which the Go
//! code wrote from `arch.All()`. Write it again when a built-in type is
//! added or changed. Model types people describe come from the
//! `architectures` table. testdata/datasets.json holds the Go code's own
//! answers for 754 datasets, which a test checks.

use std::sync::LazyLock;

use regex::Regex;
use serde_json::Value;

use crate::plain::parse_number;

/// What `architectures` asks of one model type.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Trait {
    pub name: String,
    pub input: String,
    /// Go's `Answers()`: the output, "class" when unset.
    pub answers: String,
    pub target: String,
    pub teach: bool,
    pub unanswered: bool,
    pub scale: bool,
    pub order: bool,
    pub also: bool,
    pub outcome: bool,
    pub text: bool,
    pub number_target: bool,
    pub custom: bool,
    pub any_text: bool,
    pub from_folders: bool,
    /// Go's `Spec.InputShape`: set when the shape is built in (`Fixed`).
    pub shape: Vec<i64>,
}

/// The built-in model types, sorted by name, as Go's `arch.All` lists them.
pub static BUILT_IN: LazyLock<Vec<Trait>> = LazyLock::new(|| {
    let v: Value = serde_json::from_str(include_str!("architectures.json")).unwrap_or_default();
    let b = |t: &Value, k: &str| t[k].as_bool().unwrap_or(false);
    let s = |t: &Value, k: &str| t[k].as_str().unwrap_or("").to_owned();
    v.as_array()
        .map(|a| {
            a.iter()
                .map(|t| Trait {
                    name: s(t, "Name"),
                    input: s(t, "Input"),
                    answers: s(t, "Answers"),
                    target: s(t, "Target"),
                    teach: b(t, "Teach"),
                    unanswered: b(t, "Unanswered"),
                    scale: b(t, "Scale"),
                    order: b(t, "Order"),
                    also: b(t, "Also"),
                    outcome: b(t, "Outcome"),
                    text: b(t, "Text"),
                    number_target: b(t, "NumberTarget"),
                    custom: b(t, "Custom"),
                    any_text: b(t, "AnyText"),
                    from_folders: b(t, "FromFolders"),
                    shape: t["Shape"]
                        .as_array()
                        .map(|a| a.iter().filter_map(Value::as_i64).collect())
                        .unwrap_or_default(),
                })
                .collect()
        })
        .unwrap_or_default()
});

/// A model type someone described: Go's `customArch`.
pub fn custom(name: &str, input: &str, output: &str) -> Trait {
    Trait {
        name: name.to_owned(),
        input: input.to_owned(),
        answers: if output.is_empty() { "class" } else { output }.to_owned(),
        custom: true,
        ..Trait::default()
    }
}

/// What `architectures` asks of a dataset.
pub struct Shape<'a> {
    pub kind: i32,
    pub labels: &'a [String],
    /// Each column's name and kind.
    pub columns: &'a [(&'a str, &'a str)],
    pub number_target: bool,
    pub skipped: i64,
    pub target: &'a str,
    pub input_shape: &'a [i64],
}

// Go's `tables.DatasetKind`.
pub const TABLE: i32 = 1;
pub const MNIST: i32 = 2;
pub const PHOTOS: i32 = 3;
pub const PHOTO_TABLE: i32 = 4;
pub const TEXT: i32 = 5;
pub const SOUNDS: i32 = 6;
pub const BOXES: i32 = 7;

/// Whether a dataset of this kind is kept as a ZIP (Go's
/// `DatasetKind.Archive`).
pub fn archive(kind: i32) -> bool {
    matches!(kind, PHOTOS | PHOTO_TABLE | SOUNDS | BOXES)
}

/// Go's `arch.listWords`.
static LIST_WORDS: LazyLock<Regex> = LazyLock::new(|| {
    #[allow(clippy::expect_used)]
    Regex::new(r"query|search|session|request|list|keyword|race|round|batch|shortlist|basket|page_view|impression|opening|vacancy|job_id|tender|^q$|^qid$")
        .expect("a fixed pattern")
});

/// Go's `arch.scales`: the words of the scales a rating model learns.
const SCALES: [&[&str]; 18] = [
    &["very low", "low", "medium", "high", "very high"],
    &["very low", "low", "moderate", "high", "very high"],
    &["none", "low", "medium", "high", "critical"],
    &[
        "very poor",
        "poor",
        "fair",
        "good",
        "very good",
        "excellent",
    ],
    &["terrible", "bad", "ok", "good", "great"],
    &["very bad", "bad", "neutral", "good", "very good"],
    &[
        "very dissatisfied",
        "dissatisfied",
        "neutral",
        "satisfied",
        "very satisfied",
    ],
    &[
        "strongly disagree",
        "disagree",
        "neutral",
        "agree",
        "strongly agree",
    ],
    &["never", "rarely", "sometimes", "often", "always"],
    &["xxs", "xs", "s", "m", "l", "xl", "xxl", "xxxl"],
    &["extra small", "small", "medium", "large", "extra large"],
    &["cold", "cool", "warm", "hot"],
    &["bronze", "silver", "gold", "platinum"],
    &[
        "sangat rendah",
        "rendah",
        "sedang",
        "tinggi",
        "sangat tinggi",
    ],
    &["sangat buruk", "buruk", "cukup", "baik", "sangat baik"],
    &[
        "sangat tidak puas",
        "tidak puas",
        "netral",
        "puas",
        "sangat puas",
    ],
    &[
        "sangat tidak setuju",
        "tidak setuju",
        "netral",
        "setuju",
        "sangat setuju",
    ],
    &["kecil", "sedang", "besar"],
];

/// Whether Go's `arch.Ordered` finds an order in the answers: numbers, or
/// words on one scale, three to twenty of them.
fn ordered(answers: &[String]) -> bool {
    if answers.len() < 3 || answers.len() > 20 {
        return false;
    }
    let mut any = false;
    let numbers = answers.iter().all(|v| {
        if v.is_empty() {
            return true;
        }
        any = true;
        parse_number(v).is_some()
    });
    if numbers && any {
        return true;
    }
    SCALES.iter().any(|s| {
        answers.iter().all(|v| {
            let w = v.replace('_', " ").to_lowercase();
            let w = w.split_whitespace().collect::<Vec<_>>().join(" ");
            s.contains(&w.as_str())
        })
    })
}

fn has_text(columns: &[(&str, &str)]) -> bool {
    columns.iter().any(|(_, k)| *k == "text")
}

/// Go's `training.Architectures`: the model types, built in then
/// described (sorted by name, as Go keeps them), that can learn from a
/// dataset like d.
pub fn architectures(d: &Shape, customs: &[Trait]) -> Vec<String> {
    let mut out = Vec::new();
    for a in BUILT_IN.iter().chain(customs) {
        if fits(a, d) {
            out.push(a.name.clone());
        }
    }
    out
}

fn fits(a: &Trait, d: &Shape) -> bool {
    let labels = d.labels.len();
    match d.kind {
        TABLE => {
            if a.teach {
                // A search model learns from text: passages in the answer
                // column, with the questions they answer beside them or
                // alone.
                return !d.number_target && (has_text(d.columns) || labels > 50);
            }
            if a.input != "table" {
                return false;
            }
            if a.unanswered && d.skipped == 0 {
                false
            } else if a.scale {
                ordered(d.labels)
            } else if a.order {
                (d.number_target || labels == 2)
                    && d.columns
                        .iter()
                        .any(|(n, _)| LIST_WORDS.is_match(&n.to_lowercase()))
            } else if a.answers == "details" {
                has_text(d.columns) && d.columns.len() >= 2
            } else if a.also {
                d.number_target && d.columns.iter().any(|(_, k)| *k == "number")
            } else if a.outcome {
                d.number_target || labels == 2
            } else if a.target == "none" && a.text {
                has_text(d.columns) || !d.number_target && labels > 50
            } else if matches!(a.target.as_str(), "none" | "item" | "action") {
                true
            } else if a.target == "value" || a.answers == "number" || a.number_target {
                d.number_target
            } else {
                labels >= 2 && (a.custom || a.any_text || a.text == has_text(d.columns))
            }
        }
        PHOTOS => {
            a.input == "image" && a.shape.is_empty() || a.from_folders && a.input == "photos_words"
        }
        SOUNDS => a.input == "sound" || a.from_folders && a.input == "recording",
        // Photos with masks are outlined; photos with boxes, found.
        BOXES => a.input == "scene" && (a.answers == "outline") == (d.target == "outline"),
        PHOTO_TABLE => a.input == "photo_table",
        MNIST => a.input == "image" && a.shape == d.input_shape,
        TEXT => a.answers == "text" && !a.custom,
        _ => false,
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::panic)]
mod tests {
    use super::*;

    #[test]
    fn model_types_fit_as_go_fits_them() {
        assert!(BUILT_IN.len() > 20);
        // Described ones come sorted by name, as Go's `SetCustom` keeps them.
        let customs = [
            custom("my-image", "image", "class"),
            custom("my-num", "table", "number"),
            custom("my-rank", "tensor", "ranked"),
            custom("my-table", "table", "class"),
        ];
        let all: Value = serde_json::from_str(include_str!(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../mimir-data/testdata/datasets.json"
        )))
        .unwrap();
        let strs = |v: &Value| -> Vec<String> {
            v.as_array()
                .map(|a| a.iter().map(|x| x.as_str().unwrap().to_owned()).collect())
                .unwrap_or_default()
        };
        let cases = all["cases"].as_array().unwrap();
        for c in cases {
            let labels = strs(&c["Labels"]);
            let columns: Vec<(&str, &str)> = c["Columns"]
                .as_array()
                .map(|a| {
                    a.iter()
                        .map(|x| (x["N"].as_str().unwrap(), x["K"].as_str().unwrap()))
                        .collect()
                })
                .unwrap_or_default();
            let shape: Vec<i64> = c["Shape"]
                .as_array()
                .map(|a| a.iter().map(|x| x.as_i64().unwrap()).collect())
                .unwrap_or_default();
            let d = Shape {
                kind: i32::try_from(c["Kind"].as_i64().unwrap()).unwrap(),
                labels: &labels,
                columns: &columns,
                number_target: c["NumberTarget"].as_bool().unwrap_or(false),
                skipped: c["Skipped"].as_i64().unwrap_or(0),
                target: c["Target"].as_str().unwrap_or(""),
                input_shape: &shape,
            };
            assert_eq!(architectures(&d, &customs), strs(&c["Out"]), "{c}");
        }
    }
}
