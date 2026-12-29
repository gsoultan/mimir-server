// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! Spans as an OpenTelemetry collector reads them: the few messages of
//! opentelemetry/proto/collector/trace/v1 that they need, in protobuf,
//! written field by field in the order of their numbers.

use crate::span::{Ended, Kept};

/// Who made the spans, among what one process records: the name the Go
/// server gives.
const SCOPE: &str = "github.com/gsoultan/mimir-server";

/// The status of a span that failed.
const ERROR: u64 = 2;

/// Says that a span knows whether its parent is another process's, and that
/// it is.
const KNOWS_REMOTE: u32 = 0x100;
const IS_REMOTE: u32 = 0x200;

/// How a field is written.
const VARINT: u64 = 0;
const EIGHT_BYTES: u64 = 1;
const LENGTH: u64 = 2;
const FOUR_BYTES: u64 = 5;

/// A message in the making.
#[derive(Default)]
struct Message(Vec<u8>);

fn varint(out: &mut Vec<u8>, mut n: u64) {
    while n >= 0x80 {
        #[allow(clippy::cast_possible_truncation)] // its lowest seven bits
        out.push((n as u8) | 0x80);
        n >>= 7;
    }
    #[allow(clippy::cast_possible_truncation)] // under 0x80
    out.push(n as u8);
}

impl Message {
    fn tag(&mut self, field: u64, how: u64) {
        varint(&mut self.0, field << 3 | how);
    }

    fn whole(&mut self, field: u64, n: u64) {
        self.tag(field, VARINT);
        varint(&mut self.0, n);
    }

    fn time(&mut self, field: u64, nanos: u64) {
        self.tag(field, EIGHT_BYTES);
        self.0.extend_from_slice(&nanos.to_le_bytes());
    }

    fn bits(&mut self, field: u64, bits: u32) {
        self.tag(field, FOUR_BYTES);
        self.0.extend_from_slice(&bits.to_le_bytes());
    }

    fn bytes(&mut self, field: u64, bytes: &[u8]) {
        self.tag(field, LENGTH);
        varint(&mut self.0, bytes.len() as u64);
        self.0.extend_from_slice(bytes);
    }

    /// A message within this one, which `fill` writes. Its length comes
    /// first and is only known after, so it is put in then.
    fn message(&mut self, field: u64, fill: impl FnOnce(&mut Message)) {
        self.tag(field, LENGTH);
        let start = self.0.len();
        fill(self);
        let mut length = Vec::with_capacity(5);
        varint(&mut length, self.0.len().saturating_sub(start) as u64);
        self.0.splice(start..start, length);
    }

    /// A `KeyValue`.
    fn attribute(&mut self, field: u64, name: &str, value: &Kept) {
        self.message(field, |pair| {
            pair.bytes(1, name.as_bytes());
            pair.message(2, |any| match value {
                Kept::Text(s) => any.bytes(1, s.as_bytes()),
                Kept::Flag(on) => any.whole(2, u64::from(*on)),
                // As protobuf writes an int64: the same 64 bits.
                Kept::Whole(n) => any.whole(3, n.cast_unsigned()),
            });
        });
    }

    fn span(&mut self, field: u64, ended: &Ended) {
        let (context, record) = (&ended.context, &ended.record);
        self.message(field, |span| {
            span.bytes(1, &context.trace);
            span.bytes(2, &context.span);
            if let Some(state) = &context.state {
                span.bytes(3, state.as_bytes());
            }
            if let Some((parent, _)) = &record.parent {
                span.bytes(4, parent);
            }
            span.bytes(5, record.name.as_bytes());
            span.whole(6, record.kind as u64);
            span.time(7, record.start);
            span.time(8, record.end);
            for (name, value) in &record.attributes {
                span.attribute(9, name, value);
            }
            let failed = record.failed.as_deref();
            if let Some(at) = record.broke {
                span.message(11, |event| {
                    event.time(1, at);
                    event.bytes(2, b"exception");
                    let said = Kept::Text(failed.unwrap_or_default().to_owned());
                    event.attribute(3, "exception.message", &said);
                });
            }
            span.message(15, |status| {
                if let Some(why) = failed {
                    status.bytes(2, why.as_bytes());
                    status.whole(3, ERROR);
                }
            });
            let remote = record.parent.is_some_and(|(_, remote)| remote);
            let flags = u32::from(context.flags) | KNOWS_REMOTE;
            span.bits(16, flags | if remote { IS_REMOTE } else { 0 });
        });
    }
}

