// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! Documents: a team's collections of documents to ask, and of photos to
//! find by words (internal/api's documents.go and collection_media.go,
//! internal/store's documents.go).

pub mod ask;
pub mod index;
mod lexemes;
pub mod library;
pub mod mime;
mod photos;
pub mod reader;
mod search;
pub mod service;
pub mod store;
mod words;

/// What all cores share of the documents.
#[derive(Clone, Default)]
pub struct Together {
    /// The passages of the collections searched last.
    pub indexes: index::Indexes,
    /// Wakes the reader when a document is added.
    pub added: crate::background::Kick,
}
