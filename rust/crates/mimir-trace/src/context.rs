// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! A place in a trace, and how it goes along with the work: from a request
//! to all that is done for it, and in a message to another process.

use std::cell::RefCell;
use std::collections::HashMap;
use std::fmt;
use std::future::{poll_fn, Future};
use std::pin::pin;
use std::sync::Arc;

/// The header a trace arrives and leaves in, and the one that carries what
/// tracing systems add to it (W3C Trace Context).
pub const PARENT: &str = "traceparent";
pub const STATE: &str = "tracestate";

/// The flags kept of those a caller sends: that the trace is recorded, and
/// that its id is random.
pub(crate) const SAMPLED: u8 = 1;
const KNOWN: u8 = 3;

/// The most a `tracestate` may hold.
const MOST_STATE: usize = 8 << 10;
const MOST_MEMBERS: usize = 32;

/// A place in a trace: a span, of this process or another.
#[derive(Clone, PartialEq, Eq)]
pub struct Context {
    pub(crate) trace: [u8; 16],
    pub(crate) span: [u8; 8],
    pub(crate) flags: u8,
    /// Whether the span is another process's.
    pub(crate) remote: bool,
    /// What tracing systems the trace came through added to it.
    pub(crate) state: Option<Arc<str>>,
}

/// Bytes in lower-case hex.
struct Hex<'a>(&'a [u8]);

impl fmt::Display for Hex<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.iter().try_for_each(|b| write!(f, "{b:02x}"))
    }
}

impl fmt::Debug for Context {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.parent())
    }
}

/// The next part of a `traceparent`, as `N` bytes.
fn part<const N: usize>(left: &mut Option<&str>) -> Option<[u8; N]> {
    let text = left.take()?;
    let (part, rest) = match text.split_once('-') {
        Some((part, rest)) => (part, Some(rest)),
        None => (text, None),
    };
    *left = rest;
    let lower = |b: u8| matches!(b, b'0'..=b'9' | b'a'..=b'f');
    if part.len() != N * 2 || !part.bytes().all(lower) {
        return None;
    }
    let mut out = [0; N];
    for (i, b) in out.iter_mut().enumerate() {
        *b = u8::from_str_radix(part.get(i * 2..i * 2 + 2)?, 16).ok()?;
    }
    Some(out)
}

/// A `tracestate` worth passing on: a broken one is left out, and the trace
/// goes on without it.
fn state(text: &str) -> Option<Arc<str>> {
    let named = |m: &str| m.split_once('=').is_some_and(|(name, _)| !name.is_empty());
    let member = |m: &str| m.trim().is_empty() || named(m);
    let fine = !text.trim().is_empty()
        && text.len() <= MOST_STATE
        && text.bytes().all(|b| (0x20..=0x7e).contains(&b))
        && text.split(',').count() <= MOST_MEMBERS
        && text.split(',').all(member);
    fine.then(|| Arc::from(text.trim()))
}

impl Context {
    /// The trace a caller sent, from its `traceparent` and `tracestate`
    /// headers; `None` when it sent none that can be read.
    pub fn read(parent: Option<&str>, tracing: Option<&str>) -> Option<Context> {
        let mut left = Some(parent?);
        let [version] = part(&mut left)?;
        let trace = part(&mut left)?;
        let span = part(&mut left)?;
        let [flags] = part(&mut left)?;
        // Later versions may add parts and flags; this one has neither.
        let odd = version == 0 && (left.is_some() || flags > KNOWN);
        if version == u8::MAX || odd || trace == [0; 16] || span == [0; 8] {
            return None;
        }
        Some(Context {
            trace,
            span,
            flags: flags & KNOWN,
            remote: true,
            state: tracing.and_then(state),
        })
    }

    /// It as a `traceparent` header.
    pub fn parent(&self) -> String {
        let (trace, span) = (Hex(&self.trace), Hex(&self.span));
        format!("00-{trace}-{span}-{:02x}", self.flags)
    }

    /// The trace's id, as log lines name it.
    pub fn trace_id(&self) -> String {
        Hex(&self.trace).to_string()
    }

    /// The span's id.
    pub fn span_id(&self) -> String {
        Hex(&self.span).to_string()
    }

    pub(crate) fn is_sampled(&self) -> bool {
        self.flags & SAMPLED != 0
    }
}

thread_local! {
    /// The place of the work this thread is doing right now.
    static CURRENT: RefCell<Option<Context>> = const { RefCell::new(None) };
}

/// The place in a trace of the work being done, when it has one.
pub fn current() -> Option<Context> {
    CURRENT.try_with(|c| c.try_borrow().ok()?.clone()).ok()?
}

/// Makes a place the current one until it is dropped, however the work in
/// between ends: the two trade places, so nothing is copied.
struct Here<'a>(&'a mut Option<Context>);

impl<'a> Here<'a> {
    fn new(context: &'a mut Option<Context>) -> Here<'a> {
        trade(context);
        Here(context)
    }
}

impl Drop for Here<'_> {
    fn drop(&mut self) {
        trade(self.0);
    }
}

fn trade(context: &mut Option<Context>) {
    let _ = CURRENT.try_with(|c| {
        if let Ok(mut current) = c.try_borrow_mut() {
            std::mem::swap(&mut *current, context);
        }
    });
}

/// Does `work` at this place in a trace; where it was with `None`.
pub fn within<T>(context: Option<&Context>, work: impl FnOnce() -> T) -> T {
    let Some(context) = context else {
        return work();
    };
    let mut context = Some(context.clone());
    let _here = Here::new(&mut context);
    work()
}

