// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! Stopping the server: on Ctrl-C or SIGTERM.

use std::sync::atomic::{AtomicBool, Ordering};

use kinetio::signal::{self, Signal, Signals};
use kinetio_http::Shutdown;

use crate::log;

/// The signals that stop the server.
const STOP: [Signal; 2] = [Signal::Interrupt, Signal::Terminate];

/// Leaves the signals to [`on_signal`]. Called before any other thread
/// starts, so that every one of them does.
pub fn block() -> std::io::Result<()> {
    signal::block(&STOP)
}

/// Stops the server on a signal: no new connections, and the requests in
/// flight get time to finish; `also` ends what would last longer than
/// them. A second signal ends it at once.
pub async fn on_signal(stop: Shutdown, also: impl FnOnce()) {
    let mut signals = match Signals::new(&STOP) {
        Ok(signals) => signals,
        Err(err) => {
            log::error("signals", &[("error", err.to_string().into())]);
            return;
        }
    };
    if signals.recv().await.is_ok() {
        log::info("shutting down", &[]);
        stop.shutdown();
        also();
    }
    if signals.recv().await.is_ok() {
        std::process::exit(1);
    }
}

/// Whether a command was asked to stop.
static INTERRUPTED: AtomicBool = AtomicBool::new(false);

/// Has a signal ask the command that runs to stop, which looks at
/// [`interrupted`], rather than end it half way. A second one ends it at
/// once.
pub fn interrupts() -> std::io::Result<()> {
    block()?;
    std::thread::Builder::new()
        .name("signals".to_owned())
        .spawn(|| {
            kinetio::block_on(async {
                let Ok(mut signals) = Signals::new(&STOP) else {
                    return;
                };
                if signals.recv().await.is_ok() {
                    INTERRUPTED.store(true, Ordering::Relaxed);
                }
                if signals.recv().await.is_ok() {
                    std::process::exit(1);
                }
            });
        })
        .map(drop)
}

/// Whether the command was asked to stop.
pub fn interrupted() -> bool {
    INTERRUPTED.load(Ordering::Relaxed)
}
