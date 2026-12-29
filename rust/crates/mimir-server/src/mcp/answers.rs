// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! A prediction as the tools return it.

use mimir_api::mimir::v1 as pb;
use serde::Serialize;

#[derive(Debug, PartialEq, Serialize)]
pub struct Guess {
    label: String,
    chance: f32,
}

#[derive(Debug, PartialEq, Serialize)]
pub struct Named {
    label: String,
    value: f64,
}

/// A thing found in a photo.
#[derive(Debug, PartialEq, Serialize)]
pub struct Thing {
    label: String,
    score: f32,
    left: f32,
    top: f32,
    width: f32,
    height: f32,
}

/// One detail pulled out of a text; `text` is empty when the text doesn't
/// hold it, and `start` and `end` count characters.
#[derive(Debug, PartialEq, Serialize)]
pub struct Detail {
    label: String,
    text: String,
    start: i32,
    end: i32,
    chance: f32,
}

/// One prediction.
#[derive(Debug, Default, PartialEq, Serialize)]
pub struct Answer {
    #[serde(skip_serializing_if = "String::is_empty")]
    pub label: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub chance: Option<f32>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub(super) guesses: Vec<Guess>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub value: Option<f64>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub(super) values: Vec<Named>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub(super) found: Vec<Thing>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub(super) details: Vec<Detail>,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub prediction_id: String,
}

fn named(all: Vec<pb::NamedValue>) -> Vec<Named> {
    let one = |v: pb::NamedValue| Named {
        label: v.label,
        value: v.value,
    };
    all.into_iter().map(one).collect()
}

impl From<pb::PredictResponse> for Answer {
    fn from(res: pb::PredictResponse) -> Answer {
        let mut a = Answer {
            prediction_id: res.prediction_id,
            ..Answer::default()
        };
        if res.number {
            a.value = Some(res.value);
            a.values = named(res.values);
        } else if let Some(outline) = res.outline {
            a.values = named(outline.shares);
        } else if !res.details.is_empty() {
            let one = |d: pb::Detail| Detail {
                label: d.label,
                text: d.text,
                start: d.start,
                end: d.end,
                chance: d.probability,
            };
            a.details = res.details.into_iter().map(one).collect();
        } else if !res.boxes.is_empty() {
            let one = |b: pb::Box| Thing {
                label: b.label,
                score: b.score,
                left: b.left,
                top: b.top,
                width: b.width,
                height: b.height,
            };
            a.found = res.boxes.into_iter().map(one).collect();
        } else if let Some(first) = res.guesses.first() {
            a.label.clone_from(&first.label);
            a.chance = Some(first.probability);
            if res.guesses.len() > 1 {
                let one = |g: pb::Guess| Guess {
                    label: g.label,
                    chance: g.probability,
                };
                a.guesses = res.guesses.into_iter().map(one).collect();
            }
        }
        a
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn told(res: pb::PredictResponse) -> String {
        serde_json::to_string(&Answer::from(res)).unwrap()
    }

    #[test]
    fn answers_say_only_what_there_is() {
        let guess = |label: &str, probability| pb::Guess {
            label: label.to_owned(),
            probability,
            ..pb::Guess::default()
        };
        let one = pb::PredictResponse {
            guesses: vec![guess("apple", 0.9)],
            prediction_id: "p1".to_owned(),
            ..pb::PredictResponse::default()
        };
        assert_eq!(
            told(one),
            r#"{"label":"apple","chance":0.9,"prediction_id":"p1"}"#
        );
        let two = pb::PredictResponse {
            guesses: vec![guess("apple", 0.9), guess("pear", 0.1)],
            ..pb::PredictResponse::default()
        };
        assert_eq!(
            told(two),
            r#"{"label":"apple","chance":0.9,"guesses":[{"label":"apple","chance":0.9},{"label":"pear","chance":0.1}]}"#
        );
        let number = pb::PredictResponse {
            number: true,
            ..pb::PredictResponse::default()
        };
        assert_eq!(told(number), r#"{"value":0.0}"#);
    }
}
