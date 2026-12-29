// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! The browser runtime: [`mimir_device`] behind plain functions, which the
//! web app's worker (web/src/workers) calls. scripts/wasm.sh builds it.
//!
//! What goes in and out lies in numbered shelves of bytes. The page asks
//! for room on a shelf with [`mimir_room`], writes there, and calls what it
//! wants; the answer, always JSON, an object with "error" on failure, is
//! then on shelf 0, [`mimir_said`] bytes of it. No memory is handed over,
//! so there is nothing to free and nothing unsafe but the names.

use std::cell::RefCell;

use mimir_device::{Model, Question, Result, Runner};
use serde_json::{json, Value};

/// Shelf 0 holds answers; 1 a model or a question, as JSON; 2 weights or a
/// photo; 3 a sound; 4 a model's id.
const SHELVES: usize = 5;

#[derive(Default)]
struct Here {
    runner: Runner,
    shelves: [Vec<u8>; SHELVES],
}

thread_local! {
    static HERE: RefCell<Here> = RefCell::default();
}

/// Does f with what is here and puts what it says on shelf 0.
fn say(f: impl FnOnce(&mut Here) -> Result<Value>) -> usize {
    HERE.with_borrow_mut(|h| {
        let said = f(h).unwrap_or_else(|e| json!({"error": e.0}));
        // The shelves are read once, so a large file isn't kept.
        h.shelves = Default::default();
        h.shelves[0] = said.to_string().into_bytes();
        h.shelves[0].len()
    })
}

impl Here {
    fn json(&self) -> Result<Value> {
        serde_json::from_slice(&self.shelves[1])
            .map_err(|e| mimir_device::Error(format!("device: bad JSON: {e}")))
    }

    fn id(&self) -> String {
        String::from_utf8_lossy(&self.shelves[4]).into_owned()
    }
}

/// Makes room for len bytes on a shelf and says where it is; 0 when there
/// is no such shelf.
#[allow(unsafe_code)]
#[unsafe(no_mangle)]
pub extern "C" fn mimir_room(shelf: usize, len: usize) -> usize {
    HERE.with_borrow_mut(|h| match h.shelves.get_mut(shelf) {
        Some(s) => {
            *s = vec![0; len];
            s.as_mut_ptr() as usize
        }
        None => 0,
    })
}

/// Where the answer on shelf 0 is.
#[allow(unsafe_code)]
#[unsafe(no_mangle)]
pub extern "C" fn mimir_said() -> usize {
    HERE.with_borrow(|h| h.shelves[0].as_ptr() as usize)
}

/// Loads the model on shelf 1 with the weights on shelf 2, and returns how
/// long the answer is.
#[allow(unsafe_code)]
#[unsafe(no_mangle)]
pub extern "C" fn mimir_load() -> usize {
    say(|h| {
        let m = Model::from_json(&h.json()?)?;
        let weights = std::mem::take(&mut h.shelves[2]);
        h.runner.load(m, &weights)?;
        Ok(json!({"ok": true}))
    })
}

/// Asks the model named on shelf 4 the question on shelf 1, with the photo
/// on shelf 2 and the sound on shelf 3 if there is one, and returns how
/// long the answer is.
#[allow(unsafe_code)]
#[unsafe(no_mangle)]
pub extern "C" fn mimir_predict() -> usize {
    say(|h| {
        let mut q = Question::from_json(&h.json()?)?;
        q.photo = std::mem::take(&mut h.shelves[2]);
        q.sound = std::mem::take(&mut h.shelves[3]);
        Ok(h.runner.predict(&h.id(), &q)?.to_json())
    })
}

/// Forgets the model named on shelf 4, and returns how long the answer is.
#[allow(unsafe_code)]
#[unsafe(no_mangle)]
pub extern "C" fn mimir_unload() -> usize {
    say(|h| {
        h.runner.unload(&h.id());
        Ok(json!({"ok": true}))
    })
}
