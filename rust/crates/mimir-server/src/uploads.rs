// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! How many large requests are read at once. A call is read into memory
//! before its handler runs, so a burst of files could take all of it; past the
//! cap one is refused rather than queued, since the client still has the file
//! and can try again shortly. One that doesn't arrive in time ([`patience`]) is
//! cut off, and its place goes to the next.
//!
//! A request counts for as many MiB as it says it has. Those of up to
//! [`USUAL_UPLOAD`], such as the photos and recordings many people send at
//! once, always have [`KEPT`] to themselves, however many large files are on
//! their way.
//!
//! One gate serves every core.

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::Duration;

use kinetio_http::StatusCode;

use crate::memguard::{Guard, Level};
use crate::refusal::Refusal;

/// The cap when `--max-uploads` isn't set.
pub const DEFAULT_MAX_UPLOADS: usize = 4;

/// An upload that is at most this big skips the gate (a dataset that names a
/// database query, say).
pub const SMALL_UPLOAD: u64 = 1 << 20;

/// A file that says it is at most this big leaves the places to larger ones
/// and always finds room beside them.
pub const USUAL_UPLOAD: u64 = 16 << 20;

/// What one place holds, in MiB: the largest file a call takes. One that
/// doesn't say how large it is takes all of it.
pub const PLACE: u64 = 256;

/// The room, in MiB, that only files of up to [`USUAL_UPLOAD`] may take.
const KEPT: u64 = 64;

/// What a file that goes to the disk as it comes takes, in MiB. It needs no
/// memory, so this only bounds how many come at once.
const PASSING: u64 = 16;

/// The bytes of small requests that may be on their way while memory is
/// critical.
const STILL_COMING: u64 = 32 << 20;

/// A request gets this long to arrive, plus a second for every
/// `UPLOAD_MIN_RATE` bytes it says it sends, before it is cut off.
pub const UPLOAD_GRACE: Duration = Duration::from_secs(120);
pub const UPLOAD_MIN_RATE: u64 = 1 << 20;

/// What an upload over the cap is told.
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

/// The uploads that go to the disk as they come: whole ones, and each part of
/// one that comes in parts.
fn to_disk(path: &str) -> bool {
    let rest = path.strip_prefix("/api/uploads");
    rest.is_some_and(|rest| rest.is_empty() || rest.starts_with('/'))
}

/// The API's calls that can carry a whole file: those whose request has
/// bytes in it, by proto/, but for a worker's link, which lasts as long as
/// the worker does.
const CALLS: [&str; 25] = [
    "BenchmarkService/CreateBenchmark",
    "DatasetService/AddMedia",
    "DatasetService/CreateDataset",
    "DatasetService/FetchExamples",
    "DatasetService/ProfileData",
    "DatasetService/RenewExamples",
    "DocumentService/AddDocument",
    "MediaService/MatchPhotos",
    "MediaService/Transcribe",
    "ModelService/CreateModel",
    "PredictService/Predict",
    "ScoringService/CreateScoring",
    "SettingsService/UpdateCompanyDaysOff",
    "SolutionService/CheckSolution",
    "SolutionService/CreateSolution",
    "SolutionService/StartSolutionRun",
    "SolutionService/TrySolution",
    "SolutionService/UpdateSolution",
    "TrainingService/CreateJob",
    "VisitService/CheckHistory",
    "VisitService/CreateVisitForecast",
    "VisitService/CreateVisitPlan",
    "VisitService/PeekHistory",
    "VisitService/RenewVisitForecast",
    "VisitService/SimulateVisitPlan",
];

/// Whether the request at `path` can carry a whole file, counting an app
/// sending a newer file of a model's examples (`/api/models/{id}/examples`)
/// or the list a solution is to run on (`/api/solutions/{id}/runs`).
#[must_use]
pub fn carries_file(path: &str) -> bool {
    if let Some(call) = path.strip_prefix("/mimir.v1.") {
        return CALLS.contains(&call);
    }
    let within = |of: &str, what: &str| path.starts_with(of) && path.ends_with(what);
    to_disk(path)
        || matches!(path, "/v1/audio/transcriptions" | "/v1/audio/translations")
        || within("/api/models/", "/examples")
        || within("/api/solutions/", "/runs")
}

/// How long a request of `size` bytes may take to arrive.
#[must_use]
pub fn patience(size: u64) -> Duration {
    UPLOAD_GRACE + Duration::from_secs(size / UPLOAD_MIN_RATE)
}

