// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! The Rust mimir-server's parts, for its binary and its tests.

pub mod accounts;
pub mod auth;
pub mod benchmarks;
pub mod config;
pub mod config_file;
pub mod connections;
pub mod datasets;
pub mod db;
pub mod documents;
pub mod files;
pub mod flags;
pub mod front;
pub mod gourl;
pub mod health;
pub mod limiter;
pub mod limits;
pub mod log;
pub mod memguard;
pub mod models;
pub mod password;
pub mod proxies;
pub mod scorings;
pub mod secret;
pub mod seen;
pub mod settings;
pub mod signing;
pub mod solutions;
pub mod templates;
pub mod totp;
pub mod ui;
pub mod uploads;
pub mod upstream;
pub mod visits;
pub mod webhooks;

pub use mimir_data::{csv, gomath, gorand, plain, text};
