// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! Finding the passages of a collection that answer a question, and the
//! photos that fit a few words or the label each fits best (`Search` and
//! `SortPhotos` in internal/api's documents.go and collection_media.go).

use std::sync::Arc;
use std::time::Instant;

use kakarot::{Code, Ctx, Error, Result};
use mimir_api::mimir::v1 as pb;
use mimir_runtime::Purpose;
use mimir_store as tables;
use stormbreaker::driver::postgres::AsyncPgDb;

use super::calls::Own;
use super::index::Index;
use super::service::{caller, invalid, seen_collection, MATCHES};
use super::store::{self, PHOTOS};
use super::words::Scored;
use super::asks;
use crate::asking::Ready;
use crate::auth::failed_precondition;
use crate::files::{aside, work};

/// How many passages a search gives when it doesn't say.
const DEFAULT: usize = 5;
/// The most a search gives, of documents and of photos.
const MOST: usize = 20;
const MOST_PHOTOS: usize = 60;
/// Go's `maxPrompt`: the longest question, in bytes.
pub(super) const MAX_QUESTION: usize = 64 << 10;
/// How many passages the search finds are given to a collection's re-ranker,
/// which puts the ones that answer the question best first.
const RERANKED: usize = 20;
/// The least chance of answering the question a re-ranker may give a
/// passage for it to be used.
const LEAST_CHANCE: f64 = 0.1;
/// The most characters words for a photo take; the model reads a short
/// phrase.
const MAX_PHRASE: usize = 300;
/// Go's `MaxSortLabels`: the most labels photos are sorted into.
const MAX_LABELS: usize = 64;

/// A count a request asks for, or `otherwise` when it leaves it out;
/// `None` when it is out of bounds.
pub(super) fn count(asked: i32, most: usize, otherwise: usize) -> Option<usize> {
    match usize::try_from(asked).ok()? {
        0 => Some(otherwise),
        n if n <= most => Some(n),
        _ => None,
    }
}

