// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! Spans: pieces of work with a beginning and an end.

use std::borrow::Cow;
use std::future::Future;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use crate::context::{carrying, current, within, Context, SAMPLED};
use crate::{Tracer, TRACER};

/// The longest text a span keeps, in bytes: a caller chooses some of them,
/// such as an address or the name of its program.
const MOST_TEXT: usize = 2 << 10;

/// Something said about a span.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Value<'a> {
    Text(&'a str),
    Whole(i64),
    Flag(bool),
}

impl<'a> From<&'a str> for Value<'a> {
    fn from(v: &'a str) -> Value<'a> {
        Value::Text(v)
    }
}

impl<'a> From<&'a String> for Value<'a> {
    fn from(v: &'a String) -> Value<'a> {
        Value::Text(v)
    }
}

impl From<i32> for Value<'_> {
    fn from(v: i32) -> Self {
        Value::Whole(v.into())
    }
}

impl From<u16> for Value<'_> {
    fn from(v: u16) -> Self {
        Value::Whole(v.into())
    }
}

impl From<bool> for Value<'_> {
    fn from(v: bool) -> Self {
        Value::Flag(v)
    }
}

/// The same, kept.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Kept {
    Text(String),
    Whole(i64),
    Flag(bool),
}

impl From<Value<'_>> for Kept {
    fn from(v: Value<'_>) -> Kept {
        match v {
            Value::Text(s) => Kept::Text(short(s).to_owned()),
            Value::Whole(n) => Kept::Whole(n),
            Value::Flag(on) => Kept::Flag(on),
        }
    }
}

/// `s`, or as much of it as a span keeps.
fn short(s: &str) -> &str {
    s.get(..s.floor_char_boundary(MOST_TEXT)).unwrap_or(s)
}

/// Who the work of a span is for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Kind {
    /// This process itself.
    Internal = 1,
    /// A caller outside.
    Server = 2,
}

/// What is told of a span once it has ended.
#[derive(Clone, Debug)]
pub(crate) struct Record {
    /// The span it is part of, and whether that is another process's.
    pub parent: Option<([u8; 8], bool)>,
    pub name: Cow<'static, str>,
    pub kind: Kind,
    /// Since 1970, in nanoseconds.
    pub start: u64,
    pub end: u64,
    pub attributes: Vec<(&'static str, Kept)>,
    /// Why it failed, when it did.
    pub failed: Option<String>,
    /// When an error came up, if one did: `failed` is what it said.
    pub broke: Option<u64>,
}

/// A span that has ended.
#[derive(Clone, Debug)]
pub(crate) struct Ended {
    pub context: Context,
    pub record: Record,
}

struct Open {
    context: Context,
    /// None for a span that is only passed on: its trace isn't recorded.
    record: Option<(Record, Instant)>,
}

/// A piece of work with a beginning, now, and an end, when this is dropped.
/// It is nothing at all when no spans are recorded, as the default is.
#[derive(Default)]
#[must_use = "a span ends when it is dropped"]
pub struct Span(Option<Box<Open>>);

/// Starts a span as part of the one the work is in now.
pub fn start(name: &'static str, attributes: &[(&'static str, Value<'_>)]) -> Span {
    match TRACER.get() {
        // The work stays where it is, in a caller's trace if there is one.
        None => Span(None),
        Some(tracer) => tracer.start(current(), Cow::Borrowed(name), Kind::Internal, attributes),
    }
}

/// [`start`] as part of a span of another process.
pub fn start_in(
    parent: Option<Context>,
    name: &'static str,
    attributes: &[(&'static str, Value<'_>)],
) -> Span {
    match TRACER.get() {
        None => Span::passing(parent),
        Some(tracer) => tracer.start(parent, Cow::Borrowed(name), Kind::Internal, attributes),
    }
}

/// Starts the span of a request, as part of the caller's when it sent one.
/// `about` gives its name and what is known of it, and is only asked when
/// the spans are recorded.
pub fn serve<'a, const N: usize>(
    parent: Option<Context>,
    about: impl FnOnce() -> (String, [(&'static str, Value<'a>); N]),
) -> Span {
    let Some(tracer) = TRACER.get() else {
        return Span::passing(parent);
    };
    let (name, attributes) = about();
    tracer.start(parent, Cow::Owned(name), Kind::Server, &attributes)
}

