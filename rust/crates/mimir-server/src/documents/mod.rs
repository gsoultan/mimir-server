// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! Documents: a team's collections of documents to ask, and of photos to
//! find by words (internal/api's documents.go and collection_media.go,
//! internal/store's documents.go).

pub mod index;
mod lexemes;
pub mod mime;
pub mod service;
pub mod store;
mod words;
