// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! The paths that are neither an API call nor the web app: the backup
//! download. Each is served here once it has its part; without it the path
//! goes where it went before.

use kinetio_http::stream::ResponseWriter;
use kinetio_http::{HeaderList, Method, Request, StatusCode};

use crate::backup::download::Download;

/// The handlers there are.
#[derive(Clone, Default)]
pub struct Pages {
    backup: Option<Download>,
}

impl Pages {
    pub fn new() -> Pages {
        Pages::default()
    }

    /// Serve `/api/backup`.
    pub fn backup(mut self, download: Download) -> Pages {
        self.backup = Some(download);
        self
    }

    /// Whether `path` is served here.
    pub fn takes(&self, path: &str) -> bool {
        path == "/api/backup" && self.backup.is_some()
    }

    pub async fn serve(&self, req: &Request<'_>, response: ResponseWriter) {
        if !matches!(req.method(), Method::Get | Method::Head) {
            let mut headers = HeaderList::new();
            // Constant and valid: insert cannot fail.
            let _ = headers.insert("allow", "GET, HEAD");
            return response.respond(StatusCode::METHOD_NOT_ALLOWED, headers);
        }
        match &self.backup {
            Some(backup) => backup.serve(req, response).await,
            None => response.respond(StatusCode::NOT_FOUND, HeaderList::new()),
        }
    }
}
