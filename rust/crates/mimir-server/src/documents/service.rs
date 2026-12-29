// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! `DocumentService`, answered as internal/api's documents.go and
//! collection_media.go answer it. Here are the calls that are the server's
//! own records and files: listing, viewing, making and changing
//! collections, and viewing documents, their passages, files and
//! thumbnails.
//!
//! The others are in [`super::calls`], [`super::search`] and
//! [`super::ask`]. While a Go server is behind this one they stay with it,
//! which holds what they need in its memory: `AddDocument` wakes its
//! document reader, `DeleteDocument` and `DeleteCollection` drop the
//! passages its searches keep in memory, and `Search`, `Ask` and
//! `SortPhotos` embed, rank and write with its models.

use std::collections::{HashMap, HashSet};
use std::rc::Rc;

use kakarot::grpcx::{self, Named};
use kakarot::{Code, Ctx, Endpoint, Error, Result};
use mimir_api::mimir::v1 as pb;
use mimir_store as tables;
use stormbreaker::driver::postgres::AsyncPgDb;

use super::calls::Own;
use super::store::{self, DOCUMENTS, PHOTOS};
use super::{mime, Together};
use crate::accounts::service::{actor, timestamp, valid_id, Recorder};
use crate::accounts::store::new_id;
use crate::auth::{self, internal, Guard, Principal};
use crate::datasets::{archs, store as datasets};
use crate::db::Database;
use crate::front::pass_to_go;
use crate::text::go_quote;
use crate::webhooks::store::DEFAULT_TEAM;

kakarot::grpc_service!(pub DocumentService = "mimir.v1.DocumentService");

/// Go's `store.MaxName`: the most characters of a name.
pub(super) const MAX_NAME: usize = 100;
/// Go's `maxInstructions`, in characters.
const MAX_INSTRUCTIONS: usize = 8000;
/// Go's `MaxThumbnails`: the most thumbnails one call asks for.
const MAX_THUMBNAILS: usize = 100;

/// What a model answers, as package arch names it.
pub(super) const WRITTEN: &str = "text";
pub(super) const EMBEDDINGS: &str = "embeddings";
pub(super) const RELEVANCE: &str = "relevance";
pub(super) const TRANSCRIPT: &str = "transcript";
pub(super) const MATCHES: &str = "matches";

/// What the document calls read from.
#[derive(Clone)]
pub struct Documents {
    db: Database,
    pub(super) record: Recorder,
    /// The data folder (`-data`): its documents/ holds the files.
    pub(super) data: String,
    /// Whether the server runs models itself (`-role standalone`). When it
    /// doesn't, collections' models are refused, by the Go server while
    /// there is one behind this.
    standalone: bool,
    alone: bool,
}

impl Documents {
    pub fn new(db: Database, record: Recorder, data: String, standalone: bool) -> Documents {
        Documents {
            db,
            record,
            data,
            standalone,
            alone: false,
        }
    }

    /// With no Go server behind it: every call is answered here.
    pub fn alone(self) -> Documents {
        Documents {
            alone: true,
            ..self
        }
    }

    /// Adds the calls that need what the server keeps in its memory.
    pub fn add_own_calls(&self, svc: &grpcx::Service<DocumentService>, together: Together) {
        let s = Rc::new(Own {
            docs: self.clone(),
            together,
        });
        svc.unary("DeleteCollection", endpoint(&s, Own::delete_collection));
        svc.unary("AddDocument", endpoint(&s, Own::add_document));
        svc.unary("DeleteDocument", endpoint(&s, Own::delete_document));
    }

    pub(super) async fn db(&self) -> Result<AsyncPgDb> {
        self.db.get().await.map_err(|e| internal("database", e))
    }

