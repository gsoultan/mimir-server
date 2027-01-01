// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! What differs between Linux, macOS and Windows, in one place, so that
//! the rest of the server is written once.
//!
//! - [`files`]: files and folders only the person who runs the server can
//!   open.
//! - [`stop`]: being told to stop, by Ctrl-C or the service manager.
//! - [`programs`]: finding other programs, how they ended, and starting one
//!   in this one's place.
//! - [`serve`]: answering on every core, where the system can.
//! - [`cpus`]: work that leaves the cores free, on any CPU.
//! - [`machine`]: its name, its addresses and its disk.
//! - [`memory`]: how much of it there is, and how much this process may
//!   have.
//! - [`heap`]: giving back what has been freed.

pub mod cpus;
pub mod files;
pub mod heap;
pub mod machine;
pub mod memory;
pub mod programs;
pub mod serve;
pub mod stop;
