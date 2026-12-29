// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! An answer on its way from the thread that writes it to the task that
//! sends it on.
//!
//! ```
//! use mimir_runtime::{stream, Cancel, Error};
//!
//! let cancel = Cancel::new();
//! let (mut pen, mut reader) = stream::pipe(&cancel);
//! let writing = std::thread::spawn(move || {
//!     for word in ["one ", "two"] {
//!         pen.write(word)?;
//!     }
//!     Ok::<_, Error>(())
//! });
//! let mut text = String::new();
//! while let Some(piece) = reader.wait() {
//!     text += &piece;
//! }
//! assert_eq!(text, "one two");
//! assert_eq!(writing.join().map_err(|_| "panicked"), Ok(Ok(())));
//! ```

use std::future::poll_fn;
use std::sync::Arc;
use std::task::{Context, Poll, Waker};
use std::time::{Duration, Instant};

use crate::cancel::{Cancel, Watched};
use crate::error::{Error, Result};

/// How much text waits for a slow reader before the writer waits too.
const MOST_WAITING: usize = 64 << 10;

/// How long the writer waits for a reader that takes nothing before it
/// gives up: a client that stopped reading must not hold a slot of the
/// model for ever.
const PATIENCE: Duration = Duration::from_secs(30);

/// Joins a writer to a reader. When the reader is dropped, as when a client
/// hangs up, cancel is told, so the writing stops at once.
pub fn pipe(cancel: &Cancel) -> (Pen, Reader) {
    let shared = Arc::new(Watched::new(Shared::default()));
    let pen = Pen {
        shared: Arc::clone(&shared),
        cancel: cancel.clone(),
        patience: PATIENCE,
    };
    let reader = Reader {
        shared,
        cancel: cancel.clone(),
    };
    (pen, reader)
}

#[derive(Default)]
struct Shared {
    text: String,
    /// The writer is gone.
    written: bool,
    /// The reader is gone.
    left: bool,
    waker: Option<Waker>,
}

/// The writer's end, for [`Sampling::on_text`](crate::Sampling::on_text).
/// Dropping it ends the text.
pub struct Pen {
    shared: Arc<Watched<Shared>>,
    cancel: Cancel,
    patience: Duration,
}

impl Pen {
    /// Passes a piece of text on. It waits while the reader is far behind,
    /// and fails once the reader is gone, or took nothing for half a
    /// minute.
    pub fn write(&mut self, piece: &str) -> Result<()> {
        let patience = Instant::now() + self.patience;
        let hook;
        let mut s = self.shared.lock();
        if !s.text.is_empty() && s.text.len() + piece.len() > MOST_WAITING && !s.left {
            drop(s);
            hook = self.shared.ring_on(&self.cancel);
            s = self.shared.lock();
            while !s.text.is_empty() && !s.left {
                self.cancel.check()?;
                if Instant::now() >= patience {
                    return Err(Error::DeadlineExceeded);
                }
                let until = self.cancel.deadline().map_or(patience, |d| d.min(patience));
                s = self.shared.sleep(s, Some(until));
            }
            drop(hook);
        }
        if s.left {
            return Err(Error::Cancelled);
        }
        s.text.push_str(piece);
        self.shared.ring();
        let waker = s.waker.take();
        drop(s);
        if let Some(w) = waker {
            w.wake();
        }
        Ok(())
    }
}

impl Drop for Pen {
    fn drop(&mut self) {
        let mut s = self.shared.lock();
        s.written = true;
        self.shared.ring();
        let waker = s.waker.take();
        drop(s);
        if let Some(w) = waker {
            w.wake();
        }
    }
}

/// The reader's end. Dropping it before the text ends cancels the writing.
pub struct Reader {
    shared: Arc<Watched<Shared>>,
    cancel: Cancel,
}

impl Reader {
    /// The text written since the last call, once there is some; `None`
    /// after the end. It needs no particular runtime.
    pub async fn next(&mut self) -> Option<String> {
        poll_fn(|cx| self.poll_next(cx)).await
    }

    /// As [`next`](Self::next), for a future written by hand.
    pub fn poll_next(&mut self, cx: &mut Context<'_>) -> Poll<Option<String>> {
        let mut s = self.shared.lock();
        match s.take() {
            Poll::Ready(text) => {
                self.shared.ring();
                Poll::Ready(text)
            }
            Poll::Pending => {
                s.waker = Some(cx.waker().clone());
                Poll::Pending
            }
        }
    }

    /// As [`next`](Self::next), on a thread that may block.
    pub fn wait(&mut self) -> Option<String> {
        let mut s = self.shared.lock();
        loop {
            if let Poll::Ready(text) = s.take() {
                self.shared.ring();
                return text;
            }
            s = self.shared.sleep(s, None);
        }
    }
}

impl Shared {
    fn take(&mut self) -> Poll<Option<String>> {
        if !self.text.is_empty() {
            return Poll::Ready(Some(std::mem::take(&mut self.text)));
        }
        if self.written {
            return Poll::Ready(None);
        }
        Poll::Pending
    }
}

impl Drop for Reader {
    fn drop(&mut self) {
        let mut s = self.shared.lock();
        s.left = true;
        let written = s.written;
        drop(s);
        self.shared.ring();
        if !written {
            self.cancel.cancel();
        }
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    #[test]
    fn a_reader_that_leaves_stops_the_writer() {
        let cancel = Cancel::new();
        let (mut pen, reader) = pipe(&cancel);
        pen.write("a").unwrap();
        std::thread::scope(|s| {
            let writing = s.spawn(move || {
                let long = "x".repeat(MOST_WAITING);
                pen.write(&long)
            });
            std::thread::sleep(Duration::from_millis(20));
            drop(reader);
            assert_eq!(writing.join().unwrap(), Err(Error::Cancelled));
        });
        assert!(cancel.is_cancelled());
    }

    #[test]
    fn a_reader_that_takes_nothing_is_given_up_on() {
        let (mut pen, mut reader) = pipe(&Cancel::new());
        pen.patience = Duration::from_millis(20);
        let long = "x".repeat(MOST_WAITING + 1);
        pen.write(&long).unwrap();
        assert_eq!(pen.write("y"), Err(Error::DeadlineExceeded));
        assert_eq!(reader.wait(), Some(long));
        pen.write("y").unwrap();
        drop(pen);
        assert_eq!((reader.wait(), reader.wait()), (Some("y".into()), None));
    }
}
