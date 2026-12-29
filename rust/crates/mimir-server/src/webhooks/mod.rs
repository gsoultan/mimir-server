// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! Webhooks: internal/webhook's rules and internal/api's webhooks.go.
//!
//! Events go into the outbox (the `deliveries` table) as the Go server
//! writes them. Until the switch the Go server's dispatcher sends what is
//! due, so an event queued here goes out within its five-second look at the
//! outbox, signed and retried as any other; [`dispatch`] takes over then.

pub mod dispatch;
pub mod service;
pub mod store;

use std::net::IpAddr;

use chrono::{DateTime, SecondsFormat, Utc};

/// Every event a webhook can subscribe to, in the Go server's order.
pub const EVENT_TYPES: [&str; 18] = [
    "model.created",
    "model.updated",
    "model.deleted",
    "model.accuracy_dropped",
    "model.data_changed",
    "model.file_due",
    "training.queued",
    "training.finished",
    "training.failed",
    "scoring.finished",
    "scoring.failed",
    "visit_plan.finished",
    "visit_plan.failed",
    "solution.finished",
    "solution.failed",
    "user.created",
    "user.deleted",
    "test",
];

/// A value written as JSON the way Go's encoding/json writes it.
#[derive(Clone, Debug, PartialEq)]
pub enum Json {
    Str(String),
    /// An object, its keys in the order given: Go writes a struct's fields
    /// in order and a map's keys sorted, so callers pass them that way.
    Object(Vec<(String, Json)>),
}

impl Json {
    /// An object from a map Go would have written, keys sorted.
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

/// The body of an event, as Go's `webhook.Payload` builds it.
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

/// Refuses addresses a webhook may not point at, with the Go server's
/// words. With `allow_private`, local and private addresses are fine.
pub fn check_url(raw: &str, allow_private: bool) -> Result<(), &'static str> {
    const NOT_FULL: &str = "Enter a full address, like https://example.com/hook.";
    const INSIDE: &str = "That address points inside this network, which webhooks can't reach.";
    let raw = raw.trim();
    let Some((scheme, rest)) = raw.split_once(':') else {
        return Err(NOT_FULL);
    };
    let scheme_ok = scheme
        .chars()
        .next()
        .is_some_and(|c| c.is_ascii_alphabetic())
        && scheme
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '+' | '-' | '.'));
    let Some(rest) = rest.strip_prefix("//").filter(|_| scheme_ok) else {
        return Err(NOT_FULL);
    };
    let authority = rest.split(['/', '?', '#']).next().unwrap_or("");
    let (user, host_port) = match authority.rsplit_once('@') {
        Some((u, h)) => (Some(u), h),
        None => (None, authority),
    };
    if host_port.is_empty() {
        return Err(NOT_FULL);
    }
    match scheme.to_ascii_lowercase().as_str() {
        "https" => {}
        "http" => {
            if !allow_private {
                return Err("Use an https:// address, so the data stays private on the way.");
            }
        }
        _ => return Err("The address must start with https://."),
    }
    if user.is_some() {
        return Err("Don't put a username or password in the address.");
    }
    if !allow_private {
        let host = hostname(host_port);
        if host.parse::<IpAddr>().is_ok_and(internal) {
            return Err(INSIDE);
        }
        let h = host.to_ascii_lowercase();
        if h == "localhost" || h.ends_with(".localhost") || h.ends_with(".internal") {
            return Err(INSIDE);
        }
    }
    Ok(())
}

/// The host without its port or brackets: Go's `URL.Hostname`.
fn hostname(host_port: &str) -> &str {
    if let Some(rest) = host_port.strip_prefix('[') {
        return rest.split(']').next().unwrap_or(rest);
    }
    match host_port.rsplit_once(':') {
        Some((h, _)) if !h.contains(':') => h,
        _ => host_port,
    }
}

