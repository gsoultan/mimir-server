// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! What every part of the server shares when it reads tables: CSV, the columns
//! of a table and the numbers a row becomes, tidying and cleaning, and the
//! arithmetic, random numbers and sorting that must come out, so models and
//! answers made there stay the same here.

pub mod cleanup;
pub mod csv;
pub mod dates;
pub mod gofmt;
pub mod gomath;
pub mod gorand;
pub mod gosort;
pub mod gotime;
pub mod grid;
pub mod keys;
mod many;
pub mod plain;
pub mod schema;
pub mod table;
pub mod text;
pub mod texts;
pub mod tidy;
mod unicode;
