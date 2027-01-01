// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! Finding the passages of a collection that answer a question, and the photos
//! that fit a few words or the label each fits best.

use std::rc::Rc;
use std::sync::Arc;
use std::time::Instant;

use kakarot::{Code, Ctx, Error, Result};
use mimir_api::mimir::v1 as pb;
use mimir_runtime::Purpose;
use mimir_store as tables;

use super::index::Index;
use super::library::Library;
use super::photos;
use super::service::{caller, invalid, seen_collection, MATCHES};
use super::store::{self, Stored, PHOTOS};
use super::words::Scored;
use crate::asking::Shelved;
use crate::auth::{failed_precondition, Principal};
use crate::files::{aside, work};
use crate::predict::media::MAX_MATCH_TEXT as MAX_PHRASE;
use crate::predict::writing::{duration_micros, MAX_PROMPT as MAX_QUESTION};
use crate::predict::Asker;

/// How many passages a search gives when it doesn't say.
const DEFAULT: usize = 5;
/// The most a search gives, of documents and of photos.
const MOST: usize = 20;
const MOST_PHOTOS: usize = 60;
/// How many passages the search finds are given to a collection's re-ranker,
/// which puts the ones that answer the question best first.
const RERANKED: usize = 20;
/// The least chance of answering the question a re-ranker may give a
/// passage for it to be used.
const LEAST_CHANCE: f64 = 0.1;
/// The most labels photos are sorted into.
const MAX_LABELS: usize = 64;
/// About how many bytes looking up a document goes through.
const LOOKED_UP: usize = 100;

/// A count a request asks for, or `otherwise` when it leaves it out;
/// `None` when it is out of bounds.
pub(super) fn count(asked: i32, most: usize, otherwise: usize) -> Option<usize> {
    match usize::try_from(asked).ok()? {
        0 => Some(otherwise),
        n if n <= most => Some(n),
        _ => None,
    }
}

impl Library {
    pub(crate) async fn search(
        &self,
        ctx: Ctx,
        req: pb::SearchRequest,
    ) -> Result<pb::SearchResponse> {
        let p = caller(&ctx)?;
        let db = self.docs.db().await?;
        let c = seen_collection(&db, p, &req.collection_id).await?;
        let photos = c.kind == PHOTOS;
        let most = if photos { MOST_PHOTOS } else { MOST };
        let Some(n) = count(req.limit, most, DEFAULT) else {
            return Err(invalid(&format!("limit must be between 1 and {most}.")));
        };
        let query = req.query.trim();
        if query.is_empty() || query.len() > MAX_QUESTION {
            return Err(invalid(&format!(
                "Write what to search for, up to {} KB.",
                MAX_QUESTION >> 10
            )));
        }
        let passages = if photos {
            self.find_photos(&ctx, p, &c, query, n).await?
        } else {
            self.find(&ctx, p, &c, query, n).await?
        };
        Ok(pb::SearchResponse { passages })
    }

    /// The collection's passages in memory, read when they aren't.
    async fn index(&self, c: &tables::Collection) -> Result<Arc<Index>> {
        let stored = Stored::new(self.docs.db().await?, &c.id);
        self.together.indexes.get(&c.id, &stored).await
    }