    /// The service, behind `guard`.
    pub fn service(&self, guard: &Guard) -> grpcx::Service<DocumentService> {
        let s = Rc::new(self.clone());
        let svc = grpcx::Service::<DocumentService>::new(&[]);
        svc.intercept(guard.interceptor());
        svc.unary("ListCollections", endpoint(&s, Documents::list_collections));
        svc.unary("GetCollection", endpoint(&s, Documents::get_collection));
        svc.unary(
            "CreateCollection",
            endpoint(&s, Documents::create_collection),
        );
        svc.unary(
            "UpdateCollection",
            endpoint(&s, Documents::update_collection),
        );
        svc.unary("GetDocument", endpoint(&s, Documents::get_document));
        svc.unary(
            "GetDocumentFile",
            endpoint(&s, Documents::get_document_file),
        );
        svc.unary("GetThumbnails", endpoint(&s, Documents::get_thumbnails));
        svc
    }

    async fn list_collections(
        &self,
        ctx: Ctx,
        _req: pb::ListCollectionsRequest,
    ) -> Result<pb::ListCollectionsResponse> {
        let p = caller(&ctx)?;
        let db = self.db().await?;
        let cs = store::list_collections(&db, p.team()).await?;
        let names = model_names(&db, p).await?;
        let docs = store::team_documents(&db, p.team()).await?;
        let mut res = pb::ListCollectionsResponse::default();
        let mut at: HashMap<String, usize> = HashMap::new();
        for c in &cs {
            if !names.contains_key(&c.embedding_model_id) {
                continue; // a model outside the caller's access
            }
            at.insert(c.id.clone(), res.collections.len());
            res.collections.push(collection_proto(c, &names));
        }
        for d in &docs {
            if let Some(out) = at
                .get(&d.collection_id)
                .and_then(|&i| res.collections.get_mut(i))
            {
                out.documents += 1;
                out.passages += d.passages;
                out.bytes += d.bytes;
            }
        }
        Ok(res)
    }

    async fn get_collection(
        &self,
        ctx: Ctx,
        req: pb::GetCollectionRequest,
    ) -> Result<pb::GetCollectionResponse> {
        let p = caller(&ctx)?;
        let db = self.db().await?;
        let c = seen_collection(&db, p, &req.id).await?;
        let docs = store::list_documents(&db, &c.id).await?;
        let names = model_names(&db, p).await?;
        let mut out = collection_proto(&c, &names);
        let mut documents = Vec::with_capacity(docs.len());
        for d in &docs {
            out.documents += 1;
            out.passages += d.passages;
            out.bytes += d.bytes;
            documents.push(document_proto(d));
        }
        Ok(pb::GetCollectionResponse {
            collection: Some(out),
            documents,
        })
    }

