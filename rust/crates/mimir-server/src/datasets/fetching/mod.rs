// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! `FetchExamples`, `GetFetch` and `StopFetch`: photos and sounds read from
//! storage in the background. Many gigabytes of them take longer than a call may,
//! and whoever asked can close the page meanwhile.

pub mod gather;
mod there;

use std::cell::RefCell;
use std::pin::pin;
use std::rc::Rc;
use std::sync::Arc;

use kakarot::{Code, Ctx, Error, Result};
use kinetio::future::{select, Either};
use mimir_api::mimir::v1 as pb;
use mimir_training::archive::MAX_ARCHIVE_BYTES;

use self::gather::{gather, Told, Want};
use super::archives::is_archive;
use super::create::template_kind;
use super::reads::bad_bucket;
use super::service::{caller, Datasets};
use crate::accounts::service::clean_name;
use crate::auth::{Principal, DATABASE_QUERY};
use crate::downloads::fetches::{Note, Place, State, BEAT};
use crate::downloads::upload::{uploader, Uploads};
use crate::storage::Client;

/// How many notes in a row may fail to be written, as on a disk that is full for a
/// moment, before a fetch is given up: nobody can follow or stop it.
const MISSES: usize = 30;

fn invalid(msg: impl Into<String>) -> Error {
    Error::new(Code::INVALID, msg)
}

/// A fetch to do.
struct Fetch {
    by: Principal,
    from: Client,
    path: String,
    kind: i32,
    /// The dataset to make of it; without a name there is to be none.
    make: pb::CreateDatasetRequest,
    place: Place,
    uploads: Arc<Uploads>,
}

fn proto(id: String, n: Note) -> pb::Fetch {
    let count = |n: u64| i64::try_from(n).unwrap_or(i64::MAX);
    let state = match n.state {
        State::Looking => pb::FetchState::Looking,
        State::Reading => pb::FetchState::Reading,
        State::Checking => pb::FetchState::Checking,
        State::Done => pb::FetchState::Done,
        State::Failed => pb::FetchState::Failed,
    };
    pb::Fetch {
        id,
        state,
        files: count(n.files),
        size_bytes: count(n.bytes),
        files_read: count(n.files_read),
        bytes_read: count(n.bytes_read),
        left_out: count(n.left_out),
        skipped: count(n.skipped),
        side: i32::try_from(n.side).unwrap_or_default(),
        error: n.error,
        upload: n.upload,
        dataset_id: n.dataset,
        name: n.name,
        kind: pb::DatasetKind::from_number(n.kind).unwrap_or_default(),
    }
}

impl Datasets {
    /// Starts to read photos or sounds from storage. What is wrong with the
    /// dataset they are for is said at once, as far as it can be told.
    pub(super) async fn fetch_examples(
        &self,
        ctx: Ctx,
        req: pb::FetchExamplesRequest,
    ) -> Result<pb::FetchExamplesResponse> {
        let p = caller(&ctx)?;
        if !p.can(DATABASE_QUERY) {
            return Err(Error::new(
                Code::FORBIDDEN,
                "Only admins can connect storage.",
            ));
        }
        let mut make = req.dataset.unwrap_or_default();
        if !make.name.trim().is_empty() {
            make.name = clean_name("dataset", &make.name)?;
        }
        let db = self.db().await?;
        let template = self.template(&db, p, &make.template_id).await?;
        let kind = match (make.kind as i32, &template) {
            (0, Some(template)) => template_kind(template),
            (kind, _) => kind,
        };
        if !is_archive(kind) {
            return Err(invalid(
                "Photos and sounds are read in the background. Choose one of those, or read a table with CreateDataset.",
            ));
        }
        let Some(bucket) = make.bucket.take() else {
            return Err(invalid("Say which storage to read from."));
        };
        let (conn, _) = self.use_bucket(p, &bucket).await?;
        let from = Client::new(&conn).map_err(|why| bad_bucket(&why))?;
        let uploads = self.uploads()?.clone();
        // It is a dataset's file afterwards, so it takes that much once.
        let fetches = uploads.fetches(&uploader(p));
        let first = Note {
            name: make.name.clone(),
            kind,
            ..Note::default()
        };
        let place = fetches.start(MAX_ARCHIVE_BYTES as u64, &first).await?;
        let id = place.id.clone();
        let fetch = Fetch {
            by: p.clone(),
            from,
            path: std::mem::take(&mut make.path),
            kind,
            make,
            place,
            uploads,
        };
        let datasets = self.clone();
        let told = Rc::new(RefCell::new(first.clone()));
        kinetio::spawn(async move { datasets.fetch(fetch, told).await });
        Ok(pb::FetchExamplesResponse {
            fetch: Some(proto(id, first)),
        })
    }