    /// What was found without what is of a document deleted meanwhile, so
    /// that nobody reads from one once whoever deleted it was told that it is
    /// gone. A model may have taken its time in between.
    async fn still_there<T: Send + 'static>(
        &self,
        c: &tables::Collection,
        mut found: Vec<T>,
        document: fn(&T) -> &str,
    ) -> Result<Vec<T>> {
        if let Some(now) = self.together.indexes.held(&c.id) {
            let size = found.len() * LOOKED_UP;
            let there = move || {
                found.retain(|f| now.holds(document(f)));
                found
            };
            return Ok(work(size, there).await);
        }
        // Others were searched since, and it had to make room for them.
        let ids: Vec<String> = found.iter().map(|f| document(f).to_owned()).collect();
        let there = store::read_of(&self.docs.db().await?, &ids).await?;
        found.retain(|f| there.contains(document(f)));
        Ok(found)
    }

    /// Up to `n` of a collection's passages that best answer the question,
    /// best first.
    pub(super) async fn find(
        &self,
        ctx: &Ctx,
        p: &Principal,
        c: &tables::Collection,
        question: &str,
        n: usize,
    ) -> Result<Vec<pb::Passage>> {
        let model = self.asks.embedding_model(p, &c.embedding_model_id).await?;
        let index = self.index(c).await?;
        if index.is_empty() {
            return Ok(Vec::new());
        }
        let asked = vec![question.to_owned()];
        let by = Asker::Caller(ctx, p);
        let made = self.asks.embed(by, &model, asked, Purpose::Query).await?;
        let vector = made.vectors.into_iter().next().unwrap_or_default();
        let rerank = !c.rerank_model_id.is_empty();
        let keep = if rerank { n.max(RERANKED) } else { n };
        let words = question.to_owned();
        let found = work(index.work(), move || {
            shown(&index, &index.search(&words, &vector, keep))
        })
        .await;
        let found = if rerank && !found.is_empty() {
            self.rerank(ctx, p, c, question, found, n).await?
        } else {
            found
        };
        self.still_there(c, found, |p| &p.document_id).await
    }

    /// Has the collection's re-ranker score the passages found against the
    /// question and gives up to `n` of them, best first, without those
    /// unlikely to answer it; each one's score is its chance of answering.
    async fn rerank(
        &self,
        ctx: &Ctx,
        p: &Principal,
        c: &tables::Collection,
        question: &str,
        mut found: Vec<pb::Passage>,
        n: usize,
    ) -> Result<Vec<pb::Passage>> {
        let model = self.asks.rerank_model(p, &c.rerank_model_id).await;
        let model = model.map_err(|e| {
            gone(e, || {
                format!(
                    "The re-ranker for {} is gone; choose another in its settings, or none.",
                    c.name
                )
            })
        })?;
        let texts = found.iter().map(|p| p.text.clone()).collect();
        let by = Asker::Caller(ctx, p);
        let chances = self.asks.rank(by, &model, question, texts).await?;
        for (p, chance) in found.iter_mut().zip(chances) {
            p.score = chance;
        }
        found.sort_by(|a, b| b.score.total_cmp(&a.score));
        found.retain(|p| p.score >= LEAST_CHANCE);
        found.truncate(n);
        Ok(found)
    }

    /// A photo collection's model, ready to be asked.
    async fn photo_model(
        &self,
        ctx: &Ctx,
        p: &Principal,
        c: &tables::Collection,
    ) -> Result<Rc<Shelved>> {
        let model = self
            .asks
            .media_model(p, &c.embedding_model_id, MATCHES)
            .await;
        let model = model.map_err(|e| {
            gone(e, || {
                format!("The photo search model of {} is gone.", c.name)
            })
        })?;
        let db = self.docs.db().await?;
        self.asks.admit_asker(&db, Asker::Caller(ctx, p)).await?;
        Ok(model)
    }

    /// Up to `n` of a photo collection's photos that best fit the words, best
    /// first, scored by similarity.
    async fn find_photos(
        &self,
        ctx: &Ctx,
        p: &Principal,
        c: &tables::Collection,
        phrase: &str,
        n: usize,
    ) -> Result<Vec<pb::Passage>> {
        if phrase.chars().count() > MAX_PHRASE {
            return Err(invalid(&format!("Describe the photo in at most {MAX_PHRASE} characters; the model reads a short phrase.")));
        }
        let model = self.photo_model(ctx, p, c).await?;
        let index = self.index(c).await?;
        if index.is_empty() {
            return Ok(Vec::new());
        }
        let vector = photos::embed_words(&self.asks, &model, phrase).await?;
        let found = work(index.work(), move || {
            let mut found = index.nearest(&vector, n);
            for s in &mut found {
                s.score = (s.score * 1e4).round() / 1e4;
            }
            shown(&index, &found)
        });
        self.still_there(c, found.await, |p| &p.document_id).await
    }

    /// Gives each photo of a photo collection the label that fits it best.
    pub(super) async fn sort_photos(
        &self,
        ctx: Ctx,
        req: pb::SortPhotosRequest,
    ) -> Result<pb::SortPhotosResponse> {
        let p = caller(&ctx)?;
        let db = self.docs.db().await?;
        let c = seen_collection(&db, p, &req.collection_id).await?;
        if c.kind != PHOTOS {
            return Err(invalid(&format!(
                "{} holds documents; only photos are sorted into labels.",
                c.name
            )));
        }
        let labels = labels(&req.labels)?;
        let model = self.photo_model(&ctx, p, &c).await?;
        let index = self.index(&c).await?;
        let began = Instant::now();
        let (photos, index) = aside(move || (index.unit_vectors(), index)).await;
        let chances = photos::sort(&self.asks, &model, photos, labels).await?;
        let photos = aside(move || sorted(&index, &chances)).await;
        let photos = self.still_there(&c, photos, |p| &p.document_id).await?;
        Ok(pb::SortPhotosResponse {
            photos,
            duration_micros: duration_micros(began.elapsed()),
        })
    }
}