    async fn create_collection(
        &self,
        ctx: Ctx,
        req: pb::CreateCollectionRequest,
    ) -> Result<pb::CreateCollectionResponse> {
        let p = caller(&ctx)?;
        if !self.standalone && !self.alone {
            return Err(pass_to_go(
                &ctx,
                "Collections are made by the Go server when it leaves models to workers.",
            ));
        }
        let name = parse_name(&req.name)?;
        let instructions = collection_instructions(&req.instructions)?;
        let db = self.db().await?;
        let team = if p.team().is_empty() {
            DEFAULT_TEAM
        } else {
            p.team()
        };
        let mut c = tables::Collection {
            id: String::new(),
            create_time: store::now(),
            name,
            team_id: Some(team.to_owned()),
            embedding_model_id: String::new(),
            language_model_id: String::new(),
            instructions,
            created_by: actor(p),
            kind: if req.kind.is_empty() {
                DOCUMENTS.to_owned()
            } else {
                req.kind.clone()
            },
            speech_model_id: String::new(),
            rerank_model_id: String::new(),
        };
        let mut names: HashMap<String, String> = HashMap::new();
        let customs = datasets::customs(&db).await?;
        let m = Models {
            db: &db,
            p,
            customs: &customs,
            local: self.standalone,
        };
        match c.kind.as_str() {
            DOCUMENTS => {
                let emb = m.embedding(&req.embedding_model_id).await?;
                if req.language_model_id.is_empty() && !m.answers(&emb, WRITTEN) {
                    return Err(invalid(&format!(
                        "Choose a language model to write the answers; {} only finds the passages.",
                        emb.name
                    )));
                }
                let lm_ref = if req.language_model_id.is_empty() {
                    &emb.id
                } else {
                    &req.language_model_id
                };
                let lm = m.language(lm_ref).await?;
                let speech = m.speech(&req.speech_model_id).await?;
                c.embedding_model_id = emb.id.clone();
                c.language_model_id = lm.id.clone();
                names.insert(emb.id, emb.name);
                names.insert(lm.id, lm.name);
                if let Some(s) = speech {
                    c.speech_model_id = s.id.clone();
                    names.insert(s.id, s.name);
                }
                if !req.rerank_model_id.is_empty() {
                    let r = m.reranker(&req.rerank_model_id).await?;
                    c.rerank_model_id = r.id.clone();
                    names.insert(r.id, r.name);
                }
            }
            PHOTOS => {
                if !req.language_model_id.is_empty()
                    || !req.speech_model_id.is_empty()
                    || !req.rerank_model_id.is_empty()
                    || !c.instructions.is_empty()
                {
                    return Err(invalid(PHOTOS_HAVE_NO_MODELS));
                }
                let emb = m.get(&req.embedding_model_id).await?;
                m.check_media(&emb, MATCHES)?;
                c.embedding_model_id = emb.id.clone();
                names.insert(emb.id, emb.name);
            }
            _ => return Err(invalid("A collection holds documents or photos.")),
        }
        c.id = new_id();
        store::create_collection(&db, &mut c).await?;
        self.record.audit(p, "collection.create", &c.name, "").await;
        Ok(pb::CreateCollectionResponse {
            collection: Some(collection_proto(&c, &names)),
        })
    }

    async fn update_collection(
        &self,
        ctx: Ctx,
        req: pb::UpdateCollectionRequest,
    ) -> Result<pb::UpdateCollectionResponse> {
        let p = caller(&ctx)?;
        if !self.standalone && !self.alone {
            return Err(pass_to_go(
                &ctx,
                "Collections are changed by the Go server when it leaves models to workers.",
            ));
        }
        let db = self.db().await?;
        let mut c = seen_collection(&db, p, &req.id).await?;
        let name = parse_name(&req.name)?;
        let instructions = collection_instructions(&req.instructions)?;
        c.name = name;
        let customs = datasets::customs(&db).await?;
        let m = Models {
            db: &db,
            p,
            customs: &customs,
            local: self.standalone,
        };
        let photos = c.kind == PHOTOS;
        if photos {
            if !req.language_model_id.is_empty()
                || req
                    .speech_model_id
                    .as_deref()
                    .is_some_and(|s| !s.is_empty())
                || !instructions.is_empty()
            {
                return Err(invalid("A photo collection is found by words; it has no model that answers or writes down recordings, and no instructions."));
            }
        } else {
            let lm_ref = if req.language_model_id.is_empty() {
                c.language_model_id.clone()
            } else {
                req.language_model_id.clone()
            };
            let lm = m.language(&lm_ref).await?;
            c.language_model_id = lm.id;
            c.instructions = instructions;
            if let Some(id) = &req.speech_model_id {
                c.speech_model_id = m.speech(id).await?.map(|s| s.id).unwrap_or_default();
            }
        }
        if let Some(id) = req
            .rerank_model_id
            .as_ref()
            .filter(|id| **id != c.rerank_model_id)
        {
            if photos {
                return Err(invalid(PHOTOS_HAVE_NO_MODELS));
            }
            c.rerank_model_id = String::new();
            if !id.is_empty() {
                c.rerank_model_id = m.reranker(id).await?.id;
            }
        }
        if !store::update_collection(&db, &c).await? {
            return Err(no_collection());
        }
        self.record.audit(p, "collection.update", &c.name, "").await;
        let names = model_names(&db, p).await?;
        Ok(pb::UpdateCollectionResponse {
            collection: Some(collection_proto(&c, &names)),
        })
    }