/// Whether an address is inside a network rather than on the internet:
/// Go's `netguard.Internal`.
pub fn internal(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => {
            let [a, b, c, _] = v4.octets();
            v4.is_loopback()
                || v4.is_private()
                || v4.is_link_local()
                || (a == 224 && b == 0 && c == 0)
                || v4.is_multicast()
                || v4.is_unspecified()
                || v4.is_broadcast()
                || (a == 100 && (64..128).contains(&b))
                || a == 0
                || (a == 198 && (b == 18 || b == 19))
        }
        IpAddr::V6(v6) => {
            if let Some(v4) = v6.to_ipv4_mapped() {
                return internal(IpAddr::V4(v4));
            }
            let s = v6.segments();
            if s[..6] == [0x64, 0xff9b, 0, 0, 0, 0] {
                let [a, b] = s[6].to_be_bytes();
                let [c, d] = s[7].to_be_bytes();
                return internal(IpAddr::V4(std::net::Ipv4Addr::new(a, b, c, d)));
            }
            v6.is_loopback()
                || v6.is_unspecified()
                || (s[0] & 0xfe00) == 0xfc00
                || (s[0] & 0xffc0) == 0xfe80
                || (s[0] & 0xff00) == 0xff00
        }
    }
}

/// A new event id: a UUIDv7, shared by every delivery of one event.
pub fn new_event_id() -> String {
    uuid::Uuid::now_v7().to_string()
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    #[test]
    fn payload_as_go_writes_it() {
        let at = DateTime::parse_from_rfc3339("2026-01-02T03:04:05.678Z")
            .unwrap()
            .with_timezone(&Utc);
        let data = Json::map(vec![
            ("sent_by", Json::str("a<b>&\"c\"@x.com\n")),
            ("message", Json::str("This is a test from mimir.")),
        ]);
        assert_eq!(
            payload("e1", "test", at, &data),
            r#"{"id":"e1","type":"test","time":"2026-01-02T03:04:05Z","data":{"message":"This is a test from mimir.","sent_by":"a\u003cb\u003e\u0026\"c\"@x.com\n"}}"#
        );
    }

    #[test]
    fn urls_as_go_checks_them() {
        let full = "Enter a full address, like https://example.com/hook.";
        let inside = "That address points inside this network, which webhooks can't reach.";
        assert_eq!(check_url("https://example.com/hook", false), Ok(()));
        assert_eq!(check_url(" HTTPS://example.com:8443/h?x#y ", false), Ok(()));
        assert_eq!(check_url("example.com/hook", false), Err(full));
        assert_eq!(check_url("https://", false), Err(full));
        assert_eq!(
            check_url("http://example.com", false),
            Err("Use an https:// address, so the data stays private on the way.")
        );
        assert_eq!(check_url("http://example.com", true), Ok(()));
        assert_eq!(
            check_url("ftp://example.com", false),
            Err("The address must start with https://.")
        );
        assert_eq!(
            check_url("https://u:p@example.com", false),
            Err("Don't put a username or password in the address.")
        );
        for host in [
            "127.0.0.1",
            "10.1.2.3",
            "192.168.1.1",
            "169.254.169.254",
            "100.64.0.1",
            "0.1.2.3",
            "198.18.0.1",
            "[::1]",
            "[fd00::1]",
            "[fe80::1]",
            "[::ffff:10.0.0.1]",
            "[64:ff9b::a00:1]",
            "localhost",
            "x.localhost",
            "db.internal",
        ] {
            assert_eq!(
                check_url(&format!("https://{host}/h"), false),
                Err(inside),
                "{host}"
            );
            assert_eq!(
                check_url(&format!("https://{host}/h"), true),
                Ok(()),
                "{host}"
            );
        }
        assert_eq!(check_url("https://8.8.8.8/h", false), Ok(()));
        assert_eq!(check_url("https://[2001:4860::1]:443/h", false), Ok(()));
    }
}
