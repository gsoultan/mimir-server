// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! The Rust mimir-server's parts, for its binary and its tests.

// Every service adds a layer to the router's type.
#![recursion_limit = "256"]

pub mod accounts;
pub mod again;
pub mod alerts;
pub mod app;
pub mod arrival;
pub mod askdata;
pub mod asking;
pub mod auth;
pub mod background;
pub mod backup;
pub mod benchmarks;
pub mod config;
pub mod config_file;
pub mod connections;
pub mod datasets;
pub mod db;
pub mod dburl;
pub mod documents;
pub mod downloads;
pub mod files;
pub mod flags;
pub mod front;
pub mod gourl;
pub mod gpu;
pub mod health;
pub mod keeping;
mod light;
pub mod limiter;
pub mod limits;
pub use mimir_log as log;
pub mod mailaddr;
pub mod mcp;
pub mod memguard;
pub mod models;
pub mod multipart;
pub mod obs;
pub mod openai;
pub mod outbound;
pub mod pages;
pub mod password;
pub mod predict;
pub mod proxies;
pub mod quality;
pub(crate) mod recent;
pub mod refusal;
pub mod rows;
pub mod scorings;
pub mod secret;
pub mod seen;
pub mod settings;
pub mod shedding;
pub mod signing;
pub mod solutions;
pub mod sso;
pub mod start;
pub mod stop;
pub mod storage;
pub mod streamed;
pub mod tar;
pub mod templates;
pub mod tls;
pub mod totp;
pub mod training;
pub mod ui;
pub mod update;
pub mod uploads;
pub mod usage;
pub mod visits;
pub mod webhooks;
pub mod workers;

pub use mimir_data::{csv, gomath, gorand, plain, text};

/// This build's version, set at build time through `MIMIR_VERSION` as Go's
/// is with `-X main.version`: a release's tag, or "dev".
pub const VERSION: &str = match option_env!("MIMIR_VERSION") {
    Some(version) => version,
    None => "dev",
};