    async fn get_document(
        &self,
        ctx: Ctx,
        req: pb::GetDocumentRequest,
    ) -> Result<pb::GetDocumentResponse> {
        let p = caller(&ctx)?;
        let db = self.db().await?;
        let (d, _) = seen_document(&db, p, &req.id).await?;
        let mut res = pb::GetDocumentResponse {
            document: Some(document_proto(&d)),
            passages: Vec::new(),
        };
        if req.passages {
            res.passages = store::document_passages(&db, &d.id)
                .await?
                .into_iter()
                .map(|r| pb::Passage {
                    id: r.id,
                    document_id: r.document_id,
                    document_name: d.name.clone(),
                    number: r.number,
                    text: r.text,
                    score: 0.0,
                    start_seconds: r.start_seconds,
                    end_seconds: r.end_seconds,
                })
                .collect();
        }
        Ok(res)
    }

    async fn get_document_file(
        &self,
        ctx: Ctx,
        req: pb::GetDocumentFileRequest,
    ) -> Result<pb::GetDocumentFileResponse> {
        let p = caller(&ctx)?;
        let db = self.db().await?;
        let (d, _) = seen_document(&db, p, &req.id).await?;
        let path = store::document_path(&self.data, &d.collection_id, &d.id);
        let data = match crate::files::read(&path).await {
            Ok(b) => b,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                return Err(Error::new(Code::NOT_FOUND, "The document's file is gone."))
            }
            Err(e) => return Err(internal("read document", e)),
        };
        Ok(pb::GetDocumentFileResponse {
            content_type: mime::content_type(&d.name),
            name: d.name,
            data,
        })
    }

    async fn get_thumbnails(
        &self,
        ctx: Ctx,
        req: pb::GetThumbnailsRequest,
    ) -> Result<pb::GetThumbnailsResponse> {
        let p = caller(&ctx)?;
        if req.document_ids.len() > MAX_THUMBNAILS {
            return Err(invalid(&format!(
                "Ask for at most {MAX_THUMBNAILS} thumbnails at once."
            )));
        }
        let db = self.db().await?;
        let mut out = pb::GetThumbnailsResponse::default();
        let mut seen = HashSet::new();
        for id in &req.document_ids {
            if !seen.insert(id.as_str()) {
                continue;
            }
            let d = match seen_document(&db, p, id).await {
                Ok((d, _)) => d,
                Err(e) if e.code == Code::NOT_FOUND => continue,
                Err(e) => return Err(e),
            };
            let path = store::thumbnail_path(&self.data, &d.collection_id, &d.id);
            let Ok(jpg) = crate::files::read(path).await else {
                continue; // not read yet, or not a photo
            };
            out.thumbnails.push(pb::Thumbnail {
                document_id: d.id,
                jpg,
            });
        }
        Ok(out)
    }
}

const PHOTOS_HAVE_NO_MODELS: &str = "A photo collection is found by words; it has no model that answers, writes down recordings or re-ranks, and no instructions.";

/// Reads and checks the models a collection names, as internal/api's
/// `get`, `searchModel`, `LanguageModel` and `checkMedia` do.
struct Models<'a> {
    db: &'a AsyncPgDb,
    p: &'a Principal,
    /// The model types people described, as the Go server holds them.
    customs: &'a [archs::Trait],
    /// Whether this server runs models itself.
    local: bool,
}

/// Why nothing of a kind of model can be asked on a server that leaves
/// running models to workers.
pub(super) fn not_here(which: &str) -> Error {
    Error::new(Code::UNAVAILABLE, format!("{which} run on the console itself, and this server leaves running models to workers. Start it as standalone to use them."))
}