/// `N` random bytes that aren't all zero, which would be no id. `None` when
/// the system has none to give.
fn random<const N: usize>() -> Option<[u8; N]> {
    let mut id = [0; N];
    getrandom::fill(&mut id).ok()?;
    (id != [0; N]).then_some(id)
}

fn nanos(since: Duration) -> u64 {
    u64::try_from(since.as_nanos()).unwrap_or(u64::MAX)
}

impl Tracer {
    fn start(
        &self,
        parent: Option<Context>,
        name: Cow<'static, str>,
        kind: Kind,
        attributes: &[(&'static str, Value<'_>)],
    ) -> Span {
        let ids = (
            parent.as_ref().map_or_else(random, |p| Some(p.trace)),
            random(),
        );
        let (Some(trace), Some(span)) = ids else {
            return Span::passing(parent);
        };
        let kept = match &parent {
            Some(parent) => parent.is_sampled(),
            None => self.share.keeps(trace),
        };
        let flags = parent.as_ref().map_or(0, |p| p.flags & !SAMPLED);
        let context = Context {
            trace,
            span,
            flags: flags | if kept { SAMPLED } else { 0 },
            remote: false,
            state: parent.as_ref().and_then(|p| p.state.clone()),
        };
        let record = kept.then(|| {
            let start = SystemTime::now().duration_since(UNIX_EPOCH);
            let start = nanos(start.unwrap_or_default());
            let record = Record {
                parent: parent.map(|p| (p.span, p.remote)),
                name,
                kind,
                start,
                end: start,
                attributes: attributes.iter().map(|(k, v)| (*k, (*v).into())).collect(),
                failed: None,
                broke: None,
            };
            (record, Instant::now())
        });
        Span(Some(Box::new(Open { context, record })))
    }
}

impl Span {
    /// One that records nothing and only passes a caller's trace on.
    fn passing(parent: Option<Context>) -> Span {
        Span(parent.map(|context| {
            let record = None;
            Box::new(Open { context, record })
        }))
    }

    /// Its place in its trace; `None` when it has none of its own.
    pub fn context(&self) -> Option<&Context> {
        self.0.as_ref().map(|open| &open.context)
    }

    /// Does `work` as part of it.
    pub fn within<T>(&self, work: impl FnOnce() -> T) -> T {
        within(self.context(), work)
    }

    /// [`Span::within`], for work that waits.
    pub fn around<F: Future>(&self, work: F) -> impl Future<Output = F::Output> + use<F> {
        carrying(self.context().cloned(), work)
    }

    fn record(&mut self) -> Option<&mut (Record, Instant)> {
        self.0.as_mut()?.record.as_mut()
    }

    /// Says something more about it.
    pub fn set<'a>(&mut self, name: &'static str, value: impl Into<Value<'a>>) {
        if let Some((record, _)) = self.record() {
            record.attributes.push((name, value.into().into()));
        }
    }

    /// Marks it failed, for a reason sent as text; "" leaves it be.
    pub fn fail(&mut self, why: &str) {
        if let Some((record, _)) = self.record().filter(|_| !why.is_empty()) {
            record.failed = Some(short(why).to_owned());
        }
    }

    /// Marks it failed by an error that came up in it just now.
    pub fn broke(&mut self, why: impl std::fmt::Display) {
        if let Some((record, since)) = self.record() {
            record.broke = Some(record.start.saturating_add(nanos(since.elapsed())));
            record.failed = Some(short(&why.to_string()).to_owned());
        }
    }
}

impl Drop for Span {
    fn drop(&mut self) {
        let Some(open) = self.0.take() else { return };
        let (Some((mut record, since)), Some(tracer)) = (open.record, TRACER.get()) else {
            return;
        };
        record.end = record.start.saturating_add(nanos(since.elapsed()));
        tracer.queue.add(Ended {
            context: open.context,
            record,
        });
    }
}
