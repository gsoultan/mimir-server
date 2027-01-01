// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! Keeps the process inside a memory budget, so it slows down and sheds work
//! as memory runs short instead of being killed for running out.
//!
//! A [`Guard`] knows the budget, from a setting, `$GOMEMLIMIT`, the
//! container's memory limit or the machine's memory. It watches how much
//! of it is in use and reports a [`Level`]. Callers ask the level before
//! taking on memory-hungry work and are told when it changes, to drop what
//! they can spare. What counts is the memory the process holds for itself
//! (`RssAnon`): mapped model files and the page cache are not in it.

use std::fmt;
use std::sync::atomic::{AtomicI32, AtomicI64, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use mimir_os::{cpus, heap, memory};

use crate::log;

/// How tight memory is.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Level {
    /// Room for anything.
    Ok,
    /// Memory is getting short: new training waits, and caches give back
    /// what they can.
    High,
    /// The budget is nearly spent: only work already in memory is done.
    Critical,
}

impl Level {
    fn from_code(n: i32) -> Level {
        match n {
            1 => Level::High,
            2 => Level::Critical,
            _ => Level::Ok,
        }
    }

    /// 0, 1 or 2, as `/metrics` reports it.
    pub fn code(self) -> i32 {
        match self {
            Level::Ok => 0,
            Level::High => 1,
            Level::Critical => 2,
        }
    }
}

impl fmt::Display for Level {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Level::Ok => "ok",
            Level::High => "high",
            Level::Critical => "critical",
        })
    }
}

/// Where the levels start, as shares of the budget.
pub const HIGH_AT: f64 = 0.80;
pub const CRITICAL_AT: f64 = 0.92;
/// The share of the container's or machine's memory taken as the budget
/// when none is set.
pub const SHARE: f64 = 0.85;
/// How often memory is measured.
pub const EVERY: Duration = Duration::from_millis(250);
/// How far under a level's threshold use must fall before the level is
/// left, so it doesn't flap at the edge.
const HYSTERESIS: f64 = 0.05;

type Watcher = Box<dyn Fn(Level) + Send + Sync>;
type Giver = Box<dyn Fn(u64) + Send + Sync>;
type Read = Box<dyn Fn() -> i64 + Send + Sync>;

struct State {
    limit: i64,
    name: String,
    read: Read,
    level: AtomicI32,
    /// Counts level changes, so a timer can tell whether the stretch it
    /// was started in has ended.
    changes: AtomicI64,
    used: AtomicI64,
    peak: AtomicI64,
    watchers: Mutex<Vec<Watcher>>,
    givers: Mutex<Vec<Giver>>,
}

/// Watches memory against a budget. One that is off always says there is
/// room. Clones share what they know, across cores.
#[derive(Clone, Default)]
pub struct Guard(Option<Arc<State>>);

impl fmt::Debug for Guard {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Guard")
            .field("limit", &self.limit())
            .field("level", &self.level())
            .finish()
    }
}

impl Guard {
    /// Makes this guard's budget the one of the whole process ([`budget`]).
    #[must_use]
    pub fn rules(self) -> Guard {
        BUDGET.store(self.limit(), Ordering::Relaxed);
        self
    }

    /// A guard that is off.
    pub fn off() -> Guard {
        Guard::default()
    }

    /// A guard over the memory this process holds. `limit` is the budget
    /// in bytes: 0 finds one, below 0 turns the guard off. `name` says
    /// whose memory this is in the log.
    pub fn new(limit: i64, name: &str) -> Guard {
        if limit >= 0 && in_use() == 0 {
            // Nothing to hold a budget against: only Linux says.
            if limit > 0 {
                log::warn(
                    "memory: this system doesn't say how much the process holds, so the limit does nothing",
                    &[("who", name.into())],
                );
            }
            return Guard::off();
        }
        let (limit, from) = match limit {
            0 => detect(&Found::here()),
            set => (set, "setting"),
        };
        if limit <= 0 {
            if from != "setting" {
                log::warn(
                    "memory: no budget found; set -memory-limit to keep this process within one",
                    &[("who", name.into())],
                );
            }
            return Guard::off();
        }
        log::info(
            "memory: budget set",
            &[
                ("who", name.into()),
                ("limit_bytes", limit.into()),
                ("limit", format_bytes(limit).into()),
                ("from", from.into()),
                ("high_at", format_bytes(share_of(limit, HIGH_AT)).into()),
                (
                    "critical_at",
                    format_bytes(share_of(limit, CRITICAL_AT)).into(),
                ),
            ],
        );
        let guard = Guard::with_reader(limit, name, Box::new(in_use));
        guard.measure();
        guard
    }