/// [`within`], for work that waits: other work comes in between.
pub async fn carrying<F: Future>(context: Option<Context>, work: F) -> F::Output {
    if context.is_none() {
        return work.await;
    }
    let mut context = context;
    let mut work = pin!(work);
    poll_fn(|cx| {
        let _here = Here::new(&mut context);
        work.as_mut().poll(cx)
    })
    .await
}

/// The current place as headers, to ride in a message to another process;
/// empty when there is none.
pub fn inject() -> HashMap<String, String> {
    let Some(context) = current() else {
        return HashMap::new();
    };
    let mut headers = HashMap::from([(PARENT.to_owned(), context.parent())]);
    if let Some(state) = &context.state {
        headers.insert(STATE.to_owned(), state.to_string());
    }
    headers
}

/// The place [`inject`] wrote in another process.
pub fn extract(headers: &HashMap<String, String>) -> Option<Context> {
    let get = |name| headers.get(name).map(String::as_str);
    Context::read(get(PARENT), get(STATE))
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;
    use std::task::{Context as Task, Poll, Waker};

    const CALLER: &str = "00-4bf92f3577b34da6a3ce929d0e0e4736-00f067aa0ba902b7-01";

    fn read(parent: &str) -> Option<Context> {
        Context::read(Some(parent), None)
    }

    #[test]
    fn a_callers_trace_is_read_as_go_reads_it() {
        let c = read(CALLER).unwrap();
        assert_eq!(c.trace_id(), "4bf92f3577b34da6a3ce929d0e0e4736");
        assert_eq!(c.span_id(), "00f067aa0ba902b7");
        assert!(c.is_sampled() && c.remote);
        assert_eq!(c.parent(), CALLER);
        // What a later version adds is passed over.
        let later = CALLER.replacen("00", "01", 1) + "-more";
        assert_eq!(read(&later).unwrap().parent(), CALLER);
        let unsampled = CALLER.replace("b7-01", "b7-00");
        assert!(!read(&unsampled).unwrap().is_sampled());
        for wrong in [
            "",
            "00",
            "junk",
            "00-4bf92f3577b34da6a3ce929d0e0e4736-00f067aa0ba902b7",
            "00-4bf92f3577b34da6a3ce929d0e0e4736-00f067aa0ba902b7-01-more",
            "00-4bf92f3577b34da6a3ce929d0e0e4736-00f067aa0ba902b7-04",
            "00-4BF92F3577B34DA6A3CE929D0E0E4736-00f067aa0ba902b7-01",
            "00-00000000000000000000000000000000-00f067aa0ba902b7-01",
            "00-4bf92f3577b34da6a3ce929d0e0e4736-0000000000000000-01",
            "ff-4bf92f3577b34da6a3ce929d0e0e4736-00f067aa0ba902b7-01",
            "00-4bf92f3577b34da6a3ce929d0e0e473é-00f067aa0ba902b7-01",
        ] {
            assert_eq!(read(wrong), None, "{wrong}");
        }
        assert_eq!(Context::read(None, Some("a=b")), None);
    }

    #[test]
    fn what_others_added_goes_along_unless_it_is_broken() {
        let state = |s: &str| Context::read(Some(CALLER), Some(s)).unwrap().state;
        assert_eq!(state("a=1,b=2").as_deref(), Some("a=1,b=2"));
        for wrong in ["", " ", "a", "=1", "a=1\nb", "a=é", &"a=1,".repeat(33)] {
            assert_eq!(state(wrong), None, "{wrong}");
        }
    }

    #[test]
    fn it_crosses_to_another_process() {
        assert_eq!(current(), None);
        assert!(inject().is_empty());
        let c = Context::read(Some(CALLER), Some("a=1")).unwrap();
        let sent = within(Some(&c), inject);
        assert_eq!(sent.len(), 2);
        assert_eq!(extract(&sent), Some(c));
        assert_eq!(extract(&HashMap::new()), None);
    }

    #[test]
    fn work_that_waits_keeps_its_place() {
        let other = CALLER.replace("4736", "4737");
        let (one, two) = (read(CALLER), read(&other));
        // Each looks where it is, before and after the other had its turn.
        let look = |place: Option<Context>| async move {
            let before = current();
            let mut waited = false;
            poll_fn(|_| {
                if waited {
                    return Poll::Ready(());
                }
                waited = true;
                Poll::Pending
            })
            .await;
            (before == place, current() == place)
        };
        let mut a = pin!(carrying(one.clone(), look(one)));
        let mut b = pin!(carrying(two.clone(), look(two.clone())));
        let mut cx = Task::from_waker(Waker::noop());
        assert!(a.as_mut().poll(&mut cx).is_pending());
        assert!(b.as_mut().poll(&mut cx).is_pending());
        assert_eq!(current(), None);
        assert_eq!(a.as_mut().poll(&mut cx), Poll::Ready((true, true)));
        assert_eq!(b.as_mut().poll(&mut cx), Poll::Ready((true, true)));
        // Without a place of its own, work stays where it is.
        let mut c = pin!(carrying(None, look(two.clone())));
        within(two.as_ref(), || {
            assert!(c.as_mut().poll(&mut cx).is_pending());
            assert_eq!(c.as_mut().poll(&mut cx), Poll::Ready((true, true)));
        });
        assert_eq!(current(), None);
    }
}
