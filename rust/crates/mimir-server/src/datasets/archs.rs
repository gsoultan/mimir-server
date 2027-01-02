// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! Which model types can learn from a dataset. testdata/datasets.json holds
//! the Go code's own answers for 754 datasets, which a test checks.

use std::sync::LazyLock;

use mimir_arch::kinds::oddphoto;
use mimir_arch::registry::{input, output, target};
use mimir_arch::Architecture;
use regex::Regex;

use crate::plain::parse_number;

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

pub const TABLE: i32 = 1;
pub const MNIST: i32 = 2;
pub const PHOTOS: i32 = 3;
/// The kind that learns from good photos alone.
const ODD_PHOTO: &str = "odd-photo";
pub const PHOTO_TABLE: i32 = 4;
pub const TEXT: i32 = 5;
pub const SOUNDS: i32 = 6;
pub const BOXES: i32 = 7;

static LIST_WORDS: LazyLock<Regex> = LazyLock::new(|| {
    #[allow(clippy::expect_used)]
    Regex::new(r"query|search|session|request|list|keyword|race|round|batch|shortlist|basket|page_view|impression|opening|vacancy|job_id|tender|^q$|^qid$")
        .expect("a fixed pattern")
});

/// The words of the scales a rating model learns.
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

/// The model types, built in then described (sorted by name), that can learn
/// from a dataset like d.
pub fn architectures(d: &Shape, customs: &[Architecture]) -> Vec<String> {
    let every = mimir_arch::registry::all().iter().chain(customs);
    every
        .filter(|a| fits(a, d))
        .map(|a| a.name.clone())
        .collect()
}

/// Whether the shape built into a type is the one a dataset has.
fn same_shape(a: &Architecture, shape: &[i64]) -> bool {
    let sizes = a.input_shape.iter().map(|&n| i64::try_from(n).ok());
    sizes.eq(shape.iter().map(|&n| Some(n)))
}

fn fits(a: &Architecture, d: &Shape) -> bool {
    let labels = d.labels.len();
    match d.kind {
        TABLE => {
            if a.teach {
                // A search model learns from text: passages in the answer
                // column, with the questions they answer beside them or
                // alone.
                return !d.number_target && (has_text(d.columns) || labels > 50);
            }
            if a.input != input::TABLE {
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
            } else if a.answers == output::DETAILS {
                has_text(d.columns) && d.columns.len() >= 2
            } else if a.also {
                d.number_target && d.columns.iter().any(|(_, k)| *k == "number")
            } else if a.outcome {
                d.number_target || labels == 2
            } else if a.target == target::NONE && a.text {
                has_text(d.columns) || !d.number_target && labels > 50
            } else if [target::NONE, target::ITEM, target::ACTION].contains(&a.target.as_str()) {
                true
            } else if a.target == target::VALUE || a.answers == output::NUMBER || a.number_target {
                d.number_target
            } else {
                labels >= 2 && (a.custom || a.any_text || a.text == has_text(d.columns))
            }
        }
        // One folder of photos only shows what good looks like; a model
        // that spots odd photos learns from that, or from good photos in a
        // folder named so beside bad ones.
        PHOTOS if a.name == ODD_PHOTO => oddphoto::good_folder(d.labels).is_some(),
        PHOTOS if labels == 1 => false,
        // All of them are in no folder yet.
        PHOTOS if labels == 0 && d.skipped > 0 => false,
        PHOTOS => {
            a.input == input::IMAGE && !a.fixed() || a.from_folders && a.input == "photos_words"
        }
        SOUNDS => a.input == input::SOUND || a.from_folders && a.input == "recording",
        // Photos with masks are outlined; photos with boxes, found, or
        // looked at closely by a picture classifier, whose pieces the boxes
        // mark.
        BOXES => {
            a.input == input::SCENE && (a.answers == output::OUTLINE) == (d.target == "outline")
                || a.looks_closely() && !a.fixed() && !a.custom && d.target != "outline"
        }
        PHOTO_TABLE => a.input == input::PHOTO_TABLE,
        MNIST => a.input == input::IMAGE && same_shape(a, d.input_shape) && a.name != ODD_PHOTO,
        TEXT => a.answers == output::WRITTEN && !a.custom,
        _ => false,
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::panic)]
mod tests {
    use serde_json::Value;

    use super::*;

    #[test]
    fn model_types_fit() {
        let custom = |name: &str, input: &str, answers: &str| Architecture {
            name: name.into(),
            input: input.into(),
            answers: answers.into(),
            custom: true,
            ..Architecture::default()
        };
        // Described ones come sorted by name.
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
