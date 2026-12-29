// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! Reading the writing a language model learns from.

use crate::error::{Error, Result};

/// The most bytes of one text file.
pub const MAX_TEXT_BYTES: usize = 64 << 20;
/// The most examples it holds.
pub const MAX_TEXT_EXAMPLES: usize = 100_000;

/// One turn of a chat.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Message {
    /// "system", "user" or "assistant".
    pub role: String,
    pub content: String,
}

/// One thing a language model learns to write.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Example {
    /// The assistant's turns of a chat.
    Chat(Vec<Message>),
    /// The completion of a prompt.
    Completion { prompt: String, completion: String },
    /// A passage of text, all of it.
    Passage(String),
}

/// A parsed text file.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Writing {
    pub examples: Vec<Example>,
    /// How many examples there are of each kind.
    pub chats: usize,
    pub prompts: usize,
    pub passages: usize,
}

/// Reads the writing a language model learns from (Go's `ParseText`).
pub fn parse(_file: &[u8]) -> Result<Writing> {
    Err(Error::Other("not written yet".into()))
}