    /// How far a fetch is.
    pub(super) async fn get_fetch(
        &self,
        ctx: Ctx,
        req: pb::GetFetchRequest,
    ) -> Result<pb::GetFetchResponse> {
        let fetches = self.uploads()?.fetches(&uploader(caller(&ctx)?));
        let found = fetches.find(&req.id).await?;
        Ok(pb::GetFetchResponse {
            fetch: found.map(|(id, note)| proto(id, note)),
        })
    }

    /// Ends a fetch, and throws away what it read.
    pub(super) async fn stop_fetch(
        &self,
        ctx: Ctx,
        req: pb::StopFetchRequest,
    ) -> Result<pb::StopFetchResponse> {
        let (uploads, owner) = (self.uploads()?, uploader(caller(&ctx)?));
        let fetches = uploads.fetches(&owner);
        let found = fetches.find(&req.id).await?;
        let Some((id, note)) = found.filter(|(id, _)| *id == req.id) else {
            return Err(invalid("Say which one to stop."));
        };
        fetches.stop(&id).await?;
        if !note.upload.is_empty() {
            // It goes once it is taken, and may have been taken already.
            drop(uploads.take(&note.upload, &owner).await);
        }
        Ok(pb::StopFetchResponse::default())
    }

    /// Does a fetch to its end, or until somebody stops it.
    async fn fetch(self, fetch: Fetch, told: Told) {
        let place = fetch.place.clone();
        let read = self.read(fetch, &told);
        let ended = match select(pin!(read), pin!(beat(&place, &told))).await {
            Either::Left(ended) => ended,
            Either::Right(_) => {
                place.clear().await;
                return;
            }
        };
        {
            let mut note = told.borrow_mut();
            note.state = match &ended {
                Ok(()) => State::Done,
                Err(_) => State::Failed,
            };
            note.error = ended.err().map(|e| e.message).unwrap_or_default();
        }
        // Nothing of it is left where it went well, as it became an upload.
        place.clear().await;
        let last = told.borrow().clone();
        let _ = place.note(&last).await;
    }

    async fn read(&self, fetch: Fetch, told: &Told) -> Result<()> {
        let Fetch {
            by,
            from,
            path,
            kind,
            mut make,
            place,
            uploads,
        } = fetch;
        let want = Want {
            path: &path,
            kind,
            whole: !make.name.is_empty(),
        };
        let to = (place.file.as_path(), MAX_ARCHIVE_BYTES);
        let read = gather(&from, want, to, self.memory(), told).await;
        read.map_err(|why| bad_bucket(&why))?;
        let upload = uploads.keep(place.file, &uploader(&by)).await?;
        if make.name.is_empty() {
            told.borrow_mut().upload = upload;
            return Ok(());
        }
        told.borrow_mut().state = State::Checking;
        make.upload = upload;
        let made = self.make_dataset(&by, make).await?;
        told.borrow_mut().dataset = made.dataset.map(|d| d.id).unwrap_or_default();
        Ok(())
    }
}

/// Keeps how far a fetch is, until it is to end.
async fn beat(place: &Place, told: &Told) {
    let mut missed = 0;
    while missed < MISSES {
        kinetio::time::sleep(BEAT).await;
        let now = told.borrow().clone();
        match place.note(&now).await {
            Ok(true) => missed = 0,
            Ok(false) => return,
            Err(_) => missed += 1,
        }
    }
}