impl Models<'_> {
    /// What the model's type answers, or "" for a type no one knows. Go's
    /// `arch.Lookup(...).Answers()`.
    fn answers_of(&self, m: &tables::MlModel) -> &str {
        archs::BUILT_IN
            .iter()
            .chain(self.customs.iter())
            .find(|a| a.name == m.architecture)
            .map(|a| a.answers.as_str())
            .unwrap_or("")
    }

    fn answers(&self, m: &tables::MlModel, want: &str) -> bool {
        self.answers_of(m) == want
    }

    /// A model of the caller's team they may use; any other reads as
    /// missing. Go's `get` (and `getForAnswer`).
    async fn get(&self, id: &str) -> Result<tables::MlModel> {
        if !valid_id(id) {
            return Err(not_found(id));
        }
        match store::get_model(self.db, id).await? {
            Some(m)
                if m.team_id.as_deref().unwrap_or("") == self.p.team()
                    && self.p.access.allows(&m.id) =>
            {
                Ok(m)
            }
            _ => Err(not_found(id)),
        }
    }

    /// The model `r`, an id or the name apps send, when it answers as one
    /// of `want`. Go's `searchModel`.
    async fn search_model(&self, r: &str, want: &[&str], what: &str) -> Result<tables::MlModel> {
        let wanted = |m: &tables::MlModel| want.contains(&self.answers_of(m));
        let m = if valid_id(r) {
            self.get(r).await?
        } else {
            let all = store::team_models(self.db, self.p.team()).await?;
            let mut found: Vec<tables::MlModel> = all
                .into_iter()
                .filter(|c| wanted(c) && self.p.access.allows(&c.id) && api_name(&c.name) == r)
                .collect();
            match found.len() {
                0 => {
                    return Err(Error::new(
                        Code::NOT_FOUND,
                        format!("There's no model called {r} that this key may use for this; it must be {what}."),
                    ))
                }
                1 => found.remove(0),
                _ => {
                    return Err(invalid(&format!(
                        "Several models are called {r}; send the model's id instead."
                    )))
                }
            }
        };
        if !wanted(&m) {
            return Err(invalid(&format!("{} isn't {what}.", m.name)));
        }
        if !self.local {
            return Err(not_here("Models that search documents"));
        }
        Ok(m)
    }

    /// Go's `EmbeddingModel`: an embedding model, or a language model.
    async fn embedding(&self, r: &str) -> Result<tables::MlModel> {
        self.search_model(
            r,
            &[EMBEDDINGS, WRITTEN],
            "an embedding model or a language model",
        )
        .await
    }

    /// Go's `RerankModel`.
    async fn reranker(&self, r: &str) -> Result<tables::MlModel> {
        self.search_model(r, &[RELEVANCE], "a search re-ranker")
            .await
    }

    /// Go's `LanguageModel`: by id, or by the name apps send.
    async fn language(&self, r: &str) -> Result<tables::MlModel> {
        let m = if valid_id(r) {
            self.get(r).await?
        } else {
            let all = store::team_models(self.db, self.p.team()).await?;
            let mut found: Vec<tables::MlModel> = all
                .into_iter()
                .filter(|c| {
                    self.answers(c, WRITTEN)
                        && self.p.access.allows(&c.id)
                        && api_name(&c.name) == r
                })
                .collect();
            match found.len() {
                0 => {
                    return Err(Error::new(
                        Code::NOT_FOUND,
                        format!("There's no language model called {r} that this key may use."),
                    ))
                }
                1 => found.remove(0),
                _ => {
                    return Err(invalid(&format!(
                        "Several models are called {r}; send the model's id instead."
                    )))
                }
            }
        };
        if !self.answers(&m, WRITTEN) {
            return Err(invalid(&format!(
                "{} isn't a language model: ask it with Predict.",
                m.name
            )));
        }
        if !self.local {
            return Err(not_here("Language models"));
        }
        Ok(m)
    }

    /// Go's `collectionSpeech`: the speech model `id`, or none for "".
    async fn speech(&self, id: &str) -> Result<Option<tables::MlModel>> {
        if id.is_empty() {
            return Ok(None);
        }
        let m = self.get(id).await?;
        self.check_media(&m, TRANSCRIPT)?;
        Ok(Some(m))
    }

    /// Go's `checkMedia`.
    fn check_media(&self, m: &tables::MlModel, want: &str) -> Result<()> {
        if self.answers(m, want) {
            if self.local {
                return Ok(());
            }
            let kind = mimir_arch::lookup(&m.architecture).map_or("", |a| a.title.as_str());
            return Err(not_here(&format!("{kind} models")));
        }
        let what = match want {
            TRANSCRIPT => "a speech to text model",
            MATCHES => "a photo search model",
            _ => "",
        };
        Err(invalid(&format!("{} isn't {what}.", m.name)))
    }
}

