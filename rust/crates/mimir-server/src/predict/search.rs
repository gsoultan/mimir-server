// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! What searching documents asks of models: embeddings of texts, and how
//! well passages answer a question, as internal/api's generate.go and
//! search.go have them.

use kakarot::{Code, Error, Result};
use mimir_runtime::{open_weights, Purpose};

use super::ask::{low_memory, too_big};
use super::finding::is_embedding;
use super::writing::MAX_PROMPT;
use super::{Asker, Asks};
use crate::asking::Shelved;
use crate::auth::internal;
use crate::models::service::invalid;
use crate::models::store::weights_path;

/// How many texts one embeddings request sends at most.
pub const MAX_EMBED_INPUTS: usize = 256;

/// How many passages one request has a re-ranker score at most.
pub const MAX_RANK_PASSAGES: usize = 100;

/// The most bytes of texts, or of passages, together.
const MAX_TOGETHER: usize = MAX_PROMPT * 4;

/// What a model made of texts: an embedding of each, and how many tokens
/// it read.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Embedded {
    pub vectors: Vec<Vec<f32>>,
    pub tokens: usize,
}

/// `texts` as the runtime takes them.
fn borrowed(texts: &[String]) -> Vec<&str> {
    texts.iter().map(String::as_str).collect()
}

/// A text's first letter in capitals. Go's `upper`.
fn upper(s: &str) -> String {
    let mut rest = s.chars();
    match rest.next() {
        Some(c) => c.to_uppercase().collect::<String>() + rest.as_str(),
        None => String::new(),
    }
}

/// Go's `mediaError`: why a run failed, as the caller reads it.
pub(crate) fn unfinished(e: mimir_runtime::Error, capital: bool) -> Error {
    use mimir_runtime::Error as E;
    match e.root() {
        E::BadInput(_) | E::TooLong { .. } => {
            let why = e.reason();
            let why = if capital { upper(&why) } else { why };
            invalid(&format!("{why}."))
        }
        E::MemoryBudget(_) => too_big(&e),
        E::LowMemory(_) => low_memory(),
        E::Cancelled | E::DeadlineExceeded => Error::new(
            Code::CANCELED,
            "The request ended before the model finished.",
        ),
        _ => internal("run a model", e),
    }
}

impl Asks {
    /// Go's `Embed`: an embedding of each text from an embedding model or a
    /// language model, a list of numbers whose dot product with another
    /// text's says how alike the two are. `purpose` picks the prompt an
    /// embedding model puts before the texts; a language model takes none.
    /// Each text counts up to the model's limit of tokens; the rest is left
    /// out.
    pub async fn embed(
        &self,
        by: Asker<'_>,
        m: &Shelved,
        texts: Vec<String>,
        purpose: Purpose,
    ) -> Result<Embedded> {
        if texts.is_empty() {
            return Err(invalid("Send at least one text to embed."));
        }
        if texts.len() > MAX_EMBED_INPUTS {
            return Err(invalid(&format!(
                "Send at most {MAX_EMBED_INPUTS} texts at once."
            )));
        }
        if texts.iter().any(|t| t.trim().is_empty()) {
            return Err(invalid("A text to embed can't be empty."));
        }
        if texts.iter().map(String::len).sum::<usize>() > MAX_TOGETHER {
            let most = MAX_TOGETHER >> 10;
            return Err(invalid(&format!(
                "The texts can be at most {most} KB together."
            )));
        }
        let db = self.db().await?;
        self.admit_asker(&db, by).await?;
        let made = if is_embedding(&m.row) {
            let file = weights_path(self.engine().data(), &m.row.id);
            let (id, version) = (m.row.id.clone(), m.row.sha256.clone());
            self.blocking(move |cache, cancel| {
                let load = || open_weights(&file);
                let texts = borrowed(&texts);
                cache.embed_texts(cancel, &id, &version, &load, &texts, purpose)
            })
            .await
        } else {
            let files = self.files_of(&db, &m.row).await?;
            self.blocking(move |cache, cancel| {
                let texts = borrowed(&texts);
                files.with(|f| cache.embed(cancel, &files.id, &files.version, f, &texts))
            })
            .await
        };
        let (vectors, tokens) = made.map_err(|e| unfinished(e, false))?;
        Ok(Embedded { vectors, tokens })
    }

    /// Go's `Rank`: how likely each passage answers `query`, from 0 to 1,
    /// by re-ranker m.
    pub async fn rank(
        &self,
        by: Asker<'_>,
        m: &Shelved,
        query: &str,
        passages: Vec<String>,
    ) -> Result<Vec<f64>> {
        if query.trim().is_empty() || query.len() > MAX_PROMPT {
            let most = MAX_PROMPT >> 10;
            return Err(invalid(&format!("Write the question, up to {most} KB.")));
        }
        if passages.is_empty() {
            return Err(invalid("Send at least one passage to score."));
        }
        if passages.len() > MAX_RANK_PASSAGES {
            return Err(invalid(&format!(
                "Send at most {MAX_RANK_PASSAGES} passages at once."
            )));
        }
        if passages.iter().map(String::len).sum::<usize>() > MAX_TOGETHER {
            let most = MAX_TOGETHER >> 10;
            return Err(invalid(&format!(
                "The passages can be at most {most} KB together."
            )));
        }
        self.admit_asker(&self.db().await?, by).await?;
        let file = weights_path(self.engine().data(), &m.row.id);
        let (id, version) = (m.row.id.clone(), m.row.sha256.clone());
        let query = query.to_owned();
        let scored = self.blocking(move |cache, cancel| {
            let load = || open_weights(&file);
            cache.rank(cancel, &id, &version, &load, &query, &borrowed(&passages))
        });
        scored.await.map_err(|e| unfinished(e, true))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reasons_start_with_a_capital() {
        assert_eq!(upper("the recording"), "The recording");
        assert_eq!(upper("éa"), "Éa");
        assert_eq!(upper(""), "");
    }
}