/// The slots, shared by every core.
#[derive(Debug)]
pub struct Gate {
    /// Uploads read into memory are refused while it is critical.
    memory: Guard,
    /// The MiB there is room for beside [`KEPT`].
    room: u64,
    /// The MiB taken: by files over [`USUAL_UPLOAD`] in the upper half, by
    /// all in the lower one.
    taken: AtomicU64,
    /// The bytes that are here of small requests still on their way.
    coming: AtomicU64,
    /// [`patience`], but in tests, which don't have minutes.
    patience: fn(u64) -> Duration,
}

/// The two halves of [`Gate::taken`].
fn halves(taken: u64) -> (u64, u64) {
    (taken >> 32, taken & u64::from(u32::MAX))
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
        Gate::waiting(slots, memory, patience)
    }

    /// The same, giving a request as long to arrive as `patience` says.
    #[must_use]
    pub fn waiting(slots: usize, memory: Guard, patience: fn(u64) -> Duration) -> Arc<Gate> {
        let slots = match slots {
            0 => DEFAULT_MAX_UPLOADS,
            // More than any machine has memory for, and what a half counts.
            n => n.min(1 << 20),
        };
        Arc::new(Gate {
            memory,
            room: PLACE * u64::try_from(slots).unwrap_or(1),
            taken: AtomicU64::new(0),
            coming: AtomicU64::new(0),
            patience,
        })
    }

    /// How long a request of `size` bytes may take to arrive here.
    #[must_use]
    pub fn patience(&self, size: u64) -> Duration {
        (self.patience)(size)
    }

    /// Lets in the large request at `path`, of `size` bytes if that is known,
    /// or says what to tell it. One streamed to disk still goes through while
    /// memory is short.
    ///
    /// # Errors
    /// [`LOW_MEMORY`] or [`BUSY`].
    pub fn admit(
        self: &Arc<Gate>,
        path: &str,
        size: Option<u64>,
    ) -> Result<Slot, &'static Refusal> {
        if to_disk(path) {
            return self.take_mib(PASSING, true).ok_or(&BUSY);
        }
        if self.is_short() {
            return Err(&LOW_MEMORY);
        }
        self.take(size).ok_or(&BUSY)
    }

    /// Room for a file of `size` bytes, held until dropped, or `None` when
    /// there isn't as much left.
    #[must_use]
    pub fn take(self: &Arc<Gate>, size: Option<u64>) -> Option<Slot> {
        let mib = size.map_or(PLACE, |n| n.div_ceil(1 << 20).clamp(1, PLACE));
        self.take_mib(mib, size.is_none_or(|n| n > USUAL_UPLOAD))
    }

    fn take_mib(self: &Arc<Gate>, mib: u64, large: bool) -> Option<Slot> {
        let slot = if large { mib << 32 | mib } else { mib };
        let more = |taken: u64| {
            let (large, all) = halves(taken + slot);
            (large <= self.room && all <= self.room + KEPT).then_some(taken + slot)
        };
        let taken = self
            .taken
            .try_update(Ordering::AcqRel, Ordering::Acquire, more);
        taken.is_ok().then(|| Slot {
            gate: Arc::clone(self),
            slot,
        })
    }

    /// The MiB taken now, [`PLACE`] for a whole place.
    #[must_use]
    pub fn taken(&self) -> u64 {
        halves(self.taken.load(Ordering::Acquire)).1
    }

    /// Whether memory is so short that nothing large is taken in.
    #[must_use]
    pub fn is_short(&self) -> bool {
        self.memory.level() == Level::Critical
    }
}

/// One upload's place at the gate, given back when dropped.
#[derive(Debug)]
pub struct Slot {
    gate: Arc<Gate>,
    /// What to take off [`Gate::taken`].
    slot: u64,
}

impl Drop for Slot {
    fn drop(&mut self) {
        self.gate.taken.fetch_sub(self.slot, Ordering::AcqRel);
    }
}

/// The bytes that are here of a small request still on its way, counted with
/// those of all others until dropped.
#[derive(Debug)]
pub struct Coming {
    gate: Arc<Gate>,
    bytes: u64,
}

impl Coming {
    #[must_use]
    pub fn new(gate: &Arc<Gate>) -> Coming {
        Coming {
            gate: Arc::clone(gate),
            bytes: 0,
        }
    }