    fn with_reader(limit: i64, name: &str, read: Read) -> Guard {
        Guard(Some(Arc::new(State {
            limit,
            name: name.to_owned(),
            read,
            level: AtomicI32::new(0),
            changes: AtomicI64::new(0),
            used: AtomicI64::new(0),
            peak: AtomicI64::new(0),
            watchers: Mutex::default(),
            givers: Mutex::default(),
        })))
    }

    /// A guard over what `read` says is in use, measured once.
    #[cfg(test)]
    pub(crate) fn reading(limit: i64, read: impl Fn() -> i64 + Send + Sync + 'static) -> Guard {
        let guard = Guard::with_reader(limit, "test", Box::new(read));
        guard.measure();
        guard
    }

    /// Measures memory every [`EVERY`] for as long as the future is
    /// polled. Reading takes microseconds, so it stays on its core. What
    /// has been freed and kept is given back first when it is time, so
    /// that memory in use is what a level is for.
    pub async fn run(&self) {
        let Some(state) = &self.0 else { return };
        let short = share_of(state.limit, HIGH_AT);
        let mut held = heap::Held::default();
        let mut every = kinetio::time::interval(EVERY);
        loop {
            every.tick().await;
            let mut used = (state.read)();
            if held.calls_for_it(used, short, Instant::now()) {
                held.gave_back(cpus::aside(heap::give_back).await);
                used = (state.read)();
            }
            self.measured(used);
        }
    }

    /// Reads memory now, updates the level and tells the watchers when it
    /// changed.
    pub fn measure(&self) -> Level {
        match &self.0 {
            Some(state) => self.measured((state.read)()),
            None => Level::Ok,
        }
    }

    fn measured(&self, used: i64) -> Level {
        let Some(state) = &self.0 else {
            return Level::Ok;
        };
        state.used.store(used, Ordering::Relaxed);
        state.peak.fetch_max(used, Ordering::Relaxed);
        let old = state.level.load(Ordering::SeqCst);
        let next = level_for(used, state.limit, Level::from_code(old));
        if next.code() == old
            || state
                .level
                .compare_exchange(old, next.code(), Ordering::SeqCst, Ordering::SeqCst)
                .is_err()
        {
            return self.level();
        }
        state.changes.fetch_add(1, Ordering::SeqCst);
        let old = Level::from_code(old);
        let fields = [
            ("who", state.name.as_str().into()),
            ("from", old.to_string().into()),
            ("to", next.to_string().into()),
            ("used", format_bytes(used).into()),
            ("limit", format_bytes(state.limit).into()),
            ("used_bytes", used.into()),
        ];
        if next > old {
            log::warn(
                "memory: running low; shedding caches and holding back training",
                &fields,
            );
        } else {
            log::info("memory: easing", &fields);
        }
        let watchers = state
            .watchers
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        for watcher in watchers.iter() {
            watcher(next);
        }
        next
    }

    /// Calls `f` with the new level whenever it changes, on the core that
    /// measured. `f` must not wait, nor add a watcher.
    pub fn watch(&self, f: impl Fn(Level) + Send + Sync + 'static) {
        if let Some(state) = &self.0 {
            state
                .watchers
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .push(Box::new(f));
        }
    }

    /// Calls `f` with how many bytes are missing whenever something finds no
    /// room for itself ([`Guard::lacks`]), however much is left of the
    /// budget. `f` must not wait, nor add another.
    pub fn on_lack(&self, f: impl Fn(u64) + Send + Sync + 'static) {
        if let Some(state) = &self.0 {
            let mut givers = state.givers.lock().unwrap_or_else(PoisonError::into_inner);
            givers.push(Box::new(f));
        }
    }

