// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! Stopping the server: on Ctrl-C or SIGTERM. How each system says so is
//! [`mimir_os::stop`]'s.
//!
//! One thread hears it, from the first moment to the last. While the server
//! serves, the calls under way get time to finish ([`ends`]). Before that,
//! when it may be waiting for a database, and after it, the program ends at
//! once, and so it does the second time it is asked.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{mpsc, Mutex, MutexGuard, PoisonError};

use mimir_os::stop::{block, Asked};

use crate::log;

type End = Box<dyn FnOnce() + Send>;

/// What being asked to stop does now, and whose it is.
static END: Mutex<(u64, Option<End>)> = Mutex::new((0, None));

fn end_now() -> MutexGuard<'static, (u64, Option<End>)> {
    // Every change under the lock is complete in itself.
    END.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Has a thread hear it when the program is asked to stop. To be called
/// before any other thread starts, so that every one leaves it to this one.
///
/// # Errors
/// When it can't be heard: the program could then not be stopped but by
/// killing it.
pub fn watch() -> std::io::Result<()> {
    block()?;
    let (tell, listening) = mpsc::sync_channel(1);
    std::thread::Builder::new()
        .name("signals".to_owned())
        .spawn(move || {
            kinetio::block_on(async {
                let mut asked = match Asked::new() {
                    Ok(asked) => {
                        let _ = tell.send(Ok(()));
                        asked
                    }
                    Err(e) => {
                        let _ = tell.send(Err(e));
                        return;
                    }
                };
                while asked.again().await.is_ok() {
                    let end = end_now().1.take();
                    let Some(end) = end else {
                        std::process::exit(1);
                    };
                    end();
                }
            });
        })?;
    listening
        .recv()
        .unwrap_or_else(|_| Err(std::io::Error::other("the thread that hears them ended")))
}

/// Until it is dropped, being asked to stop does what [`ends`] was given.
#[derive(Debug)]
#[must_use]
pub struct Ending(u64);

impl Ending {
    fn with(end: End) -> Ending {
        let mut now = end_now();
        let whose = now.0.wrapping_add(1);
        *now = (whose, Some(end));
        Ending(whose)
    }
}

impl Ending {
    /// Ends it, and says whether the program was asked to stop before that.
    pub fn was_asked(self) -> bool {
        let now = end_now();
        now.0 == self.0 && now.1.is_none()
    }
}

/// Has `end` stop the server when the program is asked to, once.
pub fn ends(end: impl FnOnce() + Send + 'static) -> Ending {
    Ending::with(Box::new(|| {
        log::info("shutting down", &[]);
        end();
    }))
}

impl Drop for Ending {
    fn drop(&mut self) {
        let mut now = end_now();
        let gone = if now.0 == self.0 { now.1.take() } else { None };
        // Outside the lock: what it holds may do anything as it goes.
        drop(now);
        drop(gone);
    }
}

/// Whether a command was asked to stop.
static INTERRUPTED: AtomicBool = AtomicBool::new(false);

/// Has a signal ask the command that runs to stop, which looks at
/// [`interrupted`], rather than end it half way. A second one ends it at
/// once.
pub fn interrupts() -> std::io::Result<()> {
    watch()?;
    let stops = Ending::with(Box::new(|| INTERRUPTED.store(true, Ordering::Relaxed)));
    // For as long as the program runs.
    std::mem::forget(stops);
    Ok(())
}

/// Whether the command was asked to stop.
pub fn interrupted() -> bool {
    INTERRUPTED.load(Ordering::Relaxed)
}
