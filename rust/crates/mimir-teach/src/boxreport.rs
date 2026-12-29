// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! How well a model finds the things in photos (Go's `boxReport`).

use ferrostat::vision::{average_precision, iou, Detection};
use mimir_arch::answer::FIND_THRESHOLD;

use crate::report::{BoxReport, ClassScore};

/// How much a box must overlap the real one to count as right.
const HALF: f64 = 0.5;

/// Scores what a model found in each photo kept aside against what is
/// there. The average precision, in general and by kind of thing, says how
/// well the boxes lie on the real ones; precision and recall count the
/// boxes sure enough to be shown. None without photos.
pub fn box_report(
    found: &[Vec<Detection>],
    truth: &[Vec<Detection>],
    labels: &[String],
) -> Option<BoxReport> {
    if truth.is_empty() {
        return None;
    }
    let over = |iou| average_precision(found, truth, labels.len(), iou);
    Some(BoxReport {
        examples: truth.len(),
        ap50: over(HALF),
        ap75: over(0.75),
        classes: labels
            .iter()
            .enumerate()
            .filter_map(|(class, label)| class_score(found, truth, class, label))
            .collect(),
        size_bytes: 0,
    })
}

/// How the model did on one kind of thing; None when there is none in the
/// photos and it found none.
fn class_score(
    found: &[Vec<Detection>],
    truth: &[Vec<Detection>],
    class: usize,
    label: &str,
) -> Option<ClassScore> {
    let (found, truth) = (only(found, class), only(truth, class));
    let (right, guessed, real) = matched(&found, &truth);
    if real == 0 && guessed == 0 {
        return None;
    }
    let share = |of: usize| {
        if of > 0 {
            right as f64 / of as f64
        } else {
            0.0
        }
    };
    let (precision, recall) = (share(guessed), share(real));
    Some(ClassScore {
        label: label.to_owned(),
        precision,
        recall,
        f1: if precision + recall > 0.0 {
            2.0 * precision * recall / (precision + recall)
        } else {
            0.0
        },
        ap: average_precision(&found, &truth, 1, HALF),
        support: real as i64,
    })
}

/// The boxes of one class, as class 0, so it scores on its own.
fn only(photos: &[Vec<Detection>], class: usize) -> Vec<Vec<Detection>> {
    let of = |boxes: &Vec<Detection>| {
        let same = boxes.iter().filter(|d| d.class == class);
        same.map(|&d| Detection { class: 0, ..d }).collect()
    };
    photos.iter().map(of).collect()
}

/// Counts the found boxes sure enough to show that match a real one by at
/// least half, each real box once, the surest boxes first. It says how
/// many match, how many were found and how many are real.
fn matched(found: &[Vec<Detection>], truth: &[Vec<Detection>]) -> (usize, usize, usize) {
    let (mut right, mut guessed, mut real) = (0, 0, 0);
    for (p, there) in truth.iter().enumerate() {
        real += there.len();
        let mut sure: Vec<&Detection> = found
            .get(p)
            .into_iter()
            .flatten()
            .filter(|d| d.score as f32 >= FIND_THRESHOLD)
            .collect();
        guessed += sure.len();
        sure.sort_by(|a, b| b.score.total_cmp(&a.score));
        let mut left: Vec<&Detection> = there.iter().collect();
        for d in sure {
            let mut best = HALF;
            let mut at = None;
            for (j, t) in left.iter().enumerate() {
                let v = iou(&d.bbox, &t.bbox);
                if v >= best {
                    (best, at) = (v, Some(j));
                }
            }
            if let Some(j) = at {
                left.remove(j);
                right += 1;
            }
        }
    }
    (right, guessed, real)
}
