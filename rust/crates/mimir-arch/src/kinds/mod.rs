// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! How each kind of model is taught and opened, a file for each family.

pub mod advice;
mod alike;
mod around;
pub mod auto;
mod cells;
mod chain;
mod daysoff;
pub mod decide;
pub mod details;
mod discount;
pub mod duplicates;
pub mod few;
pub mod find;
pub mod fitted;
pub mod forecast;
pub mod groups;
pub mod labels;
pub mod maprows;
pub mod nearby;
pub mod network;
pub mod oddphoto;
pub mod order;
pub mod outline;
pub mod plan;
mod range;
pub mod rating;
mod ready;
pub mod recommend;
mod rows;
pub mod scenes;
mod steps;
pub mod straight;
pub mod survival;
pub mod together;
pub mod topics;
pub mod trees;
pub mod unusual;
mod uplift;
mod views;

use crate::learner::Learner;

/// How the kind called name learns; None for one that doesn't learn from a
/// whole table at once.
pub fn learner(name: &str) -> Option<&'static Learner> {
    Some(match name {
        "table-auto" | "number-auto" => &auto::AUTO,
        "table-boost" | "number-boost" | "table-either" => &trees::BOOSTING,
        "number-counts" | "number-either" => &trees::COUNTS,
        "table-xgboost" | "number-xgboost" => &trees::XGBOOST,
        "table-forest" | "number-forest" => &trees::FOREST,
        "table-linear" | "number-linear" => &straight::STRAIGHT,
        "table-svm" | "number-svm" => &straight::KERNEL_MACHINE,
        "table-knn" | "number-knn" => &straight::NEAREST,
        "table-bayes" => &straight::NAIVE_BAYES,
        "find-groups" => &groups::GROUPS,
        "odd-one" => &groups::ODD_ONE,
        "odd-one-local" => &groups::ODD_LOCAL,
        "odd-photo" => &oddphoto::ODD_PHOTO,
        "look-alike" => &alike::LOOK_ALIKE,
        "multi-label" => &labels::MULTI_LABEL,
        "several-numbers" => &labels::SEVERAL_NUMBERS,
        "discount-response" => &discount::DISCOUNT_RESPONSE,
        "number-range" => &range::NUMBER_RANGE,
        "find-duplicates" => &duplicates::FIND_DUPLICATES,
        "time-to-event" => &survival::TIME_TO_EVENT,
        "who-to-target" => &uplift::WHO_TO_TARGET,
        "rating-scale" => &rating::RATING_SCALE,
        "few-answers" => &few::FEW_ANSWERS,
        "best-action" => &decide::BEST_ACTION,
        "put-in-order" => &order::PUT_IN_ORDER,
        "forecast" => &forecast::FORECASTER,
        "unusual-days" => &unusual::UNUSUAL_DAYS,
        "goes-together" => &together::TOGETHER,
        "text-topics" => &topics::TOPICS,
        "map-rows" => &maprows::MAP_ROWS,
        "pull-details" => &details::DETAILS,
        "plan-ahead" => &plan::PLANNER,
        "recommend" => &recommend::RECOMMENDER,
        "recommend-nearby" => &nearby::NEARBY,
        "find-things" | "find-pretrained" => &find::FINDER,
        "outline-things" | "outline-pretrained" => &outline::OUTLINER,
        _ => return None,
    })
}
