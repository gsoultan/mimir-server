// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! Tracing: following a request through the console, the workers it hands
//! work to and rented GPUs, in the form OpenTelemetry collectors take
//! (internal/obs/trace.go in Go).
//!
//! It is off until the standard variables name a collector (see
//! [`Settings`]). Off, [`start`] costs a look at one word and nothing is
//! allocated; a trace a caller sends is still passed on to the workers its
//! request reaches.
//!
//! - [`Span`] is one piece of work with a beginning and an end.
//! - [`Context`] is a place in a trace. The one of the work being done is
//!   [`current`]; it travels between processes as W3C trace headers.
//! - [`Queue`] holds the spans that ended until they are sent. It is
//!   bounded, and loses the oldest rather than hold anything up.
//!
//! Sending them is left to the server, which has the HTTP client for it:
//! this crate knows neither it nor the runtime, so that the server, its
//! workers and the queue of training runs can all use it.

mod context;
mod queue;
mod settings;
mod span;
mod wire;

use std::sync::{Arc, OnceLock};

pub use context::{carrying, current, extract, inject, within, Context, PARENT, STATE};
pub use queue::Queue;
pub use settings::{for_machines, wanted, Settings};
pub use span::{serve, start, start_in, Span, Value};

/// What this process records its spans with, once it does.
static TRACER: OnceLock<Tracer> = OnceLock::new();

struct Tracer {
    queue: Arc<Queue>,
    share: Share,
}

/// Which of the traces that begin here are kept. Those that came from
/// elsewhere are kept when they are there.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Share {
    All,
    /// Those whose id, as a number, is below this.
    Below(u64),
}

impl Share {
    /// Every so manyth trace, picked as OpenTelemetry's own samplers do, so
    /// that all processes that see one pick alike.
    fn of(share: f64) -> Share {
        if share >= 1.0 {
            return Share::All;
        }
        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
        Share::Below((share.max(0.0) * (1u64 << 63) as f64) as u64)
    }

    fn keeps(self, trace: [u8; 16]) -> bool {
        match self {
            Share::All => true,
            Share::Below(most) => {
                let [.., a, b, c, d, e, f, g, h] = trace;
                u64::from_be_bytes([a, b, c, d, e, f, g, h]) >> 1 < most
            }
        }
    }
}

/// Records spans from now on, for the rest of the process's life. The queue
/// they wait in, to send them from; `None` when they were recorded already.
pub fn record(settings: &Settings) -> Option<Arc<Queue>> {
    let queue = Arc::new(Queue::new(settings.queue, settings.batch));
    let tracer = Tracer {
        queue: queue.clone(),
        share: Share::of(settings.share),
    };
    TRACER.set(tracer).is_ok().then_some(queue)
}

/// Whether spans are recorded here.
pub fn on() -> bool {
    TRACER.get().is_some()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_share_of_the_traces_is_kept() {
        let low = [0; 16];
        let mut high = [0; 16];
        high[8] = 0xff;
        let mut middle = [0; 16];
        middle[8] = 0x40;
        for (share, kept) in [
            (1.0, [true, true, true]),
            (0.0, [false, false, false]),
            (0.5, [true, true, false]),
            (0.1, [true, false, false]),
        ] {
            let of = Share::of(share);
            assert_eq!([low, middle, high].map(|t| of.keeps(t)), kept, "{share}");
        }
    }
}
