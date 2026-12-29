// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! `ProfileDataset` and `ProfileData`, as internal/api's training.go
//! answers them: what is in a saved table, or in an uploaded one, from
//! package profile (`datasets/profile.rs`).

use std::time::{SystemTime, UNIX_EPOCH};

use kakarot::{Code, Ctx, Error, Result};
use mimir_api::mimir::v1 as pb;

use super::archs;
use super::profile::{self, Options};
use super::reads::{profile_decide, sample_proto};
use super::sample::By;
use super::service::{caller, Datasets};
use super::table::MAX_TABLE_BYTES;
use super::tidy;
use crate::auth::{self, failed_precondition};
use crate::files;
use crate::front::pass_to_go;

fn now() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| i64::try_from(d.as_secs()).unwrap_or(0))
}

impl Datasets {
    /// Go's `ProfileDataset`: a table dataset described. Photos, sounds
    /// and text have no table, so their profile is empty. A photo table's
    /// archive is read by the Go server.
    pub(super) async fn profile_dataset(
        &self,
        ctx: Ctx,
        req: pb::ProfileDatasetRequest,
    ) -> Result<pb::ProfileDatasetResponse> {
        let p = caller(&ctx)?;
        let db = self.db().await?;
        let d = self.owned(&db, p, &req.id).await?;
        let mut res = pb::ProfileDatasetResponse::default();
        match d.kind {
            archs::TABLE => {}
            archs::PHOTO_TABLE => {
                return Err(pass_to_go(&ctx, "A photo table isn't profiled here yet."));
            }
            _ => return Ok(res),
        }
        let Some(b) = self.read(&d.id).await else {
            return Err(Error::new(
                Code::NOT_FOUND,
                format!("The rows of {} are missing from the server.", d.name),
            ));
        };
        let answer = d.target;
        let profiled = files::work(b.len(), move || {
            let o = Options {
                answer: &answer,
                now: now(),
                read: &[],
            };
            profile::of(&b, &o)
        });
        match profiled.await {
            Ok(pr) => res.profile = Some(pr),
            Err(e) => {
                return Err(Error::new(
                    failed_precondition(),
                    format!("The rows of {} couldn't be read: {e}", d.name),
                ))
            }
        }
        Ok(res)
    }

    /// Go's `ProfileData`: an uploaded table, or the rows of a query,
    /// described; nothing is kept.
    pub(super) async fn profile_data(
        &self,
        ctx: Ctx,
        mut req: pb::ProfileDataRequest,
    ) -> Result<pb::ProfileDataResponse> {
        let p = caller(&ctx)?;
        if req.csv.len() > MAX_TABLE_BYTES {
            return Err(Error::new(
                Code::INVALID,
                format!(
                    "That file is too big. Tables up to {} MB work here; for more, read them from a database.",
                    MAX_TABLE_BYTES >> 20
                ),
            ));
        }
        let mut report = None;
        let query = req.query.trim();
        if !query.is_empty() {
            if !p.can(auth::DATABASE_QUERY) {
                return Err(Error::new(
                    Code::FORBIDDEN,
                    "Only admins can connect a database.",
                ));
            }
            let (conn, _) = self.use_connection(p, req.connection.as_ref()).await?;
            if conn.driver.is_empty() {
                return Err(Error::new(Code::INVALID, "Pick the database to read from."));
            }
            let answer = req.answer.trim();
            let by = By {
                answer: answer.to_owned(),
                ..By::default()
            };
            let decide = Some(profile_decide(answer));
            let read = self.fetch_to_learn(&ctx, &conn, query, by, decide).await?;
            req.csv = read.csv;
            report = Some(sample_proto(read.report));
        }
        let from_query = report.is_some();
        if req.csv.is_empty() {
            return Err(Error::new(
                Code::INVALID,
                "Give a table to look at: a CSV file or a query.",
            ));
        }
        let profiled = files::work(req.csv.len(), move || {
            let t = tidy::read(&req.csv, from_query, &[]);
            let o = Options {
                answer: req.answer.trim(),
                now: now(),
                read: &t.columns,
            };
            profile::of(&t.csv, &o)
        });
        match profiled.await {
            Ok(mut pr) => {
                pr.sample = report;
                Ok(pb::ProfileDataResponse { profile: Some(pr) })
            }
            Err(e) => Err(Error::new(
                Code::INVALID,
                format!("The rows couldn't be read: {e}"),
            )),
        }
    }
}
