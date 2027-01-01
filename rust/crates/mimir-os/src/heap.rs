// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! What the C library keeps of the memory that the program has freed.
//!
//! On most Linux systems that is glibc. It gives each thread an area of its
//! own to take memory from, and what is freed there stays for that
//! thread's next need. Left to itself, it also learns from every large
//! block that is freed to keep the next one of that size, up to 32 MB, and
//! twice as much at the end of every area. A server that taught, answered
//! and read tables on thirty threads came to hold 220 MB of which it used
//! 40, and it never held less again. To a container's limit and to the
//! guards that watch over it, all of that is memory in use.
//!
//! So [`set_up`] has large blocks go back as soon as they are free, and
//! [`give_back`] sends back the rest when [`Held`] says so. The C libraries
//! of other systems see to it themselves, and nothing is done there.

use std::time::{Duration, Instant};

/// Blocks of this size and more are the system's own again as soon as they
/// are freed. It clears each page that it hands out, so a smaller block is
/// had sooner from what was kept.
#[cfg(all(target_os = "linux", target_env = "gnu"))]
const LARGE: libc::c_int = 1 << 20;

/// Has large blocks go back to the system as soon as they are free. Call
/// it first in `main`, before there are other threads.
///
/// Whoever sets glibc up through the environment (`MALLOC_ARENA_MAX`,
/// `GLIBC_TUNABLES` and so on) knows better, and it is left as they want it.
pub fn set_up() {
    #[cfg(all(target_os = "linux", target_env = "gnu"))]
    {
        let named = |name: &std::ffi::OsStr| {
            let name = name.as_encoded_bytes();
            name.starts_with(b"MALLOC_") || name == b"GLIBC_TUNABLES"
        };
        if std::env::vars_os().any(|(name, _)| named(&name)) {
            return;
        }
        for setting in [libc::M_MMAP_THRESHOLD, libc::M_TRIM_THRESHOLD] {
            // SAFETY: it stores a number in the library's settings and
            // touches no memory of the program's.
            #[allow(unsafe_code)]
            unsafe {
                libc::mallopt(setting, LARGE)
            };
        }
    }
}

/// Gives what is kept of the freed memory back to the system, and says how
/// long that took: a few milliseconds, a hundred when there is a lot. A
/// thread that needs memory from an area waits until that one is done, so
/// it is nothing for a core.
pub fn give_back() -> Duration {
    let start = Instant::now();
    // SAFETY: it hands back pages that hold nothing in use, under the locks
    // that the library allocates under.
    #[cfg(all(target_os = "linux", target_env = "gnu"))]
    #[allow(unsafe_code)]
    unsafe {
        libc::malloc_trim(0)
    };
    start.elapsed()
}

/// How much more than it once did the program holds before what is kept is
/// given back.
const GROWN: i64 = 16 << 20;

/// How long to wait before it is done again.
struct Wait {
    least: Duration,
    /// As many times as long as the last one took, so that it never costs
    /// more than this part of one processor's time.
    times: u32,
}

const USUAL: Wait = Wait {
    least: Duration::from_secs(20),
    times: 1000,
};

/// The wait while memory is short.
const SHORT: Wait = Wait {
    least: Duration::from_secs(5),
    times: 100,
};

/// The wait when the program holds no more than it did: what was in use
/// then may be free by now.
const ANYWAY: Wait = Wait {
    least: Duration::from_secs(300),
    times: 10_000,
};

/// What the program has held since memory was last given back.
#[derive(Debug, Default)]
pub struct Held {
    least: Option<i64>,
    last: Option<Instant>,
    took: Duration,
}

impl Held {
    /// Whether to give memory back now that the program holds `used` bytes,
    /// where from `short` on memory is running low: before that is said,
    /// what isn't in use is to be gone. Whoever does so says with
    /// [`Held::gave_back`] how long it took.
    pub fn calls_for_it(&mut self, used: i64, short: i64, now: Instant) -> bool {
        let least = self.least.map_or(used, |least| least.min(used));
        self.least = Some(least);
        let since = now.saturating_duration_since(*self.last.get_or_insert(now));
        let waited = |w: Wait| since >= w.least.max(self.took.saturating_mul(w.times));
        let due = (used >= short && waited(SHORT))
            || (used.saturating_sub(least) >= GROWN && waited(USUAL))
            || waited(ANYWAY);
        if due {
            (self.least, self.last) = (None, Some(now));
        }
        due
    }

    pub fn gave_back(&mut self, took: Duration) {
        self.took = took;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const MIB: i64 = 1 << 20;

    /// Memory as it is measured, in MiB, 800 of which are too much.
    struct Measured(Held, Instant);

    impl Measured {
        fn at(&mut self, seconds: u64, used: i64) -> bool {
            let now = self.1 + Duration::from_secs(seconds);
            self.0.calls_for_it(used * MIB, 800 * MIB, now)
        }
    }

    #[test]
    fn memory_is_given_back_after_growing_and_before_it_is_short() {
        let mut m = Measured(Held::default(), Instant::now());
        assert!(!m.at(0, 100) && !m.at(19, 130) && m.at(20, 130));
        // Now from what is left. It fell by itself, so what it grows by
        // counts from there.
        assert!(!m.at(21, 110) && !m.at(30, 90) && !m.at(41, 105) && m.at(42, 106));
        // Once most of it is in use, that is no reason to try again soon,
        // but it may be free later.
        assert!(!m.at(43, 104) && !m.at(100, 119) && !m.at(341, 119) && m.at(342, 119));
        // Short of memory, it is tried again every few seconds.
        assert!(!m.at(343, 700) && !m.at(346, 800) && m.at(347, 800));
        assert!(!m.at(351, 900) && m.at(352, 900));
    }

    #[test]
    fn it_takes_a_small_part_of_a_processors_time() {
        let mut m = Measured(Held::default(), Instant::now());
        assert!(!m.at(0, 100) && m.at(20, 200));
        m.0.gave_back(Duration::from_millis(100));
        assert!(!m.at(21, 100) && !m.at(119, 200) && m.at(120, 200));
        assert!(!m.at(121, 900) && !m.at(129, 900) && m.at(130, 900));
        assert!(!m.at(131, 100) && !m.at(1129, 100) && m.at(1130, 100));
    }

    /// Blocks that lie between others in use, which glibc keeps when they
    /// are freed.
    #[cfg(all(target_os = "linux", target_env = "gnu"))]
    #[test]
    #[allow(clippy::unwrap_used)]
    fn what_is_freed_goes_back() {
        fn own() -> i64 {
            let status = std::fs::read_to_string("/proc/self/status").unwrap();
            let line = status.lines().find_map(|l| l.strip_prefix("RssAnon:"));
            let kb = line.unwrap().trim().trim_end_matches("kB").trim();
            kb.parse::<i64>().unwrap() * 1024
        }
        set_up();
        let mut blocks: Vec<Option<Vec<u8>>> = (0..4096)
            .map(|i| Some(vec![1; if i % 2 == 0 { 64 << 10 } else { 64 }]))
            .collect();
        let full = own();
        for block in blocks.iter_mut().step_by(2) {
            *block = None;
        }
        give_back();
        let left = own();
        assert!(full - left > 100 * MIB, "{full} {left}");
        drop(blocks);
    }
}