/// The names of the models the caller may see, by id. Go's `modelNames`.
async fn model_names(db: &AsyncPgDb, p: &Principal) -> Result<HashMap<String, String>> {
    Ok(store::team_models(db, p.team())
        .await?
        .into_iter()
        .filter(|m| p.access.allows(&m.id))
        .map(|m| (m.id, m.name))
        .collect())
}

/// A collection the caller may see: one of their team's, whose embedding
/// model they may use. Others read as missing. Go's `getCollection`.
pub(super) async fn seen_collection(
    db: &AsyncPgDb,
    p: &Principal,
    id: &str,
) -> Result<tables::Collection> {
    if !valid_id(id) {
        return Err(no_collection());
    }
    match store::get_collection(db, id).await? {
        Some(c)
            if c.team_id.as_deref().unwrap_or("") == p.team()
                && p.access.allows(&c.embedding_model_id) =>
        {
            Ok(c)
        }
        _ => Err(no_collection()),
    }
}

/// A document in a collection the caller may see, and the collection. Go's `getDocument`:
/// when its collection can't be read, for any reason, it is missing.
pub(super) async fn seen_document(
    db: &AsyncPgDb,
    p: &Principal,
    id: &str,
) -> Result<(tables::Document, tables::Collection)> {
    if !valid_id(id) {
        return Err(no_document());
    }
    let Some(d) = store::get_document(db, id).await? else {
        return Err(no_document());
    };
    match seen_collection(db, p, &d.collection_id).await {
        Ok(c) => Ok((d, c)),
        Err(_) => Err(no_document()),
    }
}

/// Go's `store.ParseName("collection", ...)`.
fn parse_name(s: &str) -> Result<String> {
    let s = s.trim();
    if s.is_empty() || s.chars().count() > MAX_NAME {
        return Err(invalid(&format!(
            "Give the collection a name of up to {MAX_NAME} characters."
        )));
    }
    Ok(s.to_owned())
}

/// Go's `collectionInstructions`.
fn collection_instructions(s: &str) -> Result<String> {
    let s = s.trim();
    if s.chars().count() > MAX_INSTRUCTIONS {
        return Err(invalid(&format!(
            "Instructions can be at most {MAX_INSTRUCTIONS} characters."
        )));
    }
    Ok(s.to_owned())
}

/// What apps send for a model or collection to the OpenAI-compatible API:
/// its name in lower case, with dashes for spaces and other signs. Go's
/// `APIName`.
pub fn api_name(name: &str) -> String {
    let mut out = String::new();
    let mut dash = false;
    for c in name.chars().map(go_lower) {
        if c.is_ascii_lowercase() || c.is_ascii_digit() || c == '.' {
            out.push(c);
            dash = false;
        } else if !dash {
            out.push('-');
            dash = true;
        }
    }
    out.trim_matches(['-', '.']).to_owned()
}

/// Go's `unicode.ToLower`: one letter for one.
fn go_lower(c: char) -> char {
    if c == '\u{130}' {
        return 'i';
    }
    let mut l = c.to_lowercase();
    match (l.next(), l.next()) {
        (Some(one), None) => one,
        _ => c,
    }
}

fn collection_proto(c: &tables::Collection, names: &HashMap<String, String>) -> pb::Collection {
    let name = |id: &str| names.get(id).cloned().unwrap_or_default();
    pb::Collection {
        id: c.id.clone(),
        name: c.name.clone(),
        api_name: api_name(&c.name),
        embedding_model_id: c.embedding_model_id.clone(),
        embedding_model_name: name(&c.embedding_model_id),
        language_model_id: c.language_model_id.clone(),
        language_model_name: name(&c.language_model_id),
        instructions: c.instructions.clone(),
        documents: 0,
        passages: 0,
        bytes: 0,
        created_by: c.created_by.clone(),
        create_time: Some(timestamp(c.create_time)),
        kind: c.kind.clone(),
        speech_model_id: c.speech_model_id.clone(),
        speech_model_name: name(&c.speech_model_id),
        rerank_model_id: c.rerank_model_id.clone(),
        rerank_model_name: name(&c.rerank_model_id),
    }
}

