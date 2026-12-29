// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! Models and training runs, answered as internal/api answers them: the
//! `ModelService` and `TrainingService` calls that read and change rows
//! and files, and `DatasetService`'s SetRenewal and ListExampleFiles.
//!
//! What needs the Go ML engine (making a model from a file, training,
//! asking a model) or what the Go process keeps in memory (its loaded
//! models, trials and known answers, the architectures people described,
//! the training runner) stays with the Go server: those calls are passed
//! to it.

pub mod architectures;
pub mod archs;
pub mod create;
pub mod event;
pub mod groups;
pub mod jobs;
pub mod keep;
pub mod proto;
pub mod reminders;
pub mod renew;
pub mod service;
pub mod signature;
pub mod standalone;
pub mod store;
pub mod upkeep;
pub mod weights;

pub use mimir_data::gofmt;
pub use service::Models;
