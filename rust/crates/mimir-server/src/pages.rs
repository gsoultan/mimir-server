// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! The paths that are neither an API call nor the web app: the backup
//! download and the sign-in redirects. Each is served here once it has its part; without it the path
//! goes where it went before.

use kinetio_http::stream::ResponseWriter;
use kinetio_http::{HeaderList, Method, Request, Response, StatusCode};

use crate::backup::download::Download;
use crate::sso::redirects::{self, Redirects};

/// The handlers there are.
#[derive(Clone, Default)]
pub struct Pages {
    backup: Option<Download>,
    sso: Option<Redirects>,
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

    /// Serve the redirects under `/auth/sso/`.
    pub fn sso(mut self, redirects: Redirects) -> Pages {
        self.sso = Some(redirects);
        self
    }

    /// Whether `path` is served here.
    pub fn takes(&self, path: &str) -> bool {
        (path == "/api/backup" && self.backup.is_some())
            || (path.starts_with(redirects::PATH) && self.sso.is_some())
    }

    pub async fn serve(&self, req: &Request<'_>, response: ResponseWriter) {
        if !matches!(req.method(), Method::Get | Method::Head) {
            let mut headers = HeaderList::new();
            // Constant and valid: insert cannot fail.
            let _ = headers.insert("allow", "GET, HEAD");
            return response.respond(StatusCode::METHOD_NOT_ALLOWED, headers);
        }
        match (&self.sso, &self.backup) {
            (Some(sso), _) if req.path().starts_with(redirects::PATH) => {
                send(sso.serve(req).await, response).await;
            }
            (_, Some(backup)) => backup.serve(req, response).await,
            _ => response.respond(StatusCode::NOT_FOUND, HeaderList::new()),
        }
    }
}

/// Sends a whole answer.
async fn send(answer: Response, mut response: ResponseWriter) {
    let (status, headers, body) = answer.into_parts();
    response.send_head(status, headers);
    if !body.as_bytes().is_empty() {
        let _ = response.write(body.as_bytes()).await;
    }
    response.finish(None);
}
