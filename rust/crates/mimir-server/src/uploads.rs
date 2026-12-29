// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! How many large uploads are read at once: the upload gate of
//! internal/server/uploads.go. A call that carries a whole file is read
//! into memory before its handler runs, so a burst of them could take all
//! of it; past the cap one is refused rather than queued, since the client
//! still has the file and can try again shortly.
//!
//! One gate serves every core. Calls passed to the Go server unread are
//! left to its own gate; this one counts the uploads read here, the ones
//! served here and the ones read whole so that they can still go to Go.

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::Duration;

use kinetio_http::StatusCode;

use crate::memguard::{Guard, Level};
use crate::refusal::Refusal;

/// Go's `DefaultMaxUploads`: the cap when `--max-uploads` isn't set.
pub const DEFAULT_MAX_UPLOADS: usize = 4;

/// Go's `smallUpload`: an upload that says it is at most this big skips
/// the gate (a dataset that names a database query, say).
pub const SMALL_UPLOAD: u64 = 1 << 20;

/// Go's `uploadGrace` and `uploadMinRate`: an upload holding a slot gets
/// this long, plus a second for every `UPLOAD_MIN_RATE` bytes it says it
/// sends, before it is cut off.
pub const UPLOAD_GRACE: Duration = Duration::from_secs(120);
pub const UPLOAD_MIN_RATE: u64 = 1 << 20;

/// What an upload over the cap is told, in Go's words.
pub const BUSY: Refusal = Refusal {
    code: "resource_exhausted",
    grpc: "8",
    status: StatusCode::TOO_MANY_REQUESTS,
    words: "The server is busy with other uploads. Try again in a moment.",
    retry: None,
};

/// What an upload is told while memory is too short to read it.
pub const LOW_MEMORY: Refusal = Refusal {
    code: "unavailable",
    grpc: "14",
    status: StatusCode::SERVICE_UNAVAILABLE,
    words: "The server is low on memory right now. Try the upload again in a minute.",
    retry: Some("30"),
};

/// The upload that goes to the disk as it comes.
const TO_DISK: &str = "/api/uploads";

/// Go's `uploadProcedures`: the calls that carry a whole file.
const UPLOAD_PATHS: [&str; 6] = [
    "/mimir.v1.ModelService/CreateModel",
    "/mimir.v1.DatasetService/CreateDataset",
    "/mimir.v1.DatasetService/RenewExamples",
    TO_DISK,
    "/v1/audio/transcriptions",
    "/v1/audio/translations",
];

/// Go's `carriesFile`: whether the request at `path` carries a whole file,
/// counting an app sending a newer file of a model's examples
/// (`/api/models/{id}/examples`).
#[must_use]
pub fn carries_file(path: &str) -> bool {
    if UPLOAD_PATHS.contains(&path) {
        return true;
    }
    path.strip_prefix("/api/models/")
        .is_some_and(|rest| rest.ends_with("/examples"))
}

/// Go's `uploadPatience`: how long an upload of `size` bytes may take to
/// arrive.
#[must_use]
pub fn patience(size: u64) -> Duration {
    UPLOAD_GRACE + Duration::from_secs(size / UPLOAD_MIN_RATE)
}

/// The slots, shared by every core.
#[derive(Debug)]
pub struct Gate {
    /// Uploads read into memory are refused while it is critical.
    memory: Guard,
    slots: usize,
    taken: AtomicUsize,
}

impl Gate {
    /// A gate of `slots` uploads at once; zero means
    /// [`DEFAULT_MAX_UPLOADS`], as Go reads a cap that isn't set.
    #[must_use]
    pub fn new(slots: usize) -> Arc<Gate> {
        Gate::within(slots, Guard::off())
    }

    /// The same, turning uploads away while `memory` is critical as well.
    #[must_use]
    pub fn within(slots: usize, memory: Guard) -> Arc<Gate> {
        let slots = if slots == 0 {
            DEFAULT_MAX_UPLOADS
        } else {
            slots
        };
        Arc::new(Gate {
            memory,
            slots,
            taken: AtomicUsize::new(0),
        })
    }

    /// A slot for the upload at `path`, or what to tell it. One streamed
    /// to disk still goes through while memory is short.
    ///
    /// # Errors
    /// [`LOW_MEMORY`] or [`BUSY`].
    pub fn admit(self: &Arc<Gate>, path: &str) -> Result<Slot, &'static Refusal> {
        if path != TO_DISK && self.memory.level() == Level::Critical {
            return Err(&LOW_MEMORY);
        }
        self.take().ok_or(&BUSY)
    }

    /// A slot, held until it is dropped, or `None` when all are taken.
    #[must_use]
    pub fn take(self: &Arc<Gate>) -> Option<Slot> {
        let mut n = self.taken.load(Ordering::Acquire);
        while n < self.slots {
            match self
                .taken
                .compare_exchange_weak(n, n + 1, Ordering::AcqRel, Ordering::Acquire)
            {
                Ok(_) => return Some(Slot(Arc::clone(self))),
                Err(now) => n = now,
            }
        }
        None
    }

    /// How many slots are taken now.
    #[must_use]
    pub fn taken(&self) -> usize {
        self.taken.load(Ordering::Acquire)
    }
}

/// One upload's place at the gate, given back when dropped.
#[derive(Debug)]
pub struct Slot(Arc<Gate>);

impl Drop for Slot {
    fn drop(&mut self) {
        self.0.taken.fetch_sub(1, Ordering::AcqRel);
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::panic)]
mod tests {
    use super::*;

    #[test]
    fn the_calls_that_carry_files_are_go_s() {
        assert!(carries_file("/mimir.v1.DatasetService/CreateDataset"));
        assert!(carries_file("/mimir.v1.ModelService/CreateModel"));
        assert!(carries_file("/api/uploads"));
        assert!(carries_file("/api/models/m1/examples"));
        assert!(!carries_file("/api/models/m1/other"));
        assert!(!carries_file("/mimir.v1.DatasetService/GetDataset"));
        assert!(!carries_file("/mimir.v1.BenchmarkService/CreateBenchmark"));
    }

    #[test]
    fn slots_are_capped_and_given_back() {
        let gate = Gate::new(2);
        let a = gate.take().unwrap();
        let b = gate.take().unwrap();
        assert!(gate.take().is_none());
        drop(a);
        let c = gate.take().unwrap();
        assert_eq!(gate.taken(), 2);
        drop((b, c));
        assert_eq!(gate.taken(), 0);
        assert_eq!(Gate::new(0).slots, DEFAULT_MAX_UPLOADS);
    }

    #[test]
    fn uploads_wait_for_memory() {
        let used = Arc::new(std::sync::atomic::AtomicI64::new(99));
        let read = used.clone();
        let memory = Guard::reading(100, move || read.load(Ordering::SeqCst));
        let gate = Gate::within(1, memory.clone());
        let create = "/mimir.v1.DatasetService/CreateDataset";
        assert_eq!(gate.admit(create).unwrap_err().code, "unavailable");
        let slot = gate.admit("/api/uploads").unwrap();
        assert_eq!(gate.taken(), 1);
        used.store(10, Ordering::SeqCst);
        memory.measure();
        assert_eq!(gate.admit(create).unwrap_err().code, "resource_exhausted");
        drop(slot);
        assert!(gate.admit(create).is_ok());
    }

    #[test]
    fn patience_grows_with_size() {
        assert_eq!(patience(0), Duration::from_secs(120));
        assert_eq!(patience(256 << 20), Duration::from_secs(120 + 256));
    }
}
