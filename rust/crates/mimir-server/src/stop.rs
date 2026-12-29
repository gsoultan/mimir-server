// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! Stopping the server: on Ctrl-C or SIGTERM. How each system says so is
//! [`mimir_os::stop`]'s.

use std::sync::atomic::{AtomicBool, Ordering};

use kinetio_http::Shutdown;
pub use mimir_os::stop::block;
use mimir_os::stop::Asked;

use crate::log;

/// Stops the server on a signal: no new connections, and the requests in
/// flight get time to finish; `also` ends what would last longer than
/// them. A second signal ends it at once.
pub async fn on_signal(stop: Shutdown, also: impl FnOnce()) {
    let mut asked = match Asked::new() {
        Ok(asked) => asked,
        Err(err) => {
            log::error("signals", &[("error", err.to_string().into())]);
            return;
        }
    };
    if asked.again().await.is_ok() {
        log::info("shutting down", &[]);
        stop.shutdown();
        also();
    }
    if asked.again().await.is_ok() {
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
                let Ok(mut asked) = Asked::new() else {
                    return;
                };
                if asked.again().await.is_ok() {
                    INTERRUPTED.store(true, Ordering::Relaxed);
                }
                if asked.again().await.is_ok() {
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
