// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! The compute budget holds whatever runs. It is one for the process, so
//! this test has a process of its own.
#![allow(clippy::unwrap_used)]

mod common;

use common::{converted, map, tiny_llama};
use mimir_runtime::{
    compute_budget, set_compute_budget, Cancel, Error, LanguageModel, ModelFile, Sampling,
};

#[test]
fn work_past_the_budget_is_refused_and_later_goes_on() {
    let f = ModelFile::open(map(&converted("tiny-cnn.onnx"))).unwrap();
    let lm = LanguageModel::open(map(&tiny_llama(1))).unwrap();
    let x = vec![0.5; f.spec().size()];
    let write = |prompt: &str| {
        let s = Sampling {
            max_tokens: 8,
            ..Sampling::default()
        };
        lm.generate(&Cancel::new(), prompt, s)
    };
    let (before, text) = (f.run(&x, 1).unwrap(), write("The cat").unwrap().text);
    for bytes in [1, 1000] {
        set_compute_budget(bytes);
        assert_eq!(compute_budget(), bytes);
        // A bigger batch and a longer prompt need memory that what ran
        // before didn't.
        let e = f.run(&[&x[..]; 7].concat(), 7).unwrap_err();
        assert!(matches!(e.root(), Error::MemoryBudget(_)), "{e}");
        let e = write(&"The cat ".repeat(12)).unwrap_err();
        assert!(matches!(e.root(), Error::MemoryBudget(_)), "{e}");
    }
    set_compute_budget(0);
    assert_eq!(f.run(&x, 1).unwrap(), before);
    assert_eq!(write("The cat").unwrap().text, text);
    write(&"The cat ".repeat(12)).unwrap();
}
