// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! The spans that ended, waiting to be sent.

use std::collections::VecDeque;
use std::sync::{Mutex, MutexGuard, PoisonError};
use std::task::{Context, Poll, Waker};

use crate::span::Ended;
use crate::wire;

/// Holds spans between the work they were of and whoever sends them. When
/// more end than are sent, the oldest are lost: the work itself is never
/// held up, and the memory they take is bounded.
pub struct Queue {
    kept: Mutex<Kept>,
    /// How many wait at most, and how many are sent at once.
    most: usize,
    batch: usize,
}

#[derive(Default)]
struct Kept {
    spans: VecDeque<Ended>,
    lost: u64,
    /// Whoever sends them, waiting for a batch.
    waiting: Option<Waker>,
}

/// Spans to send together.
pub struct Batch {
    /// How many there are.
    pub spans: usize,
    /// An OTLP `ExportTraceServiceRequest` in protobuf.
    pub message: Vec<u8>,
}

impl Queue {
    pub(crate) fn new(most: usize, batch: usize) -> Queue {
        let most = most.max(1);
        Queue {
            kept: Mutex::default(),
            most,
            batch: batch.clamp(1, most),
        }
    }

    fn kept(&self) -> MutexGuard<'_, Kept> {
        self.kept.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub(crate) fn add(&self, span: Ended) {
        let mut kept = self.kept();
        let mut oldest = None;
        if kept.spans.len() >= self.most {
            oldest = kept.spans.pop_front();
            kept.lost = kept.lost.saturating_add(1);
        }
        kept.spans.push_back(span);
        let waiting = if kept.spans.len() >= self.batch {
            kept.waiting.take()
        } else {
            None
        };
        // Others who end a span needn't wait for the rest.
        drop(kept);
        drop(oldest);
        if let Some(waiting) = waiting {
            waiting.wake();
        }
    }

    /// Ready once a whole batch waits. One task waits at a time.
    pub fn poll_full(&self, cx: &mut Context<'_>) -> Poll<()> {
        let mut kept = self.kept();
        if kept.spans.len() >= self.batch {
            return Poll::Ready(());
        }
        kept.waiting = Some(cx.waker().clone());
        Poll::Pending
    }

    /// Takes the oldest spans out, a batch at most, as spans of `resource`:
    /// what is said of this process. `None` when none wait.
    pub fn take(&self, resource: &[(String, String)]) -> Option<Batch> {
        let spans: Vec<Ended> = {
            let mut kept = self.kept();
            let n = kept.spans.len().min(self.batch);
            kept.spans.drain(..n).collect()
        };
        (!spans.is_empty()).then(|| Batch {
            spans: spans.len(),
            message: wire::request(resource, &spans),
        })
    }

    /// How many spans were lost since this was last asked.
    pub fn lost(&self) -> u64 {
        std::mem::take(&mut self.kept().lost)
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;
    use crate::context::Context as Place;
    use crate::span::{Kind, Record};
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::Arc;
    use std::task::Wake;

    fn span(n: u8) -> Ended {
        Ended {
            context: Place {
                trace: [n; 16],
                span: [n; 8],
                flags: 1,
                remote: false,
                state: None,
            },
            record: Record {
                parent: None,
                name: "work".into(),
                kind: Kind::Internal,
                start: 1,
                end: 2,
                attributes: Vec::new(),
                failed: None,
                broke: None,
            },
        }
    }

    struct Counts(AtomicUsize);

    impl Wake for Counts {
        fn wake(self: Arc<Self>) {
            self.0.fetch_add(1, Ordering::SeqCst);
        }
    }

    #[test]
    fn the_oldest_are_lost_when_it_is_full() {
        let q = Queue::new(3, 2);
        (1..=5).for_each(|n| q.add(span(n)));
        assert_eq!(q.kept().spans.len(), 3);
        assert_eq!(q.kept().spans.front().unwrap().context.span, [3; 8]);
        assert_eq!((q.lost(), q.lost()), (2, 0));
        assert_eq!(q.take(&[]).unwrap().spans, 2);
        assert_eq!(q.take(&[]).unwrap().spans, 1);
        assert!(q.take(&[]).is_none());
    }

    #[test]
    fn a_whole_batch_wakes_whoever_sends() {
        let q = Queue::new(10, 3);
        let woken = Arc::new(Counts(AtomicUsize::new(0)));
        let waker = Waker::from(woken.clone());
        let mut cx = Context::from_waker(&waker);
        assert!(q.poll_full(&mut cx).is_pending());
        q.add(span(1));
        q.add(span(2));
        assert_eq!(woken.0.load(Ordering::SeqCst), 0);
        q.add(span(3));
        q.add(span(4));
        assert_eq!(woken.0.load(Ordering::SeqCst), 1);
        assert!(q.poll_full(&mut cx).is_ready());
    }
}
