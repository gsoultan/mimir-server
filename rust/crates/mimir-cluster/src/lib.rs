// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! The machines that help mimir-server.
//!
//! - [`Pool`] is the server's side: the workers that are connected, the work
//!   each has, and handing out more of it.
//! - `worker` is the worker's side: a program that signs in with a token
//!   and answers, teaches and reads databases for the server (worker/).
//! - `gpu` rents a machine with a GPU while work waits for one.
//!
//! The two sides speak the protobuf messages of proto/mimir/v1/worker.proto,
//! so either may be the Go one. Nothing here touches the server's
//! database or settings.

mod ahead;
mod error;
mod event;
pub mod gpu;
mod link;
mod memguard;
mod parcel;
mod pool;
mod predict;
mod read;
mod room;
pub mod socket;
mod train;
pub mod worker;

pub use error::{Error, Failed};
pub use event::{Bell, Stop, Why};
pub use link::{Hooks, Incoming, Outgoing, PROOF_CONTEXT};
pub use memguard::{Guard, Level};
pub use parcel::Parcel;
pub use pool::{Join, Options, Pool, Sample, Status, Task, Work, Worker, DEFAULT_IDLE};
pub use predict::{Answer, Handout, Question, Weights};
pub use read::{Rows, Source, OPS, READ_LIMIT, READ_WAIT};
pub use room::{Memory, Need, Spare};
pub use train::{File, Lesson, Split, Trained, MAX_TASK_BYTES};
