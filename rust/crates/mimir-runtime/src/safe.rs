// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! A panic in one piece of work ends only that piece (Go's
//! internal/safe): a file or a question that breaks the code that reads
//! it fails alone, and the server goes on.

use std::any::Any;
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::sync::atomic::{AtomicU64, Ordering};

use crate::error::{Error, Result};

static PANICS: AtomicU64 = AtomicU64::new(0);

/// How many panics were caught since the process started, for metrics.
pub fn panics() -> u64 {
    PANICS.load(Ordering::Relaxed)
}

/// Runs f, and turns a panic in it into an error that says it happened in
/// what. Whatever f changes must be thrown away if it fails, since it may
/// be left half done.
pub(crate) fn run<T>(what: impl Fn() -> String, f: impl FnOnce() -> Result<T>) -> Result<T> {
    catch_unwind(AssertUnwindSafe(f)).unwrap_or_else(|p| {
        PANICS.fetch_add(1, Ordering::Relaxed);
        Err(Error::Panicked {
            what: what(),
            message: said(&*p),
        })
    })
}

/// What a panic said.
fn said(p: &(dyn Any + Send)) -> String {
    match (p.downcast_ref::<&str>(), p.downcast_ref::<String>()) {
        (Some(s), _) => (*s).to_owned(),
        (_, Some(s)) => s.clone(),
        _ => "no message".to_owned(),
    }
}
