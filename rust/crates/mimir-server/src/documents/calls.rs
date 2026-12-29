// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! The calls that change what the server keeps in memory of documents: the
//! reader's queue and the passages ready to be searched. A server with a Go
//! server behind it leaves them to that one, which holds both.

use kakarot::{Ctx, Error, Result};
use mimir_api::mimir::v1 as pb;
use mimir_docs::Kind;
use mimir_store as tables;

use super::photos;
use super::service::{caller, document_proto, invalid, no_collection, no_document, MAX_NAME};
use super::service::{seen_collection, seen_document, Documents};
use super::store::{self, PHOTOS, QUEUED, RUNNING};
use super::Together;
use crate::accounts::service::actor;
use crate::accounts::store::new_id;
use crate::auth::{failed_precondition, internal, Principal};
use crate::webhooks::store::DEFAULT_TEAM;

/// Go's `MaxDocumentBytes`: the largest document taken.
const MAX_BYTES: usize = 64 << 20;

/// What these calls are made with on one core.
pub struct Own {
    pub(super) docs: Documents,
    pub(super) together: Together,
}

impl Own {
    pub(super) async fn delete_collection(
        &self,
        ctx: Ctx,
        req: pb::DeleteCollectionRequest,
    ) -> Result<pb::DeleteCollectionResponse> {
        let p = caller(&ctx)?.clone();
        let db = self.docs.db().await?;
        let c = seen_collection(&db, &p, &req.id).await?;
        let (docs, together) = (self.docs.clone(), self.together.clone());
        to_its_end(async move {
            let deleted = store::delete_collection(&db, &docs.data, &c.id).await;
            // It is gone even when its files couldn't be deleted.
            together.indexes.forget(&c.id);
            if !deleted? {
                return Err(no_collection());
            }
            let record = &docs.record;
            record.audit(&p, "collection.delete", &c.name, "").await;
            Ok(pb::DeleteCollectionResponse::default())
        })
        .await
    }

    pub(super) async fn add_document(
        &self,
        ctx: Ctx,
        req: pb::AddDocumentRequest,
    ) -> Result<pb::AddDocumentResponse> {
        let p = caller(&ctx)?.clone();
        let db = self.docs.db().await?;
        let c = seen_collection(&db, &p, &req.collection_id).await?;
        let (name, kind) = checked(&c, &req)?;
        let mut row = queued(&p, &c, &name, kind, req.data.len());
        let (docs, together) = (self.docs.clone(), self.together.clone());
        to_its_end(async move {
            store::add_document(&db, &docs.data, &mut row, req.data).await?;
            let to = format!("to {}", c.name);
            docs.record.audit(&p, "document.add", &row.name, &to).await;
            together.added.kick();
            Ok(pb::AddDocumentResponse {
                document: Some(document_proto(&row)),
            })
        })
        .await
    }

    pub(super) async fn delete_document(
        &self,
        ctx: Ctx,
        req: pb::DeleteDocumentRequest,
    ) -> Result<pb::DeleteDocumentResponse> {
        let p = caller(&ctx)?.clone();
        let db = self.docs.db().await?;
        let (d, c) = seen_document(&db, &p, &req.id).await?;
        if d.status == RUNNING {
            return Err(Error::new(
                failed_precondition(),
                "The document is being read; delete it when that's done.",
            ));
        }
        let (docs, together) = (self.docs.clone(), self.together.clone());
        to_its_end(async move {
            let deleted = store::delete_document(&db, &docs.data, &d).await;
            // Its passages are gone even when its file couldn't be deleted.
            together.indexes.forget(&c.id);
            if !deleted? {
                return Err(no_document());
            }
            let from = format!("from {}", c.name);
            let record = &docs.record;
            record.audit(&p, "document.delete", &d.name, &from).await;
            Ok(pb::DeleteDocumentResponse::default())
        })
        .await
    }
}

/// Does a change to its end even when the caller leaves part way, so a file
/// and its row come and go together.
async fn to_its_end<T: 'static>(
    change: impl std::future::Future<Output = Result<T>> + 'static,
) -> Result<T> {
    match kinetio::spawn(change).await {
        Ok(done) => done,
        Err(e) => Err(internal("change documents", e)),
    }
}

/// The document's row, waiting to be read.
fn queued(
    p: &Principal,
    c: &tables::Collection,
    name: &str,
    kind: Kind,
    bytes: usize,
) -> tables::Document {
    let team = if p.team().is_empty() {
        DEFAULT_TEAM
    } else {
        p.team()
    };
    tables::Document {
        id: new_id(),
        create_time: store::now(),
        name: short_name(name),
        team_id: Some(team.to_owned()),
        collection_id: c.id.clone(),
        kind: kind.name().to_owned(),
        bytes: i64::try_from(bytes).unwrap_or(i64::MAX),
        status: QUEUED,
        error: String::new(),
        passages: 0,
        created_by: actor(p),
        end_time: None,
    }
}

/// The name of a file to add and how it is read, or why it can't be added.
fn checked(c: &tables::Collection, req: &pb::AddDocumentRequest) -> Result<(String, Kind)> {
    let whole = req.name.trim().replace('\\', "/");
    let name = whole.trim_end_matches('/').rsplit('/').next();
    let name = name.filter(|n| !n.is_empty() && *n != ".");
    let Some(name) = name else {
        return Err(invalid("Give the file's name, with its extension."));
    };
    let takes_photos = c.kind == PHOTOS;
    let kind = match (Kind::of_file(name), takes_photos) {
        (Some(Kind::Photo), true) => Kind::Photo,
        (_, true) => {
            return Err(invalid(&format!("{name} isn't a photo: a photo collection takes JPG, PNG and GIF files.")))
        }
        (Some(Kind::Photo), false) => {
            return Err(invalid(&format!("{name} is a photo: put photos in a photo collection, which finds them by words.")))
        }
        (None, false) => {
            return Err(invalid(&format!("{name} can't be read: add text (.txt, .md), web pages (.html), Word documents (.docx), PDFs or recordings (.wav, .mp3).")))
        }
        (Some(Kind::Audio), false) if c.speech_model_id.is_empty() => {
            return Err(invalid(&format!("{name} is a recording: choose a model that writes down recordings in the collection's settings first.")))
        }
        (Some(kind), false) => kind,
    };
    let most = if takes_photos {
        photos::MAX_BYTES
    } else {
        MAX_BYTES
    };
    if req.data.is_empty() {
        return Err(invalid(&format!("{name} is empty.")));
    }
    if req.data.len() > most {
        return Err(invalid(&format!("{name} is more than {} MB.", most >> 20)));
    }
    Ok((name.to_owned(), kind))
}

/// Keeps a file name within a name's length, cutting before the extension.
/// Go's `shortName`.
fn short_name(name: &str) -> String {
    let count = |s: &str| s.chars().count();
    if count(name) <= MAX_NAME {
        return name.to_owned();
    }
    let (stem, ending) = match name.rfind('.').and_then(|at| name.split_at_checked(at)) {
        Some((stem, ending)) if count(ending) <= 10 => (stem, ending),
        _ => (name, ""),
    };
    let keep = MAX_NAME.saturating_sub(count(ending) + 1);
    let mut out: String = stem.chars().take(keep).collect();
    out.push('…');
    out.push_str(ending);
    out
}
