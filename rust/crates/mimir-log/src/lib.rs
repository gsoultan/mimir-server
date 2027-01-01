// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! Log lines as Go's log/slog writes them: one JSON object a line on standard
//! error while serving, `key=value` text for the commands people run by hand.
//! Only the fields differ from line to line, and what read the logs of the
//! versions before 0.8 reads these.

pub mod request_id;

use std::borrow::Cow;
use std::cell::RefCell;
use std::io::Write as _;
use std::sync::atomic::{AtomicBool, Ordering};

use chrono::{Local, SecondsFormat};

/// How much a line matters.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Level {
    Info,
    Warn,
    Error,
}

impl Level {
    fn name(self) -> &'static str {
        match self {
            Level::Info => "INFO",
            Level::Warn => "WARN",
            Level::Error => "ERROR",
        }
    }
}

/// A field's value.
#[derive(Clone, Debug, PartialEq)]
pub enum Value<'a> {
    Text(Cow<'a, str>),
    Whole(i64),
    Number(f64),
    Flag(bool),
}

impl<'a> From<&'a str> for Value<'a> {
    fn from(v: &'a str) -> Value<'a> {
        Value::Text(Cow::Borrowed(v))
    }
}

impl From<String> for Value<'_> {
    fn from(v: String) -> Self {
        Value::Text(Cow::Owned(v))
    }
}

impl<'a> From<&'a String> for Value<'a> {
    fn from(v: &'a String) -> Value<'a> {
        Value::Text(Cow::Borrowed(v))
    }
}

impl From<bool> for Value<'_> {
    fn from(v: bool) -> Self {
        Value::Flag(v)
    }
}

impl From<i64> for Value<'_> {
    fn from(v: i64) -> Self {
        Value::Whole(v)
    }
}

impl From<u64> for Value<'_> {
    fn from(v: u64) -> Self {
        Value::Whole(i64::try_from(v).unwrap_or(i64::MAX))
    }
}

impl From<usize> for Value<'_> {
    fn from(v: usize) -> Self {
        Value::Whole(i64::try_from(v).unwrap_or(i64::MAX))
    }
}

impl From<u16> for Value<'_> {
    fn from(v: u16) -> Self {
        Value::Whole(v.into())
    }
}

impl From<f64> for Value<'_> {
    fn from(v: f64) -> Self {
        Value::Number(v)
    }
}

/// Fields of a line, in the order they are written.
pub type Fields<'a> = &'a [(&'a str, Value<'a>)];

/// Whether lines are text rather than JSON.
static TEXT: AtomicBool = AtomicBool::new(false);

/// Writes `key=value` lines from now on, as the commands do.
pub fn use_text() {
    TEXT.store(true, Ordering::Relaxed);
}

/// Logs something worth knowing.
pub fn info(msg: &str, fields: Fields<'_>) {
    log(Level::Info, msg, fields);
}

/// Logs something that may need looking at.
pub fn warn(msg: &str, fields: Fields<'_>) {
    log(Level::Warn, msg, fields);
}

/// Logs something that went wrong.
pub fn error(msg: &str, fields: Fields<'_>) {
    log(Level::Error, msg, fields);
}

/// Has every panic say where in the code it was, as a line like any other
/// rather than the text Rust prints. What catches it logs what was going on.
pub fn panics() {
    std::panic::set_hook(Box::new(|panic| {
        let at = panic.location().map(ToString::to_string);
        let what = panic.payload_as_str().unwrap_or_default();
        let at = at.unwrap_or_default();
        error("panic", &[("at", at.into()), ("panic", what.into())]);
    }));
}

/// A line longer than this leaves no room behind for the next one.
const KEPT: usize = 16 << 10;

thread_local! {
    /// The room each thread writes its lines in: a busy server logs a line for
    /// every request, thousands a second.
    static ROOM: RefCell<Vec<u8>> = const { RefCell::new(Vec::new()) };
}

/// Writes one line, with the id of the request being worked on and its
/// place in a trace, if it has them. A full or closed standard error loses
/// the line, never the server.
pub fn log(level: Level, msg: &str, fields: Fields<'_>) {
    let (id, place) = (request_id::current(), mimir_trace::current());
    let place = place.map(|at| (at.trace_id(), at.span_id()));
    let more = [
        ("request_id", id.as_deref()),
        ("trace_id", place.as_ref().map(|(trace, _)| trace.as_str())),
        ("span_id", place.as_ref().map(|(_, span)| span.as_str())),
    ];
    let more = more.iter().filter_map(|(name, v)| Some((*name, (*v)?)));
    // Taken out while it is used, and gone when the thread is ending.
    let mut out = ROOM.try_with(RefCell::take).unwrap_or_default();
    line(&mut out, level, msg, fields, more);
    let _ = std::io::stderr().lock().write_all(&out);
    keep(out);
}

/// Leaves the room of a line for the next one, unless it was a long line.
fn keep(mut out: Vec<u8>) {
    if out.capacity() <= KEPT {
        out.clear();
        let _ = ROOM.try_with(|room| room.replace(out));
    }
}

