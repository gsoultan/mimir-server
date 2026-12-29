// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! Log lines as the Go server writes them with log/slog: one JSON object a
//! line on standard error while serving, `key=value` text for the commands
//! people run by hand. Only the fields differ from line to line, so what
//! reads the Go server's logs reads these.

use std::fmt::Write as _;
use std::io::Write as _;
use std::sync::atomic::{AtomicBool, Ordering};

use chrono::{Local, SecondsFormat};

use crate::obs::request_id;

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
pub enum Value {
    Text(String),
    Whole(i64),
    Number(f64),
    Flag(bool),
}

impl From<&str> for Value {
    fn from(v: &str) -> Value {
        Value::Text(v.to_owned())
    }
}

impl From<String> for Value {
    fn from(v: String) -> Value {
        Value::Text(v)
    }
}

impl From<&String> for Value {
    fn from(v: &String) -> Value {
        Value::Text(v.clone())
    }
}

impl From<bool> for Value {
    fn from(v: bool) -> Value {
        Value::Flag(v)
    }
}

impl From<i64> for Value {
    fn from(v: i64) -> Value {
        Value::Whole(v)
    }
}

impl From<u64> for Value {
    fn from(v: u64) -> Value {
        Value::Whole(i64::try_from(v).unwrap_or(i64::MAX))
    }
}

impl From<usize> for Value {
    fn from(v: usize) -> Value {
        Value::Whole(i64::try_from(v).unwrap_or(i64::MAX))
    }
}

impl From<u16> for Value {
    fn from(v: u16) -> Value {
        Value::Whole(v.into())
    }
}

impl From<f64> for Value {
    fn from(v: f64) -> Value {
        Value::Number(v)
    }
}

/// Fields of a line, in the order they are written.
pub type Fields<'a> = &'a [(&'a str, Value)];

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

/// Writes one line, with the id of the request being worked on and its
/// place in a trace, if it has them. A full or closed standard error loses
/// the line, never the server.
pub fn log(level: Level, msg: &str, fields: Fields<'_>) {
    let text = TEXT.load(Ordering::Relaxed);
    let line = match (request_id::current(), mimir_trace::current()) {
        (None, None) => line(level, msg, fields, text),
        (id, place) => {
            let mut fields = fields.to_vec();
            fields.extend(id.map(|id| ("request_id", Value::from(&*id))));
            if let Some(place) = place {
                fields.push(("trace_id", place.trace_id().into()));
                fields.push(("span_id", place.span_id().into()));
            }
            line(level, msg, &fields, text)
        }
    };
    let _ = std::io::stderr().lock().write_all(line.as_bytes());
}

fn line(level: Level, msg: &str, fields: Fields<'_>, text: bool) -> String {
    let now = Local::now();
    if text {
        let time = now.to_rfc3339_opts(SecondsFormat::Millis, true);
        return text_line(&time, level, msg, fields);
    }
    let time = now.to_rfc3339_opts(SecondsFormat::Nanos, true);
    json_line(&time, level, msg, fields)
}

fn json_line(time: &str, level: Level, msg: &str, fields: Fields<'_>) -> String {
    let mut out = String::with_capacity(160);
    let _ = write!(
        out,
        r#"{{"time":"{time}","level":"{}","msg":{}"#,
        level.name(),
        quoted(msg)
    );
    for (name, value) in fields {
        let _ = write!(out, ",{}:", quoted(name));
        match value {
            Value::Text(s) => out.push_str(&quoted(s)),
            Value::Whole(n) => drop(write!(out, "{n}")),
            Value::Number(n) if n.is_finite() => drop(write!(out, "{n}")),
            Value::Number(n) => drop(write!(out, "\"{n}\"")),
            Value::Flag(on) => drop(write!(out, "{on}")),
        }
    }
    out.push_str("}\n");
    out
}

fn text_line(time: &str, level: Level, msg: &str, fields: Fields<'_>) -> String {
    let mut out = format!("time={time} level={} msg={}", level.name(), bare(msg));
    for (name, value) in fields {
        let _ = match value {
            Value::Text(s) => write!(out, " {name}={}", bare(s)),
            Value::Whole(n) => write!(out, " {name}={n}"),
            Value::Number(n) => write!(out, " {name}={n}"),
            Value::Flag(on) => write!(out, " {name}={on}"),
        };
    }
    out.push('\n');
    out
}

/// A JSON string.
fn quoted(s: &str) -> String {
    serde_json::Value::from(s).to_string()
}

/// A text value as slog's text handler writes it: in quotes when it has a
/// space, a quote, an equals sign or something unprintable, or is empty.
fn bare(s: &str) -> String {
    let plain = !s.is_empty()
        && s.chars()
            .all(|c| !c.is_whitespace() && !c.is_control() && c != '"' && c != '=');
    if plain {
        s.to_owned()
    } else {
        quoted(s)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn json_lines_are_slogs() {
        assert_eq!(
            json_line(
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
            ),
            "{\"time\":\"2026-01-02T03:04:05.000000006Z\",\"level\":\"INFO\",\"msg\":\"listening\",\
             \"addr\":\":8080\",\"tls\":false,\"rows\":3,\"share\":0.5,\"bad\":\"NaN\",\"error\":\"a \\\"b\\\"\\n\"}\n"
        );
    }

    #[test]
    fn text_lines_are_slogs() {
        assert_eq!(
            text_line(
                "2026-01-02T03:04:05.006Z",
                Level::Warn,
                "backup: main database",
                &[("database", "db/mimir".into()), ("to", "".into()), ("n", 2usize.into())],
            ),
            "time=2026-01-02T03:04:05.006Z level=WARN msg=\"backup: main database\" database=db/mimir to=\"\" n=2\n"
        );
    }
}