pub(super) fn document_proto(d: &tables::Document) -> pb::Document {
    pb::Document {
        id: d.id.clone(),
        collection_id: d.collection_id.clone(),
        name: d.name.clone(),
        kind: d.kind.clone(),
        bytes: d.bytes,
        status: match d.status {
            1 => pb::JobStatus::Queued,
            2 => pb::JobStatus::Running,
            3 => pb::JobStatus::Succeeded,
            4 => pb::JobStatus::Failed,
            5 => pb::JobStatus::Cancelled,
            _ => pb::JobStatus::Unspecified,
        },
        error: d.error.clone(),
        passages: d.passages,
        created_by: d.created_by.clone(),
        create_time: Some(timestamp(d.create_time)),
        end_time: d.end_time.map(timestamp),
    }
}

pub(super) fn no_collection() -> Error {
    Error::new(Code::NOT_FOUND, "No such collection.")
}

pub(super) fn no_document() -> Error {
    Error::new(Code::NOT_FOUND, "No such document.")
}

fn not_found(id: &str) -> Error {
    Error::new(
        Code::NOT_FOUND,
        format!("No model with id {}.", go_quote(id)),
    )
}

/// The paths of the methods served, for the front.
pub fn paths(svc: &grpcx::Service<DocumentService>) -> Vec<String> {
    svc.methods()
        .into_iter()
        .map(|m| format!("/{}/{m}", DocumentService::NAME))
        .collect()
}

/// The methods served for some requests only while a Go server is behind
/// this one: making and changing a collection go to it when it leaves
/// models to workers.
pub fn partly() -> Vec<String> {
    ["CreateCollection", "UpdateCollection"]
        .iter()
        .map(|m| format!("/{}/{m}", DocumentService::NAME))
        .collect()
}

/// An endpoint calling `f` on the shared state.
fn endpoint<S, Req, Resp, F>(s: &Rc<S>, f: F) -> Endpoint<Req, Resp>
where
    S: 'static,
    Req: 'static,
    Resp: 'static,
    F: AsyncFn(&S, Ctx, Req) -> Result<Resp> + 'static,
{
    let s = s.clone();
    let f = Rc::new(f);
    Endpoint::new(async move |ctx: Ctx, req: Req| f(&s, ctx, req).await)
}

pub(super) fn caller(ctx: &Ctx) -> Result<&Principal> {
    auth::principal(ctx).ok_or_else(|| Error::new(Code::UNAUTHORIZED, "Sign in to continue."))
}

pub(super) fn invalid(msg: &str) -> Error {
    Error::new(Code::INVALID, msg.to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn api_names_as_go_writes_them() {
        for (name, want) in [
            ("Help Desk", "help-desk"),
            ("  Policies (2026)!  ", "policies-2026"),
            ("v1.2 notes", "v1.2-notes"),
            ("...Ünïcode—names...", "n-code-names"),
            ("İstanbul", "istanbul"),
            ("---", ""),
            ("a__b", "a-b"),
        ] {
            assert_eq!(api_name(name), want, "{name}");
        }
    }

    #[test]
    fn names_and_instructions_as_go_checks_them() {
        assert_eq!(parse_name("  Help  ").ok().as_deref(), Some("Help"));
        assert!(parse_name("   ").is_err());
        assert!(parse_name(&"é".repeat(100)).is_ok());
        assert!(parse_name(&"é".repeat(101)).is_err());
        assert!(collection_instructions(&"x".repeat(8000)).is_ok());
        assert!(collection_instructions(&"x".repeat(8001)).is_err());
    }
}
