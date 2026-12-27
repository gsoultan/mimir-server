// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! mimir-server's API: the messages and, for each service, the server trait
//! and typed client, generated from proto/mimir/v1. The Rust server serves
//! them over gRPC, gRPC-Web and Connect, as the Go server does.

#![allow(
    missing_docs,
    clippy::all,
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic
)]

kinetio_http::include_protos!();

#[cfg(test)]
mod tests {
    use kinetio_http::protobuf::Message;

    /// A message encodes and decodes to itself, so the generated code and
    /// the Go server's agree on the wire.
    #[test]
    fn round_trip() -> Result<(), Box<dyn std::error::Error>> {
        let req = crate::mimir::v1::GetModelRequest { id: "m1".into() };
        let bytes = req.encode_to_vec();
        assert_eq!(bytes, b"\x0a\x02m1");
        let back = crate::mimir::v1::GetModelRequest::decode(&bytes)?;
        assert_eq!(back, req);
        Ok(())
    }
}