    /// Says that so many bytes are missing for something that waits. Whoever
    /// keeps anything for later may let go of it, soon after this returns.
    pub fn lacks(&self, bytes: u64) {
        if let Some(state) = &self.0 {
            let givers = state.givers.lock().unwrap_or_else(PoisonError::into_inner);
            givers.iter().for_each(|f| f(bytes));
        }
    }

    /// Waits until memory has been critical for `grace` without easing:
    /// the last resort after everything else has been shed. Each call
    /// answers for one such stretch.
    pub async fn stays_critical(&self, grace: Duration) {
        let Some(state) = &self.0 else {
            return std::future::pending().await;
        };
        loop {
            while self.level() != Level::Critical {
                kinetio::time::sleep(EVERY.min(grace)).await;
            }
            let stretch = state.changes.load(Ordering::SeqCst);
            kinetio::time::sleep(grace).await;
            if state.changes.load(Ordering::SeqCst) == stretch && self.level() == Level::Critical {
                return;
            }
        }
    }

    /// The level last measured.
    pub fn level(&self) -> Level {
        self.0.as_ref().map_or(Level::Ok, |s| {
            Level::from_code(s.level.load(Ordering::SeqCst))
        })
    }

    /// The budget in bytes, 0 when the guard is off.
    pub fn limit(&self) -> i64 {
        self.0.as_ref().map_or(0, |s| s.limit)
    }

    /// The bytes in use when last measured.
    pub fn used(&self) -> i64 {
        self.0
            .as_ref()
            .map_or(0, |s| s.used.load(Ordering::Relaxed))
    }

    /// The most bytes measured in use so far.
    pub fn peak(&self) -> i64 {
        self.0
            .as_ref()
            .map_or(0, |s| s.peak.load(Ordering::Relaxed))
    }

    /// The bytes left before the high level, 0 when it is reached;
    /// `i64::MAX` when the guard is off.
    pub fn free(&self) -> i64 {
        self.0.as_ref().map_or(i64::MAX, |s| {
            share_of(s.limit, HIGH_AT)
                .saturating_sub(s.used.load(Ordering::Relaxed))
                .max(0)
        })
    }

    /// Whether work that needs about `need` more bytes can start now. Give
    /// 0 when it isn't known.
    pub fn admit(&self, need: i64) -> bool {
        self.level() == Level::Ok && need <= self.free()
    }

    /// An error when the level is at least `level`, for work that
    /// shouldn't start then.
    pub fn check(&self, level: Level) -> Result<(), LowMemory> {
        if self.0.is_none() || self.level() < level {
            return Ok(());
        }
        Err(LowMemory {
            used: self.used(),
            limit: self.limit(),
        })
    }

    /// The line `/readyz` adds while memory is short.
    pub fn ready_line(&self) -> Option<String> {
        let level = self.level();
        (level != Level::Ok).then(|| {
            format!(
                "memory: {level} ({} of {})\n",
                format_bytes(self.used()),
                format_bytes(self.limit())
            )
        })
    }
}

/// Work refused to keep the process within its memory budget. The same
/// work can run once memory is free again.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LowMemory {
    used: i64,
    limit: i64,
}

impl fmt::Display for LowMemory {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "memory is running low ({} of {} in use)",
            format_bytes(self.used),
            format_bytes(self.limit)
        )
    }
}

impl std::error::Error for LowMemory {}

/// The level at `used` bytes, coming from `old`: a level is entered at its
/// threshold and left a little under it.
#[allow(clippy::cast_precision_loss)] // a share needs no exact bytes
fn level_for(used: i64, limit: i64, old: Level) -> Level {
    let share = used as f64 / limit as f64;
    let mut critical = CRITICAL_AT;
    let mut high = HIGH_AT;
    if old == Level::Critical {
        critical -= HYSTERESIS;
    }
    if old >= Level::High {
        high -= HYSTERESIS;
    }
    if share >= critical {
        Level::Critical
    } else if share >= high {
        Level::High
    } else {
        Level::Ok
    }
}

