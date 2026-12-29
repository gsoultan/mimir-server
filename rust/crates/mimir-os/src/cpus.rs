// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! How many CPUs there are, and which of them a thread may run on.
//!
//! kinetio ties the thread of each core to one CPU, which is much of why a
//! core answers fast. On Linux a thread starts out tied as the one that
//! started it is, though, so models that a core has taught or asked would
//! have one CPU between them however many there are, and take it from the
//! core that answers there. What a core has done elsewhere goes through
//! [`aside`], and a thread that a core starts calls [`roam`] first.

use std::cell::Cell;
use std::io;
use std::sync::OnceLock;

use looma::{BuildError, ThreadPoolBuilder};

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

/// Starts the threads that models compute on. The first to need them would
/// start them otherwise, and they would stay with a core that did.
pub fn compute() -> io::Result<()> {
    match ThreadPoolBuilder::new().build_global() {
        Err(BuildError::Spawn(e)) => Err(e),
        // Started already, as by loading a model.
        Ok(()) | Err(_) => Ok(()),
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

#[cfg(all(test, target_os = "linux"))]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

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
}