impl Own {
    pub(super) async fn search(
        &self,
        ctx: Ctx,
        req: pb::SearchRequest,
    ) -> Result<pb::SearchResponse> {
        let db = self.docs.db().await?;
        let c = seen_collection(&db, caller(&ctx)?, &req.collection_id).await?;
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
            self.find_photos(&ctx, &db, &c, query, n).await?
        } else {
            self.find(&ctx, &db, &c, query, n).await?
        };
        Ok(pb::SearchResponse { passages })
    }

    /// The collection's passages in memory, read when they aren't.
    async fn index(&self, db: &AsyncPgDb, collection: &str) -> Result<Arc<Index>> {
        let read = || store::load_index(db, collection);
        self.together.indexes.get(collection, read).await
    }

    /// Up to `n` of a collection's passages that best answer the question,
    /// best first. Go's `search`.
    pub(super) async fn find(
        &self,
        ctx: &Ctx,
        db: &AsyncPgDb,
        c: &tables::Collection,
        question: &str,
        n: usize,
    ) -> Result<Vec<pb::Passage>> {
        let model = self.asks.embedding_model(ctx, &c.embedding_model_id).await?;
        let index = self.index(db, &c.id).await?;
        if index.is_empty() {
            return Ok(Vec::new());
        }
        let asked = vec![question.to_owned()];
        let made = self.asks.embed(ctx, &model, asked, Purpose::Query).await?;
        let vector = made.vectors.into_iter().next().unwrap_or_default();
        let rerank = !c.rerank_model_id.is_empty();
        let keep = if rerank { n.max(RERANKED) } else { n };
        let words = question.to_owned();
        let found = work(index.work(), move || {
            shown(&index, &index.search(&words, &vector, keep))
        })
        .await;
        if !rerank || found.is_empty() {
            return Ok(found);
        }
        self.rerank(ctx, c, question, found, n).await
    }

    /// Has the collection's re-ranker score the passages found against the
    /// question and gives up to `n` of them, best first, without those
    /// unlikely to answer it; each one's score is its chance of answering.
    async fn rerank(
        &self,
        ctx: &Ctx,
        c: &tables::Collection,
        question: &str,
        mut found: Vec<pb::Passage>,
        n: usize,
    ) -> Result<Vec<pb::Passage>> {
        let model = self.asks.rerank_model(ctx, &c.rerank_model_id).await;
        let model = model.map_err(|e| {
            gone(e, || format!("The re-ranker for {} is gone; choose another in its settings, or none.", c.name))
        })?;
        let texts = found.iter().map(|p| p.text.clone()).collect();
        let chances = self.asks.rank(ctx, &model, question, texts).await?;
        for (p, chance) in found.iter_mut().zip(chances) {
            p.score = chance;
        }
        found.sort_by(|a, b| b.score.total_cmp(&a.score));
        found.retain(|p| p.score >= LEAST_CHANCE);
        found.truncate(n);
        Ok(found)
    }

    /// A photo collection's model, ready to be asked: Go's `photoModel`.
    async fn photo_model(&self, ctx: &Ctx, c: &tables::Collection) -> Result<Ready> {
        let model = self.asks.media_model(ctx, &c.embedding_model_id, MATCHES).await;
        model.map_err(|e| gone(e, || format!("The photo search model of {} is gone.", c.name)))
    }

    /// Up to `n` of a photo collection's photos that best fit the words,
    /// best first, scored by similarity. Go's `searchPhotos`.
    async fn find_photos(
        &self,
        ctx: &Ctx,
        db: &AsyncPgDb,
        c: &tables::Collection,
        phrase: &str,
        n: usize,
    ) -> Result<Vec<pb::Passage>> {
        if phrase.chars().count() > MAX_PHRASE {
            return Err(invalid(&format!("Describe the photo in at most {MAX_PHRASE} characters; the model reads a short phrase.")));
        }
        let model = self.photo_model(ctx, c).await?;
        let index = self.index(db, &c.id).await?;
        if index.is_empty() {
            return Ok(Vec::new());
        }
        let vector = asks::phrase(self.asks.engine(), &model, phrase.to_owned()).await?;
        let found = work(index.work(), move || {
            let mut found = index.compare(&vector, n);
            for s in &mut found {
                s.score = (s.score * 1e4).round() / 1e4;
            }
            shown(&index, &found)
        });
        Ok(found.await)
    }

    /// Gives each photo of a photo collection the label that fits it best.
    pub(super) async fn sort_photos(
        &self,
        ctx: Ctx,
        req: pb::SortPhotosRequest,
    ) -> Result<pb::SortPhotosResponse> {
        let db = self.docs.db().await?;
        let c = seen_collection(&db, caller(&ctx)?, &req.collection_id).await?;
        if c.kind != PHOTOS {
            return Err(invalid(&format!("{} holds documents; only photos are sorted into labels.", c.name)));
        }
        let labels = labels(&req.labels)?;
        let model = self.photo_model(&ctx, &c).await?;
        let index = self.index(&db, &c.id).await?;
        let began = Instant::now();
        let (photos, index) = aside(move || (index.unit_vectors(), index)).await;
        let chances = asks::sort(self.asks.engine(), &model, photos, labels).await?;
        let photos = aside(move || sorted(&index, &chances)).await;
        Ok(pb::SortPhotosResponse {
            photos,
            duration_micros: i64::try_from(began.elapsed().as_micros()).unwrap_or(i64::MAX),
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
            return Err(invalid(&format!("A label can be at most {MAX_PHRASE} characters; the model reads a short phrase.")));
        }
        out.push(l.to_owned());
    }
    if !(2..=MAX_LABELS).contains(&out.len()) {
        return Err(invalid(&format!("Give between 2 and {MAX_LABELS} labels to sort the photos into.")));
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
        let key = |p: &pb::SortedPhoto| (p.document_name.clone(), p.document_id.clone());
        key(a).cmp(&key(b))
    });
    out
}