/// `share` of `n` bytes.
#[allow(clippy::cast_precision_loss, clippy::cast_possible_truncation)]
pub(crate) fn share_of(n: i64, share: f64) -> i64 {
    // `as` saturates, so no size overflows.
    (n as f64 * share) as i64
}

/// The memory the process holds for itself, 0 where it can't be read.
pub fn in_use() -> i64 {
    std::fs::read_to_string("/proc/self/status")
        .ok()
        .and_then(|s| kilobytes(&s, "RssAnon:"))
        .unwrap_or(0)
}

/// The bytes a `Name:   123 kB` line gives.
fn kilobytes(text: &str, name: &str) -> Option<i64> {
    text.lines()
        .find_map(|l| l.strip_prefix(name))?
        .trim()
        .trim_end_matches("kB")
        .trim()
        .parse::<i64>()
        .ok()?
        .checked_mul(1024)
}

/// What a budget is taken from when nobody gives one.
struct Found {
    gomemlimit: Option<String>,
    /// What this process's container or service allows, 0 for all.
    limit: i64,
    /// The machine's memory, 0 where it can't be read.
    machine: i64,
}

impl Found {
    fn here() -> Found {
        Found {
            gomemlimit: std::env::var("GOMEMLIMIT").ok(),
            limit: memory::limit(),
            machine: memory::machine(),
        }
    }
}

/// Finds a budget and says where it came from; 0 when there is none.
fn detect(found: &Found) -> (i64, &'static str) {
    if let Some(limit) = found.gomemlimit.as_deref().and_then(go_limit) {
        return (limit, "$GOMEMLIMIT");
    }
    match (found.limit, found.machine) {
        (0, 0) => (0, ""),
        (0, n) => (share_of(n, SHARE), "machine memory"),
        (n, _) => (share_of(n, SHARE), "container limit"),
    }
}

/// The budget this process keeps to, 0 until [`Guard::rules`] says one.
static BUDGET: AtomicI64 = AtomicI64::new(0);

/// The memory this process has for all it does, for those that plan how
/// much to read and don't watch how much is in use: the budget it keeps
/// to, else the one there is to be found; 0 without either.
pub fn budget() -> i64 {
    match BUDGET.load(Ordering::Relaxed) {
        0 => detect(&Found::here()).0,
        set => set,
    }
}

/// `$GOMEMLIMIT` as Go's runtime reads it: bytes, or with B, KiB, MiB, GiB
/// or TiB.
fn go_limit(v: &str) -> Option<i64> {
    let units = [
        ("KiB", 1i64 << 10),
        ("MiB", 1 << 20),
        ("GiB", 1 << 30),
        ("TiB", 1 << 40),
        ("B", 1),
        ("", 1),
    ];
    let (digits, unit) = units
        .iter()
        .find_map(|(suffix, unit)| Some((v.strip_suffix(suffix)?, unit)))?;
    let n = digits.parse::<i64>().ok()?.checked_mul(*unit)?;
    (n > 0).then_some(n)
}

/// A budget as typed on a command line: bytes with an optional unit
/// (512MiB, 4GB, 6g), a share of the container's or machine's memory
/// (75%), or "off", which is -1. "" is 0: find it.
pub fn parse(s: &str) -> Result<i64, String> {
    parse_in(s, memory::total)
}