    /// Counts `bytes` as here. False when there is no memory to wait for the
    /// rest: strangers can send as many small requests as they like, and
    /// leave each of them unfinished.
    #[must_use]
    pub fn grew_to(&mut self, bytes: u64) -> bool {
        let more = bytes.saturating_sub(self.bytes);
        let all = self.gate.coming.fetch_add(more, Ordering::AcqRel) + more;
        self.bytes += more;
        all <= STILL_COMING || !self.gate.is_short()
    }
}

impl Drop for Coming {
    fn drop(&mut self) {
        self.gate.coming.fetch_sub(self.bytes, Ordering::AcqRel);
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::panic)]
mod tests {
    use std::collections::{HashMap, HashSet};

    use super::*;

    /// The API's calls whose request has bytes in it, however deep, by
    /// proto/. Comments there start with `//`.
    fn calls_with_bytes() -> Vec<String> {
        let mut holds: HashMap<String, Vec<String>> = HashMap::new();
        let (mut calls, mut service) = (Vec::new(), String::new());
        // The message each open brace is of; none for a service or an enum.
        let mut within: Vec<String> = Vec::new();
        let dir = concat!(env!("CARGO_MANIFEST_DIR"), "/../../../proto/mimir/v1");
        for file in std::fs::read_dir(dir).unwrap() {
            let text = std::fs::read_to_string(file.unwrap().path()).unwrap();
            let code: Vec<&str> = text
                .lines()
                .map(|l| l.split("//").next().unwrap())
                .collect();
            for part in code.join(" ").split_inclusive([';', '{', '}']) {
                let around = within.last().cloned().unwrap_or_default();
                let cut = |c: char| c.is_whitespace() || "(){}<>;,=".contains(c);
                let words: Vec<&str> = part.split(cut).filter(|w| !w.is_empty()).collect();
                let mut opens = String::new();
                match words.as_slice() {
                    ["message", name, ..] => opens = (*name).to_owned(),
                    ["oneof", ..] => opens = around,
                    ["service", name, ..] => service = (*name).to_owned(),
                    ["rpc", name, "stream", asks, ..] | ["rpc", name, asks, ..] => {
                        calls.push((format!("{service}/{name}"), (*asks).to_owned()));
                    }
                    ["map", _, kind, ..]
                    | ["repeated" | "optional", kind, ..]
                    | [kind, _, _, ..] => {
                        holds.entry(around).or_default().push((*kind).to_owned());
                    }
                    _ => {}
                }
                match part.as_bytes().last() {
                    Some(b'{') => within.push(opens),
                    Some(b'}') => drop(within.pop()),
                    _ => {}
                }
            }
        }
        let mut found: HashSet<String> = HashSet::from(["bytes".to_owned()]);
        while let Some(name) = holds.iter().find_map(|(name, kinds)| {
            let more = !found.contains(name) && kinds.iter().any(|k| found.contains(k));
            more.then(|| name.clone())
        }) {
            found.insert(name);
        }
        calls.retain(|(_, asks)| found.contains(asks));
        let mut names: Vec<String> = calls.into_iter().map(|(call, _)| call).collect();
        names.sort();
        names
    }

    #[test]
    fn every_call_that_can_carry_a_file_is_known() {
        let mut want = calls_with_bytes();
        want.retain(|call| call != "WorkerService/Link");
        assert_eq!(want, CALLS);
        assert!(carries_file("/mimir.v1.DatasetService/CreateDataset"));
        assert!(!carries_file("/mimir.v1.DatasetService/GetDataset"));
        assert!(!carries_file("/mimir.v1.WorkerService/Link"));
        assert!(carries_file("/api/uploads"));
        assert!(carries_file("/api/uploads/u1") && !carries_file("/api/uploadsx"));
        assert!(carries_file("/v1/audio/transcriptions"));
        assert!(carries_file("/api/models/m1/examples"));
        assert!(!carries_file("/api/models/m1/other"));
        assert!(carries_file("/api/solutions/s1/runs"));
        assert!(!carries_file("/api/solutions/s1/runs/r1"));
    }

    const CREATE: &str = "/mimir.v1.DatasetService/CreateDataset";
    const PREDICT: &str = "/mimir.v1.PredictService/Predict";
    const MIB: u64 = 1 << 20;

