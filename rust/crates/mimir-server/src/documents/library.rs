// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! The library: a server's collections with what searches them, asks about
//! them and reads what is added. Here are the calls that add and delete;
//! [`super::search`] and [`super::ask`] have the others.
//!
//! These calls change or use what one process keeps in its memory: the
//! reader's queue and the passages ready to be searched. A server with a Go
//! server behind it leaves them to that one.

use std::rc::Rc;

use kakarot::grpcx;
use kakarot::{Ctx, Error, Result, ServerStream};
use mimir_api::mimir::v1 as pb;
use mimir_docs::Kind;
use mimir_store as tables;

use super::service::{
    caller, document_proto, endpoint, invalid, no_collection, no_document, seen_collection,
    seen_document, DocumentService, Documents, MAX_NAME,
};
use super::store::{self, PHOTOS, QUEUED, RUNNING};
use super::Together;
use crate::accounts::service::actor;
use crate::accounts::store::new_id;
use crate::auth::{failed_precondition, internal, Principal};
use crate::predict::Asks;
use crate::webhooks::store::DEFAULT_TEAM;

/// Go's `MaxDocumentBytes`: the largest document taken.
const MAX_BYTES: usize = 64 << 20;
/// The largest photo taken.
const MAX_PHOTO: usize = mimir_arch::media::MAX_BYTES;

/// A server's collections on one core. Whatever answers from them, such as
/// the OpenAI-compatible API, asks through it.
pub struct Library {
    pub(super) docs: Documents,
    pub(super) together: Together,
    pub(super) asks: Rc<Asks>,
}

impl Library {
    pub fn new(docs: Documents, together: Together, asks: Rc<Asks>) -> Rc<Library> {
        Rc::new(Library {
            docs,
            together,
            asks,
        })
    }

    /// Adds the calls that need what the server keeps in its memory.
    pub fn add_calls(self: &Rc<Self>, svc: &grpcx::Service<DocumentService>) {
        svc.unary(
            "DeleteCollection",
            endpoint(self, Library::delete_collection),
        );
        svc.unary("AddDocument", endpoint(self, Library::add_document));
        svc.unary("DeleteDocument", endpoint(self, Library::delete_document));
        svc.unary("Search", endpoint(self, Library::search));
        svc.unary("SortPhotos", endpoint(self, Library::sort_photos));
        let library = self.clone();
        svc.server_stream(
            "Ask",
            ServerStream::new(move |ctx, req| library.ask(ctx, req)),
        );
    }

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
    let most = if takes_photos { MAX_PHOTO } else { MAX_BYTES };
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

#[cfg(test)]
mod tests {
    use super::*;

    fn add(kind: &str, speech: &str, name: &str, bytes: usize) -> Result<(String, Kind)> {
        let c = tables::Collection {
            id: String::new(),
            create_time: store::now(),
            name: "c".into(),
            team_id: None,
            embedding_model_id: String::new(),
            language_model_id: String::new(),
            instructions: String::new(),
            created_by: String::new(),
            kind: kind.into(),
            speech_model_id: speech.into(),
            rerank_model_id: String::new(),
        };
        let req = pb::AddDocumentRequest {
            name: name.into(),
            data: vec![1; bytes],
            ..Default::default()
        };
        checked(&c, &req)
    }

    fn refused(kind: &str, name: &str, bytes: usize) -> String {
        add(kind, "", name, bytes)
            .err()
            .map_or(String::new(), |e| e.message)
    }

    #[test]
    fn files_are_checked_as_go_checks_them() {
        for (name, want) in [
            (" guide.md ", "guide.md"),
            ("C:\\files\\Guide.PDF", "Guide.PDF"),
            ("a/b/notes.txt/", "notes.txt"),
        ] {
            let got = add("documents", "", name, 1).ok();
            assert_eq!(got.map(|(n, _)| n).as_deref(), Some(want));
        }
        let heard = add("documents", "m", "call.wav", 1);
        assert!(matches!(heard, Ok((_, Kind::Audio))));
        for (kind, name, bytes, want) in [
            ("documents", " / ", 1, "Give the file's name, with its extension."),
            ("documents", "", 1, "Give the file's name, with its extension."),
            ("photos", "notes.txt", 1, "notes.txt isn't a photo: a photo collection takes JPG, PNG and GIF files."),
            ("documents", "a.png", 1, "a.png is a photo: put photos in a photo collection, which finds them by words."),
            ("documents", "a.xyz", 1, "a.xyz can't be read: add text (.txt, .md), web pages (.html), Word documents (.docx), PDFs or recordings (.wav, .mp3)."),
            ("documents", "a.wav", 1, "a.wav is a recording: choose a model that writes down recordings in the collection's settings first."),
            ("documents", "a.txt", 0, "a.txt is empty."),
            ("photos", "a.png", MAX_PHOTO + 1, "a.png is more than 20 MB."),
            ("documents", "a.txt", MAX_BYTES + 1, "a.txt is more than 64 MB."),
        ] {
            assert_eq!(refused(kind, name, bytes), want);
        }
    }

    #[test]
    fn long_names_are_cut_before_their_ending() {
        assert_eq!(short_name("a.txt"), "a.txt");
        let long = "é".repeat(120);
        assert_eq!(
            short_name(&format!("{long}.txt")),
            format!("{}….txt", "é".repeat(95))
        );
        let odd = format!("{long}.a-long-ending");
        assert_eq!(short_name(&odd), format!("{}…", "é".repeat(99)));
    }
}