/// `total` is the memory that a share is of.
fn parse_in(s: &str, total: fn() -> i64) -> Result<i64, String> {
    const UNITS: [(&str, f64); 13] = [
        ("kib", 1024.0),
        ("mib", 1_048_576.0),
        ("gib", 1_073_741_824.0),
        ("tib", 1_099_511_627_776.0),
        ("kb", 1e3),
        ("mb", 1e6),
        ("gb", 1e9),
        ("tb", 1e12),
        ("k", 1024.0),
        ("m", 1_048_576.0),
        ("g", 1_073_741_824.0),
        ("t", 1_099_511_627_776.0),
        ("b", 1.0),
    ];
    let s = s.to_lowercase();
    let s = s.trim();
    match s {
        "" | "auto" => return Ok(0),
        "off" | "none" | "-1" => return Ok(-1),
        _ => {}
    }
    if let Some(share) = s.strip_suffix('%') {
        let share = share.trim().parse::<f64>().unwrap_or(0.0);
        if !(share > 0.0 && share <= 100.0) {
            return Err(format!(
                "memory limit {s:?}: want a share between 0% and 100%"
            ));
        }
        let total = total();
        if total <= 0 {
            return Err(format!("memory limit {s:?}: this machine's memory can't be read; give it in bytes, such as 4GiB"));
        }
        return Ok(share_of(total, share / 100.0));
    }
    let (number, unit) = UNITS
        .iter()
        .find_map(|(suffix, unit)| Some((s.strip_suffix(suffix)?.trim(), *unit)))
        .unwrap_or((s, 1.0));
    let size = number.parse::<f64>().unwrap_or(0.0);
    if !(size > 0.0 && size.is_finite()) {
        return Err(
            "memory limit: want a size such as 4GiB or 512MiB, a share such as 75%, or off".into(),
        );
    }
    #[allow(clippy::cast_possible_truncation)] // saturates
    let bytes = (size * unit) as i64;
    if bytes < 64 << 20 {
        return Err(format!(
            "memory limit {} is under 64 MiB, too little to run in",
            format_bytes(bytes)
        ));
    }
    Ok(bytes)
}

/// `n` bytes for people, such as 1.5 GiB.
#[allow(clippy::cast_precision_loss)]
pub fn format_bytes(n: i64) -> String {
    if n < 1024 {
        return format!("{n} B");
    }
    let mut size = n as f64 / 1024.0;
    let mut whole = n / 1024;
    let mut units = "KMGTPE".chars();
    let mut unit = units.next().unwrap_or('K');
    while whole >= 1024 {
        whole /= 1024;
        size /= 1024.0;
        unit = units.next().unwrap_or('E');
    }
    format!("{size:.1} {unit}iB")
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::indexing_slicing)]
mod tests {
    use super::*;

    fn fake(limit: i64) -> (Guard, Arc<AtomicI64>) {
        let mem = Arc::new(AtomicI64::new(0));
        let read = mem.clone();
        let guard = Guard::with_reader(
            limit,
            "test",
            Box::new(move || read.load(Ordering::Relaxed)),
        );
        (guard, mem)
    }

    /// The level climbs at each threshold, falls a little under it, and
    /// every change reaches the watchers once.
    #[test]
    fn levels() {
        let (g, mem) = fake(1000);
        let seen = Arc::new(Mutex::new(Vec::new()));
        let to = seen.clone();
        g.watch(move |l| to.lock().unwrap().push(l));
        for (used, want) in [
            (100, Level::Ok),
            (799, Level::Ok),
            (800, Level::High),
            (760, Level::High), // under it, but not by the hysteresis yet
            (749, Level::Ok),
            (920, Level::Critical),
            (880, Level::Critical),
            (869, Level::High),
            (10, Level::Ok),
        ] {
            mem.store(used, Ordering::Relaxed);
            assert_eq!(g.measure(), want, "at {used}");
        }
        assert_eq!(
            *seen.lock().unwrap(),
            [
                Level::High,
                Level::Ok,
                Level::Critical,
                Level::High,
                Level::Ok
            ]
        );
        assert_eq!(g.peak(), 920);
    }

    #[test]
    fn admit_and_check() {
        let (g, mem) = fake(1000);
        mem.store(500, Ordering::Relaxed);
        g.measure();
        assert!(g.admit(0) && g.admit(300) && !g.admit(301));
        assert!(g.check(Level::High).is_ok());
        assert_eq!(g.ready_line(), None);
        mem.store(950, Ordering::Relaxed);
        g.measure();
        assert!(!g.admit(0));
        assert_eq!(
            g.check(Level::Critical).unwrap_err().to_string(),
            "memory is running low (950 B of 1000 B in use)"
        );
        assert_eq!(
            g.ready_line().unwrap(),
            "memory: critical (950 B of 1000 B)\n"
        );
        // One that is off allows everything.
        let off = Guard::off();
        assert!(off.admit(1 << 60) && off.check(Level::Critical).is_ok());
        assert_eq!((off.level(), off.limit()), (Level::Ok, 0));
        off.watch(|_| {});
        off.measure();
        assert!(Guard::new(-1, "test").0.is_none());
    }

