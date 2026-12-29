// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! Being told to stop: Ctrl-C, or SIGTERM from a service manager. On
//! Windows it is Ctrl-C and Ctrl-Break. Closing the console window, signing
//! out and shutting down say so too, but Windows then ends the program
//! before it can finish anything.

use std::io;

pub use system::{block, Asked};

#[cfg(unix)]
mod system {
    use super::io;
    use kinetio::signal::{self, Signal, Signals};

    const STOP: [Signal; 2] = [Signal::Interrupt, Signal::Terminate];

    /// Keeps what tells a program to stop from ending it, for [`Asked`] to
    /// hear. Called before any other thread starts, so that every one of
    /// them leaves it alone.
    pub fn block() -> io::Result<()> {
        signal::block(&STOP)
    }

    /// Hears that the program is told to stop.
    #[derive(Debug)]
    pub struct Asked(Signals);

    impl Asked {
        /// Listens on this core; what was said since [`block`] counts.
        pub fn new() -> io::Result<Asked> {
            Signals::new(&STOP).map(Asked)
        }

        /// Waits until the program is told to stop, once more each time.
        pub async fn again(&mut self) -> io::Result<()> {
            self.0.recv().await.map(drop)
        }
    }
}

#[cfg(windows)]
mod system {
    use super::io;
    use std::future::poll_fn;
    use std::sync::{Mutex, OnceLock, PoisonError};
    use std::task::{Poll, Waker};

    /// How often the program was told to stop and nobody has heard yet, and
    /// who waits to.
    static TOLD: Mutex<(u32, Option<Waker>)> = Mutex::new((0, None));

    fn told() -> std::sync::MutexGuard<'static, (u32, Option<Waker>)> {
        TOLD.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Keeps what tells a program to stop from ending it, for [`Asked`] to
    /// hear. More than once is the same as once.
    pub fn block() -> io::Result<()> {
        static SET: OnceLock<Result<(), String>> = OnceLock::new();
        let set = SET.get_or_init(|| {
            ctrlc::set_handler(|| {
                let mut told = told();
                told.0 = told.0.saturating_add(1);
                let waiting = told.1.take();
                drop(told);
                if let Some(waiting) = waiting {
                    waiting.wake();
                }
            })
            .map_err(|e| e.to_string())
        });
        set.clone().map_err(io::Error::other)
    }

    /// Hears that the program is told to stop.
    #[derive(Debug)]
    pub struct Asked(());

    impl Asked {
        /// Listens; what was said since [`block`] counts. One task listens
        /// at a time.
        pub fn new() -> io::Result<Asked> {
            block().map(Asked)
        }

        /// Waits until the program is told to stop, once more each time.
        pub async fn again(&mut self) -> io::Result<()> {
            poll_fn(|cx| {
                let mut told = told();
                if let Some(left) = told.0.checked_sub(1) {
                    told.0 = left;
                    return Poll::Ready(Ok(()));
                }
                told.1 = Some(cx.waker().clone());
                Poll::Pending
            })
            .await
        }
    }
}
