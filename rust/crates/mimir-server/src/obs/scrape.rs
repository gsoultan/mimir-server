// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! `/metrics`, for Prometheus to read. With a token, a scrape must send it
//! as `Authorization: Bearer <token>`.

use std::rc::Rc;
use std::sync::Arc;

use kinetio_http::{Request, Response, StatusCode};

use super::metrics::{Memory, Now};
use super::process::Process;
use super::Metrics;
use crate::asking::Engine;
use crate::memguard::Guard;
use crate::{background, files};

pub const PATH: &str = "/metrics";

/// Prometheus's text format, as client_golang names it.
const FORMAT: &str = "text/plain; version=0.0.4; charset=utf-8; escaping=underscores";

/// Answers a scrape.
#[derive(Clone)]
pub struct Scrape {
    metrics: Arc<Metrics>,
    engine: Engine,
    memory: Guard,
    /// The whole header asked for; `None` lets anyone read.
    wanted: Option<Rc<str>>,
}

impl Scrape {
    pub fn new(metrics: Arc<Metrics>, engine: Engine, memory: Guard, token: &str) -> Scrape {
        Scrape {
            metrics,
            engine,
            memory,
            wanted: (!token.is_empty()).then(|| Rc::from(format!("Bearer {token}"))),
        }
    }

    pub async fn serve(&self, req: &Request<'_>) -> Response {
        if !self.may_read(req.header("authorization")) {
            return Response::text("unauthorized\n")
                .status(StatusCode::UNAUTHORIZED)
                .header("www-authenticate", r#"Bearer realm="metrics""#);
        }
        let now = Now {
            models: self.engine.cache().used(),
            memory: self.memory(),
            panics: background::panics().saturating_add(mimir_runtime::panics()),
            process: files::aside(Process::read).await,
        };
        Response::new(StatusCode::OK)
            .header("content-type", FORMAT)
            .body(self.metrics.text(&now))
    }

    fn may_read(&self, sent: Option<&str>) -> bool {
        self.wanted.as_deref().is_none_or(|wanted| {
            let sent = sent.unwrap_or_default().as_bytes();
            aws_lc_rs::constant_time::verify_slices_are_equal(sent, wanted.as_bytes()).is_ok()
        })
    }

    fn memory(&self) -> Option<Memory> {
        (self.memory.limit() > 0).then(|| Memory {
            used: self.memory.used(),
            limit: self.memory.limit(),
            pressure: self.memory.level().code(),
        })
    }
}
