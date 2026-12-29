// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! What learns on a GPU.
//!
//! Where there is a GPU, ferrostat grows boosted trees on it, and computes
//! a language model there while it is tuned. Everything else learns on the
//! processor: networks for photos, sounds, text and tables, forests,
//! straight lines and neighbours. So only the first two are worth renting a
//! GPU for.

/// The kinds that learn by growing boosted trees (see `kinds::trees`, which
/// says which tables a GPU takes). One that only grows some on the way isn't
/// here: trying many ways, or teaching a network beside the trees, keeps
/// the processor busy and the GPU waiting.
const TREES: [&str; 14] = [
    "best-action",
    "discount-response",
    "few-answers",
    "multi-label",
    "number-boost",
    "number-counts",
    "number-xgboost",
    "put-in-order",
    "rating-scale",
    "several-numbers",
    "table-boost",
    "table-xgboost",
    "time-to-event",
    "who-to-target",
];

/// Whether the kind called `kind` learns on the GPU of a machine that has
/// one. `tunes` says that it goes on from a language model that exists.
///
/// That is for a machine which learns alone. Several that share a run grow
/// one set of trees together, which only processors do.
pub fn learns_on_gpu(kind: &str, tunes: bool) -> bool {
    match kind {
        "language-model" => tunes,
        _ => TREES.contains(&kind),
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;
    use crate::registry::{all, lookup};

    #[test]
    fn trees_and_tuned_language_models_do() {
        for kind in TREES {
            assert!(lookup(kind).unwrap().trainable, "{kind}");
            assert!(learns_on_gpu(kind, false), "{kind}");
        }
        assert!(learns_on_gpu("language-model", true));
        assert!(!learns_on_gpu("language-model", false));
    }

    /// A kind added later is on the processor until someone says otherwise,
    /// and of those here only the trees are listed.
    #[test]
    fn the_rest_learn_on_the_processor() {
        let on_gpu = all().iter().filter(|a| learns_on_gpu(&a.name, false));
        assert_eq!(on_gpu.count(), TREES.len());
        for kind in [
            "photo-resnet",
            "sound",
            "text-mlp",
            "table-mlp",
            "table-forest",
            "table-auto",
            "table-either",
            "nobody-knows",
        ] {
            assert!(!learns_on_gpu(kind, false), "{kind}");
        }
    }
}