/// An `ExportTraceServiceRequest`: these spans, all of a process of which
/// `resource` is said.
pub(crate) fn request(resource: &[(String, String)], spans: &[Ended]) -> Vec<u8> {
    let mut out = Message(Vec::with_capacity(spans.len().saturating_mul(400)));
    out.message(1, |process| {
        process.message(1, |about| {
            for (name, value) in resource {
                about.attribute(1, name, &Kept::Text(value.clone()));
            }
        });
        process.message(2, |scoped| {
            scoped.message(1, |scope| scope.bytes(1, SCOPE.as_bytes()));
            for span in spans {
                scoped.span(2, span);
            }
        });
    });
    out.0
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;
    use crate::context::Context;
    use crate::span::{Kind, Record};

    fn context(parent: &str, state: Option<&str>) -> Context {
        Context::read(Some(parent), state).unwrap()
    }

    /// The bytes OpenTelemetry's own Go library writes for the same spans.
    #[test]
    fn spans_are_written_as_opentelemetry_writes_them() {
        let resource = [
            ("mimir.role", "console"),
            ("service.name", "mimir-console"),
            ("service.version", "dev"),
        ];
        let resource = resource.map(|(k, v)| (k.to_owned(), v.to_owned()));
        let request_ = Ended {
            context: context(
                "00-4bf92f3577b34da6a3ce929d0e0e4736-00f067aa0ba902b7-01",
                Some("a=1"),
            ),
            record: Record {
                parent: Some(([1, 2, 3, 4, 5, 6, 7, 8], true)),
                name: "POST rpc".into(),
                kind: Kind::Server,
                start: 1_700_000_000_000_000_001,
                end: 1_700_000_000_250_000_002,
                attributes: vec![
                    ("http.route", Kept::Text("rpc".into())),
                    ("user_agent.original", Kept::Text(String::new())),
                    ("http.response.status_code", Kept::Whole(502)),
                    ("odd", Kept::Whole(-3)),
                ],
                failed: Some("Bad Gateway".into()),
                broke: None,
            },
        };
        let run = Ended {
            context: context(
                "00-0af7651916cd43dd8448eb211c80319c-b7ad6b7169203331-01",
                None,
            ),
            record: Record {
                parent: None,
                name: "training run".into(),
                kind: Kind::Internal,
                start: 5,
                end: 900,
                attributes: vec![
                    ("mimir.ran_on_worker", Kept::Flag(true)),
                    ("mimir.off", Kept::Flag(false)),
                    ("none", Kept::Whole(0)),
                ],
                failed: Some("é broke".into()),
                broke: Some(800),
            },
        };
        let fine = Ended {
            record: Record {
                failed: None,
                broke: None,
                attributes: Vec::new(),
                ..run.record.clone()
            },
            ..run.clone()
        };
        let made = request(&resource, &[request_, run, fine]);
        assert!(made == include_bytes!("../testdata/spans.pb"));
    }

    #[test]
    fn numbers_take_as_many_bytes_as_they_need() {
        for (n, bytes) in [
            (0, &[0][..]),
            (127, &[0x7f]),
            (128, &[0x80, 1]),
            (300, &[0xac, 2]),
        ] {
            let mut out = Vec::new();
            varint(&mut out, n);
            assert_eq!(out, bytes);
        }
        let mut out = Vec::new();
        varint(&mut out, u64::MAX);
        assert_eq!(out.len(), 10);
    }
}
