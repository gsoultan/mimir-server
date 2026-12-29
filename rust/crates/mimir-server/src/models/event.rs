// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! The `model.*` webhook events, written as Go's encoding/json writes the
//! maps internal/api builds (keys sorted, HTML-safe strings, numbers and
//! booleans as they are), and queued for the Go server's dispatcher.

use crate::log;
use chrono::{DateTime, SecondsFormat, Utc};
use mimir_store as tables;
use stormbreaker::driver::postgres::AsyncPgDb;

use crate::accounts::service::actor;
use crate::auth::Principal;
use crate::webhooks::{new_event_id, store as hooks};

/// A value of an event.
#[derive(Clone, Debug, PartialEq)]
pub enum Json {
    Str(String),
    Int(i64),
    Float(f64),
    Bool(bool),
    Array(Vec<Json>),
    /// Keys in the order written.
    Object(Vec<(String, Json)>),
}

impl Json {
    /// A Go map: keys sorted.
    pub fn map(mut fields: Vec<(&str, Json)>) -> Json {
        fields.sort_by(|a, b| a.0.cmp(b.0));
        Json::Object(fields.into_iter().map(|(k, v)| (k.to_owned(), v)).collect())
    }

    pub fn str(s: &str) -> Json {
        Json::Str(s.to_owned())
    }

    fn write(&self, out: &mut String) {
        match self {
            Json::Str(s) => quote(s, out),
            Json::Int(n) => out.push_str(&n.to_string()),
            Json::Float(f) => out.push_str(&float(*f)),
            Json::Bool(b) => out.push_str(if *b { "true" } else { "false" }),
            Json::Array(items) => {
                out.push('[');
                for (i, v) in items.iter().enumerate() {
                    if i > 0 {
                        out.push(',');
                    }
                    v.write(out);
                }
                out.push(']');
            }
            Json::Object(fields) => {
                out.push('{');
                for (i, (k, v)) in fields.iter().enumerate() {
                    if i > 0 {
                        out.push(',');
                    }
                    quote(k, out);
                    out.push(':');
                    v.write(out);
                }
                out.push('}');
            }
        }
    }
}

/// A number as Go's encoding/json writes it.
fn float(f: f64) -> String {
    let size = f.abs();
    if size == 0.0 || (1e-6..1e21).contains(&size) {
        return f.to_string();
    }
    let s = format!("{f:e}");
    match s.split_once('e') {
        Some((digits, exp)) if !exp.starts_with('-') => format!("{digits}e+{exp}"),
        _ => s,
    }
}

/// A JSON string as Go's encoding/json writes it, HTML-safe.
fn quote(s: &str, out: &mut String) {
    out.push('"');
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            '\u{8}' => out.push_str("\\b"),
            '\u{c}' => out.push_str("\\f"),
            '<' | '>' | '&' | '\u{2028}' | '\u{2029}' => {
                out.push_str(&format!("\\u{:04x}", c as u32));
            }
            c if (c as u32) < 0x20 => out.push_str(&format!("\\u{:04x}", c as u32)),
            c => out.push(c),
        }
    }
    out.push('"');
}

/// Go's `webhook.Payload`.
pub fn payload(event_id: &str, event_type: &str, at: DateTime<Utc>, data: &Json) -> String {
    let mut out = String::new();
    Json::Object(vec![
        ("id".into(), Json::str(event_id)),
        ("type".into(), Json::str(event_type)),
        (
            "time".into(),
            Json::Str(at.to_rfc3339_opts(SecondsFormat::Secs, true)),
        ),
        ("data".into(), data.clone()),
    ])
    .write(&mut out);
    out
}

/// Go's `modelEvent`: the data of a `model.*` event.
pub fn model_event(m: &tables::MlModel, p: &Principal) -> Vec<(&'static str, Json)> {
    model_event_by(m, actor(p))
}

/// The same for a model `actor` made, "" when no one did.
pub fn model_event_by(m: &tables::MlModel, actor: String) -> Vec<(&'static str, Json)> {
    vec![
        (
            "model",
            Json::map(vec![
                ("id", Json::str(&m.id)),
                ("name", Json::str(&m.name)),
                ("architecture", Json::str(&m.architecture)),
                ("size_bytes", Json::Int(m.size_bytes)),
            ]),
        ),
        ("actor", Json::Str(actor)),
    ]
}

/// Go's `emit`: tells the caller's team's webhooks, never failing the
/// call, since the change already happened.
pub async fn emit(db: &AsyncPgDb, p: &Principal, event_type: &str, data: Vec<(&str, Json)>) {
    emit_in(db, p.team(), event_type, data).await;
}

/// Go's `emitIn`: tells a team's webhooks, for work no one is there for.
pub async fn emit_in(db: &AsyncPgDb, team: &str, event_type: &str, data: Vec<(&str, Json)>) {
    if team.is_empty() {
        return;
    }
    let id = new_event_id();
    let body = payload(&id, event_type, Utc::now(), &Json::map(data));
    if let Err(e) = hooks::enqueue(db, team, &id, event_type, &body).await {
        log::error(
            "webhook enqueue",
            &[("event", event_type.into()), ("error", (&e.message).into())],
        );
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::panic)]
mod tests {
    use super::*;

    #[test]
    fn numbers_as_go_writes_them() {
        for (f, want) in [
            (0.75, "0.75"),
            (0.0, "0"),
            (1e20, "100000000000000000000"),
            (1e21, "1e+21"),
            (2.5e-7, "2.5e-7"),
            (-3.0, "-3"),
        ] {
            assert_eq!(float(f), want);
        }
    }

    #[test]
    fn events_as_go_writes_them() {
        let at = DateTime::parse_from_rfc3339("2026-01-02T03:04:05.678Z")
            .unwrap()
            .with_timezone(&Utc);
        let data = Json::map(vec![
            (
                "trial",
                Json::map(vec![
                    ("version_id", Json::str("v")),
                    ("share", Json::Int(0)),
                    ("shadow", Json::Bool(true)),
                ]),
            ),
            ("actor", Json::str("a<b>@x.com")),
        ]);
        assert_eq!(
            payload("e1", "model.updated", at, &data),
            r#"{"id":"e1","type":"model.updated","time":"2026-01-02T03:04:05Z","data":{"actor":"a\u003cb\u003e@x.com","trial":{"shadow":true,"share":0,"version_id":"v"}}}"#
        );
    }
}