fn line<'a>(
    out: &mut Vec<u8>,
    level: Level,
    msg: &str,
    fields: Fields<'_>,
    more: impl Iterator<Item = (&'a str, &'a str)>,
) {
    let now = Local::now();
    if TEXT.load(Ordering::Relaxed) {
        let time = now.to_rfc3339_opts(SecondsFormat::Millis, true);
        text_line(out, &time, level, msg, fields, more);
    } else {
        let time = now.to_rfc3339_opts(SecondsFormat::Nanos, true);
        json_line(out, &time, level, msg, fields, more);
    }
}

fn json_line<'a>(
    out: &mut Vec<u8>,
    time: &str,
    level: Level,
    msg: &str,
    fields: Fields<'_>,
    more: impl Iterator<Item = (&'a str, &'a str)>,
) {
    let _ = write!(
        out,
        r#"{{"time":"{time}","level":"{}","msg":"#,
        level.name()
    );
    quoted(out, msg);
    let named = |out: &mut Vec<u8>, name: &str| {
        out.push(b',');
        quoted(out, name);
        out.push(b':');
    };
    for (name, value) in fields {
        named(out, name);
        let _ = match value {
            Value::Text(s) => {
                quoted(out, s);
                Ok(())
            }
            Value::Whole(n) => write!(out, "{n}"),
            Value::Number(n) if n.is_finite() => write!(out, "{n}"),
            Value::Number(n) => write!(out, "\"{n}\""),
            Value::Flag(on) => write!(out, "{on}"),
        };
    }
    for (name, value) in more {
        named(out, name);
        quoted(out, value);
    }
    out.extend_from_slice(b"}\n");
}

fn text_line<'a>(
    out: &mut Vec<u8>,
    time: &str,
    level: Level,
    msg: &str,
    fields: Fields<'_>,
    more: impl Iterator<Item = (&'a str, &'a str)>,
) {
    let _ = write!(out, "time={time} level={} msg=", level.name());
    bare(out, msg);
    for (name, value) in fields {
        let _ = write!(out, " {name}=");
        let _ = match value {
            Value::Text(s) => {
                bare(out, s);
                Ok(())
            }
            Value::Whole(n) => write!(out, "{n}"),
            Value::Number(n) => write!(out, "{n}"),
            Value::Flag(on) => write!(out, "{on}"),
        };
    }
    for (name, value) in more {
        let _ = write!(out, " {name}=");
        bare(out, value);
    }
    out.push(b'\n');
}

/// A JSON string.
fn quoted(out: &mut Vec<u8>, s: &str) {
    // Writing to memory never fails.
    let _ = serde_json::to_writer(out, s);
}

/// A text value as slog's text handler writes it: in quotes when it has a
/// space, a quote, an equals sign or something unprintable, or is empty.
fn bare(out: &mut Vec<u8>, s: &str) {
    let plain = !s.is_empty()
        && s.chars()
            .all(|c| !c.is_whitespace() && !c.is_control() && c != '"' && c != '=');
    if plain {
        out.extend_from_slice(s.as_bytes());
    } else {
        quoted(out, s);
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    #[test]
    fn json_lines_are_slogs() {
        let mut out = Vec::new();
        json_line(
            &mut out,
            "2026-01-02T03:04:05.000000006Z",
            Level::Info,
            "listening",
            &[
                ("addr", ":8080".into()),
                ("tls", false.into()),
                ("rows", 3i64.into()),
                ("share", 0.5.into()),
                ("bad", f64::NAN.into()),
                ("error", "a \"b\"\n".into()),
            ],
            [("request_id", "r-1")].into_iter(),
        );
        assert_eq!(
            String::from_utf8(out).unwrap(),
            "{\"time\":\"2026-01-02T03:04:05.000000006Z\",\"level\":\"INFO\",\"msg\":\"listening\",\
             \"addr\":\":8080\",\"tls\":false,\"rows\":3,\"share\":0.5,\"bad\":\"NaN\",\"error\":\"a \\\"b\\\"\\n\",\
             \"request_id\":\"r-1\"}\n"
        );
    }

    #[test]
    fn text_lines_are_slogs() {
        let mut out = Vec::new();
        text_line(
            &mut out,
            "2026-01-02T03:04:05.006Z",
            Level::Warn,
            "backup: main database",
            &[
                ("database", "db/mimir".into()),
                ("to", "".into()),
                ("n", 2usize.into()),
            ],
            [("request_id", "r 1")].into_iter(),
        );
        assert_eq!(
            String::from_utf8(out).unwrap(),
            "time=2026-01-02T03:04:05.006Z level=WARN msg=\"backup: main database\" database=db/mimir to=\"\" n=2 request_id=\"r 1\"\n"
        );
    }

    #[test]
    fn the_room_of_a_line_is_used_again_unless_it_was_long() {
        let kept = || ROOM.with(|room| room.borrow().as_ptr() as usize);
        info("a line", &[("who", "tests".into())]);
        let first = kept();
        assert!(ROOM.with(|room| room.borrow().capacity()) > 0);
        info("a line", &[("who", "tests".into())]);
        assert_eq!(kept(), first, "made anew");
        let long = ROOM.with(RefCell::take).len() + 2 * KEPT;
        keep(Vec::with_capacity(long));
        assert_eq!(ROOM.with(|room| room.borrow().capacity()), 0);
    }
}
