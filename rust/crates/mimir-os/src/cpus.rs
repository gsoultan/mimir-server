// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! How many CPUs there are, which of them a thread runs on, and how many
//! threads compute one thing.
//!
//! kinetio ties the thread of each core to one CPU. On Linux a thread
//! starts out tied as the one that started it is, though, so models that a
//! core has taught or asked would have one CPU between them however many
//! there are, and take it from the core that answers there. What a core has
//! done elsewhere goes through [`aside`], and a thread that a core starts
//! calls [`roam`] first.
//!
//! Models compute on a pool of threads, one for each CPU ([`start_pool`]).
//! Several threads are done sooner than one only when they have CPUs to run
//! on: a loop that is split waits for the last of them, and in a server
//! that is busy that one waits for a CPU. So what is short is computed on
//! one thread, and what is long shares the CPUs with all else that is
//! ([`compute`], [`share`]).

use std::cell::Cell;
use std::io;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::OnceLock;
use std::time::{Duration, Instant};

use looma::{BuildError, ThreadPoolBuilder};

/// What one thread computes in less is not split: on 2 CPUs, a server that
/// split answers of 20 microseconds gave half as many.
const WORTH_SPLITTING: Duration = Duration::from_millis(2);

/// How many CPUs the program may use. The standard library says one on a
/// core: the one the core is tied to.
pub fn count() -> usize {
    static COUNT: OnceLock<usize> = OnceLock::new();
    *COUNT.get_or_init(|| {
        let asked = std::thread::Builder::new().spawn(|| {
            roam();
            here()
        });
        // Without a thread to ask, what this one may use.
        let told = asked.ok().and_then(|thread| thread.join().ok());
        told.unwrap_or_else(here)
    })
}

/// How many CPUs this thread may run on.
#[allow(clippy::disallowed_methods)]
fn here() -> usize {
    std::thread::available_parallelism().map_or(1, usize::from)
}

/// Lets this thread, and those it starts, run on any CPU the program may
/// use. It costs nothing the next time, and a core never calls it.
pub fn roam() {
    thread_local!(static ROAMS: Cell<bool> = const { Cell::new(false) });
    if ROAMS.replace(true) {
        return;
    }
    #[cfg(any(target_os = "linux", target_os = "android"))]
    {
        use rustix::{process, thread};
        // The program's first thread is never tied.
        if let Ok(all) = thread::sched_getaffinity(Some(process::getpid())) {
            let _ = thread::sched_setaffinity(None, &all);
        }
    }
}

/// Does `work` on a thread that may block, on any CPU, so that the core
/// goes on answering.
#[allow(clippy::disallowed_methods)]
pub fn aside<T: Send + 'static>(
    work: impl FnOnce() -> T + Send + 'static,
) -> kinetio::BlockingHandle<T> {
    kinetio::spawn_blocking(move || {
        roam();
        work()
    })
}

/// Starts the threads that models compute on. The first to need them would
/// start them otherwise, and they would stay with a core that did.
///
/// One that waits for the others sleeps soon, and never just lets other
/// threads go first. Linux takes a whole turn from a thread for that, 3
/// milliseconds each time, so beside many predictions an epoch of a small
/// table took 6 seconds where it now takes half a one.
pub fn start_pool() -> io::Result<()> {
    match ThreadPoolBuilder::new().yield_iterations(0).build_global() {
        Err(BuildError::Spawn(e)) => Err(e),
        // Started already, as by loading a model.
        Ok(()) | Err(_) => Ok(()),
    }
}

/// How many share the CPUs now.
static SHARING: AtomicUsize = AtomicUsize::new(0);

/// One of those that share the CPUs.
struct Sharing(usize);

impl Sharing {
    fn new() -> Sharing {
        Sharing(SHARING.fetch_add(1, Ordering::Relaxed) + 1)
    }

    /// How many threads it may use.
    fn threads(&self) -> usize {
        (count() / self.0).max(1)
    }
}

impl Drop for Sharing {
    fn drop(&mut self) {
        SHARING.fetch_sub(1, Ordering::Relaxed);
    }
}

/// Computes `work` on its share of the CPUs. One alone is fastest on all of
/// them, but several that each use all wait for one another: four chats at
/// once then wrote less in all than one.
pub fn share<T>(work: impl FnOnce() -> T) -> T {
    let mine = Sharing::new();
    looma::with_max_threads(mine.threads(), work)
}

/// Computes `work` on this thread alone, or on its share of the CPUs when
/// it took one thread long `before`, and says about how long that is now.
/// Nothing is known of what took no time, so it is computed alone.
pub fn compute<T>(before: Duration, work: impl FnOnce() -> T) -> (T, Duration) {
    let mine = (before >= WORTH_SPLITTING).then(Sharing::new);
    let threads = mine.as_ref().map_or(1, Sharing::threads);
    let start = Instant::now();
    let made = looma::with_max_threads(threads, work);
    // At most this: several threads never save more than their number.
    let alone = start.elapsed() * u32::try_from(threads).unwrap_or(u32::MAX);
    (made, alone)
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    #[cfg(target_os = "linux")]
    #[test]
    fn only_the_core_stays_on_its_cpu() {
        let all = here();
        let seen = kinetio::Builder::new()
            .workers(1)
            .run(|_| async {
                let tied = std::thread::spawn(here).join().unwrap();
                let roams = std::thread::spawn(|| {
                    roam();
                    std::thread::spawn(here).join().unwrap()
                });
                let elsewhere = (aside(here).await, roams.join().unwrap());
                (tied, elsewhere, count(), here())
            })
            .unwrap();
        assert_eq!(seen, [(1, (all, all), all, 1)]);
    }

    /// How many threads a loop is split over here.
    fn split() -> usize {
        let seen = std::sync::Mutex::new(std::collections::HashSet::new());
        let late = Duration::from_millis(5);
        looma::for_each_index(0..64, |_| {
            std::thread::sleep(late);
            seen.lock().unwrap().insert(std::thread::current().id());
        });
        let n = seen.lock().unwrap().len();
        n
    }

    #[test]
    fn only_what_is_long_is_split() {
        let long = Duration::from_secs(1);
        start_pool().unwrap();
        start_pool().unwrap();
        assert_eq!(compute(Duration::ZERO, split).0, 1);
        assert_eq!(compute(Duration::from_micros(500), split).0, 1);
        let (threads, alone) = compute(long, split);
        assert_eq!(threads, count());
        assert!(alone >= Duration::from_millis(5 * 64), "{alone:?}");
        // Two at once have half each, and all are free again after them.
        let (first, second) = share(|| (split(), compute(long, split).0));
        assert_eq!((first, second), (count(), (count() / 2).max(1)));
        assert_eq!(share(split), count());
    }
}
