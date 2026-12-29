// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! Embedding models and re-rankers.

use ferrostat::map::Map;
use ferrostat::text::Encoder;
use mim::ValueRef;

use crate::cancel::Cancel;
use crate::error::{bad_input, Error, Result};
use crate::turn::Turn;

/// Returns what a Mimir Model file of a text encoder holds: "embedding"
/// for an embedding model (BGE, E5, Nomic Embed), "reranker" for a
/// re-ranker (a cross-encoder), or "" for anything else.
pub fn encoder_kind(file: &[u8]) -> &'static str {
    let Ok(md) = mim::File::parse(file).and_then(|f| f.metadata()) else {
        return "";
    };
    let arch = md.get_str("general.architecture").unwrap_or("");
    if arch != "bert" && arch != "nomic-bert" {
        return "";
    }
    let number = |key: &str| match md.get(&format!("{arch}.{key}")) {
        Some(ValueRef::Int(n)) => usize::try_from(n).ok(),
        Some(ValueRef::Uint(n)) => usize::try_from(n).ok(),
        _ => None,
    };
    let shaped = [
        "embedding_length",
        "block_count",
        "attention.head_count",
        "feed_forward_length",
    ];
    if !shaped.iter().all(|k| number(k).is_some_and(|n| n > 0)) {
        return "";
    }
    match (
        md.get(&format!("{arch}.pooling_type")),
        number("pooling_type"),
    ) {
        (None, _) | (_, Some(1 | 2)) => "embedding",
        (_, Some(4)) => "reranker",
        _ => "",
    }
}

/// What texts are embedded for, which picks the prompt an embedding model
/// puts before them, such as E5's "query: " and "passage: ".
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Purpose {
    /// No prompt.
    #[default]
    AsIs,
    /// A question searched with.
    Query,
    /// A passage searched for.
    Document,
}

/// A loaded embedding model or re-ranker. It answers one call at a time;
/// the others wait their turn.
pub struct TextEncoder {
    turn: Turn<Encoder>,
    reranks: bool,
}

impl TextEncoder {
    /// Loads a Mimir Model file of an embedding model or a re-ranker.
    /// Fails with [`Error::BadWeights`] for a file that is not one or that
    /// can't be run.
    pub fn open(map: Map) -> Result<TextEncoder> {
        let e = Encoder::from_map(map).map_err(|e| Error::from(e).of_weights())?;
        Ok(TextEncoder {
            reranks: e.reranks(),
            turn: Turn::new(e, Encoder::fork),
        })
    }

    /// Whether the model scores pairs rather than embedding texts.
    pub fn reranker(&self) -> bool {
        self.reranks
    }

    /// A unit-length embedding of each text, for purpose, and how many
    /// tokens it read. Each text counts up to the model's context; the rest
    /// is left out.
    pub fn embed(
        &self,
        cancel: &Cancel,
        texts: &[&str],
        purpose: Purpose,
    ) -> Result<(Vec<Vec<f32>>, usize)> {
        /// How many texts are read between two looks at cancel.
        const AT_ONCE: usize = 32;
        if self.reranks {
            return bad_input("a re-ranker scores passages rather than making embeddings");
        }
        self.turn.take(cancel, "embedding texts", |e| {
            let config = e.config();
            let prompt = match purpose {
                Purpose::AsIs => String::new(),
                Purpose::Query => config.query_prompt.clone(),
                Purpose::Document => config.document_prompt.clone(),
            };
            let most = config.context.saturating_sub(2);
            let count = |s: &&str| e.tokens(&format!("{prompt}{s}")).min(most);
            let tokens = texts.iter().map(count).sum();
            let mut out = Vec::with_capacity(texts.len());
            for some in texts.chunks(AT_ONCE) {
                cancel.check()?;
                let flat = e.embed(some, &prompt)?;
                out.extend(flat.chunks(e.width().max(1)).map(<[f32]>::to_vec));
            }
            Ok((out, tokens))
        })
    }

    /// How well each passage answers query, from 0 to 1, best highest.
    pub fn rank(&self, cancel: &Cancel, query: &str, passages: &[&str]) -> Result<Vec<f64>> {
        /// How many passages are read between two looks at cancel.
        const AT_ONCE: usize = 32;
        if !self.reranks {
            return bad_input("only a re-ranker scores passages");
        }
        self.turn.take(cancel, "ranking passages", |e| {
            let mut out = Vec::with_capacity(passages.len());
            for some in passages.chunks(AT_ONCE) {
                cancel.check()?;
                let scores = e.rank(query, some)?;
                out.extend(scores.iter().map(|&s| 1.0 / (1.0 + (-f64::from(s)).exp())));
            }
            Ok(out)
        })
    }
}
