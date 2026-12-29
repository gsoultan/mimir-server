// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! Details pulled out of a text: the answers of Go's details.go. The
//! model runs here, on the text itself, whatever worker it is placed on.
//! A version on trial isn't asked: these models can't be tried on part of
//! their questions.

use std::collections::HashMap;
use std::time::Instant;

use kakarot::{Ctx, Error, Result};
use mimir_api::mimir::v1 as pb;
use mimir_arch::kinds::details::Detail;
use stormbreaker::driver::postgres::AsyncPgDb;

use super::ask::{micros, Said};
use super::Asks;
use crate::asking::{pull, Ready};
use crate::auth::{internal, Principal};
use crate::models::service::invalid;
use crate::quality::answers::kept_fields;

/// The longest text such a model is asked about, in bytes; it reads the
/// first 4,000 characters of it.
const MAX_TEXT: usize = 64 << 10;

/// The text to read in the field the model reads.
fn text_of(fields: &HashMap<String, String>, name: &str) -> Result<String> {
    let text = fields.get(name).filter(|t| !t.trim().is_empty());
    let Some(text) = text else {
        return Err(invalid(&format!(
            "Send the text to pull details out of in the {name} field."
        )));
    };
    if text.len() > MAX_TEXT {
        return Err(invalid(&format!(
            "The text is {} KB; send at most {} KB.",
            text.len() >> 10,
            MAX_TEXT >> 10
        )));
    }
    Ok(text.clone())
}

fn place(at: usize) -> i32 {
    i32::try_from(at).unwrap_or(i32::MAX)
}

fn proto(d: Detail) -> pb::Detail {
    pb::Detail {
        label: d.label,
        text: d.text,
        start: place(d.start),
        end: place(d.end),
        probability: d.chance as f32,
    }
}

impl Asks {
    /// Go's `pullDetails`.
    pub(super) async fn pull_details(
        &self,
        ctx: &Ctx,
        db: &AsyncPgDb,
        p: &Principal,
        m: &Ready,
        fields: HashMap<String, String>,
    ) -> Result<pb::PredictResponse> {
        let start = Instant::now();
        let unreadable = |_| -> Error { internal("predict", "the model can't be read") };
        let puller = self.engine().puller(m).await.map_err(unreadable)?;
        let text = text_of(&fields, &puller.text)?;
        self.admit(ctx, db, p).await?;
        let found = pull(puller, text).await;
        let mut res = pb::PredictResponse {
            details: found.into_iter().map(proto).collect(),
            duration_micros: micros(start),
            ..pb::PredictResponse::default()
        };
        if let Some(first) = res.details.first().filter(|d| !d.text.is_empty()) {
            let said = Said {
                label: first.text.clone(),
                confidence: f64::from(first.probability),
                ..Said::default()
            };
            let id = self.keep(m, m, &said, kept_fields(fields));
            res.prediction_id = id.unwrap_or_default();
        }
        Ok(res)
    }
}
