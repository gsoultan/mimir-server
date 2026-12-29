// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.
//! Teaching mimir-server's models.

pub mod advise;
pub mod archive;
pub mod balance;
pub mod baseline;
mod cells;
pub mod digits;
mod either;
mod elsewhere;
pub mod error;
pub mod examples;
pub mod group;
pub mod holdout;
pub mod json;
mod learn;
pub mod load;
pub mod memory;
mod network;
mod paths;
pub mod recommend;
pub mod refresh;
pub mod renew;
pub mod report;
pub mod score;
pub mod settings;
mod story;
pub mod study;
pub mod task;
mod zip;

pub use error::{Error, Result};
pub use group::Group;
pub use load::Source;
pub use network::{PLATEAU_AFTER, STOP_AFTER};
pub use report::Report;
pub use settings::{DatasetKind, Epoch, Settings};
pub use task::{fit, Base, Follow, Nobody, Outcome, Task};