/// The error for a model a collection names that isn't there any more.
pub(super) fn gone(e: Error, why: impl FnOnce() -> String) -> Error {
    if e.code == Code::NOT_FOUND {
        Error::new(failed_precondition(), why())
    } else {
        e
    }
}

/// Passages found, as the API sends them.
fn shown(index: &Index, found: &[Scored]) -> Vec<pb::Passage> {
    let show = |s: &Scored| {
        let (p, document) = index.get(s.at)?;
        Some(pb::Passage {
            id: p.id.to_string(),
            document_id: document.id.to_string(),
            document_name: document.name.to_string(),
            number: p.number,
            text: p.text.to_string(),
            score: s.score,
            start_seconds: p.start,
            end_seconds: p.end,
        })
    };
    found.iter().filter_map(show).collect()
}

fn labels(asked: &[String]) -> Result<Vec<String>> {
    let mut out = Vec::with_capacity(asked.len());
    for l in asked.iter().map(|l| l.trim()) {
        if l.is_empty() {
            return Err(invalid("A label can't be empty."));
        }
        if l.chars().count() > MAX_PHRASE {
            return Err(invalid(&format!(
                "A label can be at most {MAX_PHRASE} characters; the model reads a short phrase."
            )));
        }
        out.push(l.to_owned());
    }
    if !(2..=MAX_LABELS).contains(&out.len()) {
        return Err(invalid(&format!(
            "Give between 2 and {MAX_LABELS} labels to sort the photos into."
        )));
    }
    Ok(out)
}

/// Each photo with its likeliest label, the first of equals, by the
/// photos' names.
fn sorted(index: &Index, chances: &[Vec<f64>]) -> Vec<pb::SortedPhoto> {
    let mut out: Vec<pb::SortedPhoto> = index
        .documents()
        .zip(chances)
        .map(|(d, chances)| {
            let (mut label, mut chance) = (0, f64::NEG_INFINITY);
            for (i, &c) in (0..).zip(chances) {
                if c > chance {
                    (label, chance) = (i, c);
                }
            }
            pb::SortedPhoto {
                document_id: d.id.to_string(),
                document_name: d.name.to_string(),
                label,
                chance: chance as f32,
            }
        })
        .collect();
    out.sort_by(|a, b| {
        let by_name = a.document_name.cmp(&b.document_name);
        by_name.then_with(|| a.document_id.cmp(&b.document_id))
    });
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn counts_have_bounds() {
        for (asked, want) in [
            (0, Some(5)),
            (1, Some(1)),
            (20, Some(20)),
            (21, None),
            (-1, None),
            (i32::MAX, None),
        ] {
            assert_eq!(count(asked, MOST, DEFAULT), want, "{asked}");
        }
    }

    #[test]
    fn labels_are_trimmed_and_checked() {
        let of = |all: &[&str]| {
            let all: Vec<String> = all.iter().map(|l| (*l).to_owned()).collect();
            labels(&all).map_err(|e| e.message)
        };
        assert_eq!(
            of(&["a dress", " a shirt "]).unwrap_or_default(),
            ["a dress", "a shirt"]
        );
        let long = "é".repeat(MAX_PHRASE);
        assert!(of(&["a", &long]).is_ok());
        for bad in [
            &["a"][..],
            &[],
            &["a", " "],
            &["a", &format!("{long}é")],
            &["a"; 65],
        ] {
            assert!(of(bad).is_err(), "{bad:?}");
        }
    }
}
