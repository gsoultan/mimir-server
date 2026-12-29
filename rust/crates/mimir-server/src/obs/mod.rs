// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! What operators need to see a request through the server: a request id on
//! every answer and log line, a log line for every request, and metrics
//! (rate, errors, duration) in Prometheus's text format. internal/obs, with
//! the same names, labels and buckets, so dashboards and alerts made for
//! the Go server keep working. Go's own metrics (`go_*`) have nothing to
//! say here and aren't there. With a collector to send them to, traces as
//! well ([`tracing`]).
//!
//! [`Watched`] goes around everything a core serves, and [`counted`] around
//! the services whose calls are counted one by one.

pub mod metrics;
pub mod process;

pub mod rpc;
pub mod scrape;
pub mod series;
pub mod tracing;
pub mod watched;

pub use metrics::Metrics;
pub use mimir_log::request_id;
pub use rpc::counted;
pub use scrape::Scrape;
pub use watched::{Watched, Watching};