    /// Real memory: holding more than the budget makes the level critical.
    #[test]
    #[cfg(target_os = "linux")]
    fn real_memory() {
        let base = in_use();
        assert!(base > 0);
        let g = Guard::with_reader(base + (128 << 20), "test", Box::new(in_use));
        assert_eq!(g.measure(), Level::Ok);
        let ballast = vec![1u8; 192 << 20];
        assert_eq!(g.measure(), Level::Critical);
        assert_eq!(
            ballast
                .iter()
                .step_by(4096)
                .map(|b| u64::from(*b))
                .sum::<u64>(),
            192 << 8
        );
        drop(ballast);
        assert_eq!(g.measure(), Level::Ok);
    }

    #[test]
    fn budgets_as_typed() {
        for (text, want) in [
            ("", 0),
            ("auto", 0),
            ("off", -1),
            ("4GiB", 4 << 30),
            ("4g", 4 << 30),
            ("512MiB", 512 << 20),
            ("2GB", 2_000_000_000),
            ("1.5GiB", 3 << 29),
        ] {
            assert_eq!(parse(text), Ok(want), "{text}");
        }
        for bad in ["lots", "-3GiB", "1MiB", "150%", "0%", "nan", "infGiB"] {
            assert!(parse(bad).is_err(), "{bad}");
        }
    }

    /// The budget comes from the container's limit when there is one, else
    /// from the machine's memory, and a share is of whichever it is.
    #[test]
    fn finds_a_budget() {
        let mut found = Found {
            gomemlimit: None,
            limit: 0,
            machine: 16 << 30,
        };
        assert_eq!(
            detect(&found),
            (share_of(16 << 30, SHARE), "machine memory")
        );
        found.limit = 4 << 30;
        assert_eq!(
            detect(&found),
            (share_of(4 << 30, SHARE), "container limit")
        );
        assert_eq!(parse_in("50%", || 4 << 30), Ok(2 << 30));
        assert!(parse_in("50%", || 0).is_err());
        found.gomemlimit = Some("3GiB".into());
        assert_eq!(detect(&found), (3 << 30, "$GOMEMLIMIT"));
        found.gomemlimit = Some("off".into());
        assert_eq!(detect(&found).1, "container limit");
        found.gomemlimit = None;
        (found.limit, found.machine) = (0, 0);
        assert_eq!(detect(&found), (0, ""));
    }

    #[test]
    fn sizes_for_people() {
        for (n, want) in [(512, "512 B"), (1536, "1.5 KiB"), (3 << 30, "3.0 GiB")] {
            assert_eq!(format_bytes(n), want);
        }
    }

    /// Answers only for a stretch of critical memory that lasts the grace.
    #[test]
    fn stays_critical_needs_the_whole_grace() {
        kinetio::block_on(async {
            let (g, mem) = fake(1000);
            let grace = Duration::from_millis(100);
            let waiting = g.clone();
            let fired = std::rc::Rc::new(std::cell::Cell::new(false));
            let set = fired.clone();
            let task = kinetio::spawn(async move {
                waiting.stays_critical(grace).await;
                set.set(true);
            });
            let step = |n| {
                mem.store(n, Ordering::Relaxed);
                g.measure();
            };
            step(950);
            kinetio::time::sleep(Duration::from_millis(30)).await;
            step(100);
            kinetio::time::sleep(Duration::from_millis(300)).await;
            assert!(!fired.get());
            step(950);
            kinetio::time::sleep(Duration::from_millis(400)).await;
            assert!(fired.get());
            drop(task);
        });
    }
}