    #[test]
    fn slots_are_capped_and_given_back() {
        let gate = Gate::new(2);
        let a = gate.take(None).unwrap();
        // The largest there are take no more than one that doesn't say.
        let b = gate.take(Some(900 * MIB)).unwrap();
        assert!(gate.take(None).is_none() && gate.take(Some(17 * MIB)).is_none());
        drop(a);
        let c = gate.take(None).unwrap();
        assert_eq!(gate.taken(), 2 * PLACE);
        drop((b, c));
        assert_eq!(gate.taken(), 0);
        assert_eq!(
            Gate::new(0).room,
            PLACE * u64::try_from(DEFAULT_MAX_UPLOADS).unwrap()
        );
        assert!(Gate::new(usize::MAX).take(None).is_some());
    }

    /// Recordings that wait for hours to be written down don't shut out the
    /// next ones, nor the photos of everybody else.
    #[test]
    fn a_file_counts_by_its_size() {
        let gate = Gate::new(1);
        let admit = |path: &str, size| gate.admit(path, size);
        let recordings: Vec<_> = (0..14)
            .map(|_| admit("/mimir.v1.MediaService/Transcribe", Some(18 * MIB)).unwrap())
            .collect();
        assert_eq!(gate.taken(), 14 * 18);
        let told = admit(CREATE, Some(17 * MIB)).unwrap_err();
        assert_eq!(told.code, "resource_exhausted");
        assert_eq!(admit(CREATE, None).unwrap_err().code, "resource_exhausted");
        // What large ones leave free, and what is kept for the usual ones.
        let photos: Vec<_> = (0..(4 + 64) / 4)
            .map(|_| admit(PREDICT, Some(4 * MIB)).unwrap())
            .collect();
        let told = admit(PREDICT, Some(2 * MIB)).unwrap_err();
        assert_eq!(told.code, "resource_exhausted");
        drop(recordings);
        // Photos beyond what is kept for them are in the way of a large one
        // while they are here.
        assert!(admit(CREATE, None).is_err() == (gate.taken() > KEPT));
        drop(photos);
        assert_eq!(gate.taken(), 0);
        // Those that go to the disk leave memory to the others.
        let disk: Vec<_> = (0..16)
            .map(|_| admit("/api/uploads", None).unwrap())
            .collect();
        assert!(admit("/api/uploads", None).is_err());
        assert!(admit(PREDICT, Some(16 * MIB)).is_ok());
        drop(disk);
        assert_eq!(gate.taken(), 0);
    }

    #[test]
    fn uploads_wait_for_memory() {
        let used = Arc::new(std::sync::atomic::AtomicI64::new(99));
        let read = used.clone();
        let memory = Guard::reading(100, move || read.load(Ordering::SeqCst));
        let gate = Gate::within(1, memory.clone());
        assert_eq!(gate.admit(CREATE, None).unwrap_err().code, "unavailable");
        let slot = gate.admit("/api/uploads", None).unwrap();
        assert_eq!(gate.taken(), PASSING);
        used.store(10, Ordering::SeqCst);
        memory.measure();
        assert!(gate.admit(CREATE, Some(50 * MIB)).is_ok());
        drop(slot);
        used.store(99, Ordering::SeqCst);
        memory.measure();
        let other = "/mimir.v1.PredictService/Chat";
        let told = gate.admit(other, Some(2 * MIB)).unwrap_err();
        assert_eq!(told.code, "unavailable");
    }

    #[test]
    fn small_requests_stop_growing_when_memory_is_critical() {
        let used = Arc::new(std::sync::atomic::AtomicI64::new(10));
        let read = used.clone();
        let memory = Guard::reading(100, move || read.load(Ordering::SeqCst));
        let gate = Gate::within(1, memory.clone());
        let mut some: Vec<_> = (0..40).map(|_| Coming::new(&gate)).collect();
        for one in &mut some {
            assert!(one.grew_to(1000) && one.grew_to(MIB));
        }
        used.store(99, Ordering::SeqCst);
        memory.measure();
        assert!(!some[0].grew_to(MIB + 1));
        some.truncate(20);
        assert!(some[0].grew_to(MIB + 2));
        drop(some);
        assert_eq!(gate.coming.load(Ordering::SeqCst), 0);
    }

    #[test]
    fn patience_grows_with_size() {
        assert_eq!(patience(0), Duration::from_secs(120));
        assert_eq!(patience(256 << 20), Duration::from_secs(120 + 256));
    }
}
