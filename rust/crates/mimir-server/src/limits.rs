// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! How large a request message each service reads. They are what the versions before 0.8 took, so an upload that worked still does.
//!
//! One set of gRPC routes has one limit, so the services are split over
//! five: [`Split`] sends each request to the set that serves its service.
//! A call that carries no file, whichever service it is of, is held to
//! [`SMALL`] before that, and one that anyone may make to [`OPEN`]
//! ([`most`]).

use kinetio_http::stream::{BodyReader, ResponseWriter};
use kinetio_http::{Request, Response, Service, StatusCode};

use crate::auth::PUBLIC;
use crate::refusal::Refusal;
use crate::uploads::carries_file;

/// Most services.
pub const SMALL: usize = 16 << 20;

/// The services that take uploads: Go's `maxModelBytes` (and the model
/// upload limit, `--max-model-mb`, at its default).
pub const LARGE: usize = 256 << 20;

/// Documents.
pub const DOCUMENTS: usize = (64 << 20) + SMALL;

/// Recordings and photos.
pub const MEDIA: usize = 128 << 20;

/// The calls that anyone may make: a sign-in, or the first questions of a
/// new server.
pub const OPEN: usize = 64 << 10;

/// The health check: the name of a service.
pub const HEALTH: usize = 1 << 10;

/// The most memory that the lists in one request may take. An empty item of
/// a list is two bytes of a message but up to a few hundred in memory, so a
/// message of a few megabytes could ask for gigabytes.
pub const LISTS: usize = 16 << 20;

/// The same for what a worker sends. One of a version before 0.8 sends 4096
/// rows of a table at a time, however many columns it has.
pub const WORKER_LISTS: usize = 128 << 20;

/// The services that workers call.
pub const WORKER_SERVICES: [&str; 1] = ["mimir.v1.WorkerService"];

/// The services Go reads [`LARGE`] messages for, of those served here.
pub const LARGE_SERVICES: [&str; 7] = [
    "mimir.v1.DatasetService",
    "mimir.v1.BenchmarkService",
    "mimir.v1.ScoringService",
    "mimir.v1.VisitService",
    "mimir.v1.SolutionService",
    "mimir.v1.ModelService",
    "mimir.v1.WorkerService",
];

/// The services Go reads [`DOCUMENTS`] messages for.
pub const DOCUMENT_SERVICES: [&str; 1] = ["mimir.v1.DocumentService"];

/// The services Go reads [`MEDIA`] messages for.
pub const MEDIA_SERVICES: [&str; 1] = ["mimir.v1.MediaService"];

/// The service a gRPC or Connect path names: `/package.Service/Method`.
fn service_of(path: &str) -> Option<&str> {
    let (service, method) = path.strip_prefix('/')?.split_once('/')?;
    (!service.is_empty() && !method.is_empty()).then_some(service)
}

/// The largest request message Go reads for the call at `path`.
#[must_use]
pub fn for_path(path: &str) -> usize {
    match service_of(path) {
        Some(s) if LARGE_SERVICES.contains(&s) => LARGE,
        Some(s) if DOCUMENT_SERVICES.contains(&s) => DOCUMENTS,
        Some(s) if MEDIA_SERVICES.contains(&s) => MEDIA,
        _ => SMALL,
    }
}

/// Whether the call at `path` is one of the health check.
#[must_use]
pub fn is_health(path: &str) -> bool {
    path.starts_with("/grpc.health.v1.")
}

/// The largest request message read for the call at `path`, going by what
/// it may carry: only one with a file needs what its service takes.
#[must_use]
pub fn most(path: &str) -> usize {
    if is_health(path) {
        HEALTH
    } else if PUBLIC.contains(&path) {
        OPEN
    } else if carries_file(path) {
        for_path(path)
    } else {
        SMALL
    }
}

/// The largest body the call `req` may have: gRPC sends five bytes ahead of
/// a message, and gRPC-Web as text four letters for every three bytes.
#[must_use]
pub fn body_of(req: &Request<'_>) -> u64 {
    let most = u64::try_from(most(req.path())).unwrap_or(u64::MAX);
    let most = most.saturating_add(5);
    let kind = req.header("content-type").unwrap_or_default();
    if kind.trim_start().starts_with("application/grpc-web-text") {
        most.div_ceil(3).saturating_mul(4)
    } else {
        most
    }
}

const fn over(words: &'static str) -> Refusal {
    Refusal {
        code: "resource_exhausted",
        grpc: "8",
        status: StatusCode::TOO_MANY_REQUESTS,
        words,
        retry: None,
    }
}

// The web app knows them by "larger than", and says it in its own words.
const OVER_HEALTH: Refusal =
    over("That is larger than a health check may be. Send at most 1024 bytes.");
const OVER_OPEN: Refusal =
    over("That is larger than the server takes here. Send at most 64 KB (65536 bytes) at once.");
const OVER_SMALL: Refusal =
    over("That is larger than the server takes here. Send at most 16 MB (16777216 bytes) at once.");
const OVER_DOCUMENTS: Refusal =
    over("That is larger than the server takes here. Send at most 80 MB (83886080 bytes) at once.");
const OVER_MEDIA: Refusal = over(
    "That is larger than the server takes here. Send at most 128 MB (134217728 bytes) at once.",
);
const OVER_LARGE: Refusal = over(
    "That is larger than the server takes here. Send at most 256 MB (268435456 bytes) at once.",
);

/// What a request to `path` larger than [`most`] is told.
#[must_use]
pub fn too_large(path: &str) -> &'static Refusal {
    match most(path) {
        HEALTH => &OVER_HEALTH,
        OPEN => &OVER_OPEN,
        SMALL => &OVER_SMALL,
        DOCUMENTS => &OVER_DOCUMENTS,
        MEDIA => &OVER_MEDIA,
        _ => &OVER_LARGE,
    }
}

/// Sends the calls of `services` to `first` and every other request to
/// `rest`.
#[derive(Debug, Clone)]
pub struct Split<A, B> {
    services: &'static [&'static str],
    first: A,
    rest: B,
}

impl<A, B> Split<A, B> {
    /// The calls of `services` go to `first`, the rest to `rest`.
    #[must_use]
    pub const fn new(services: &'static [&'static str], first: A, rest: B) -> Split<A, B> {
        Split {
            services,
            first,
            rest,
        }
    }

    fn takes(&self, path: &str) -> bool {
        service_of(path).is_some_and(|s| self.services.contains(&s))
    }
}

impl<A: Service, B: Service> Service for Split<A, B> {
    async fn call(&self, req: Request<'_>) -> Response {
        if self.takes(req.path()) {
            self.first.call(req).await
        } else {
            self.rest.call(req).await
        }
    }

    fn is_stream(&self, req: &Request<'_>) -> bool {
        if self.takes(req.path()) {
            self.first.is_stream(req)
        } else {
            self.rest.is_stream(req)
        }
    }

    async fn call_stream(&self, req: Request<'_>, body: BodyReader, response: ResponseWriter) {
        if self.takes(req.path()) {
            self.first.call_stream(req, body, response).await;
        } else {
            self.rest.call_stream(req, body, response).await;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn limits_are_go_s() {
        assert_eq!(
            for_path("/mimir.v1.DatasetService/CreateDataset"),
            256 << 20
        );
        assert_eq!(
            for_path("/mimir.v1.SolutionService/CheckSolution"),
            256 << 20
        );
        assert_eq!(for_path("/mimir.v1.ModelService/ListModels"), 256 << 20);
        assert_eq!(
            for_path("/mimir.v1.DocumentService/UploadDocument"),
            80 << 20
        );
        assert_eq!(for_path("/mimir.v1.MediaService/Transcribe"), 128 << 20);
        assert_eq!(for_path("/mimir.v1.AuthService/Login"), 16 << 20);
        assert_eq!(
            for_path("/mimir.v1.TemplateService/CreateTemplate"),
            16 << 20
        );
        assert_eq!(for_path("/mimir.v1.DatasetService"), 16 << 20);
        assert_eq!(for_path("/"), 16 << 20);
    }

    #[test]
    fn only_what_carries_a_file_may_be_large() {
        for (path, limit) in [
            ("/mimir.v1.DatasetService/CreateDataset", LARGE),
            ("/mimir.v1.DocumentService/AddDocument", DOCUMENTS),
            ("/mimir.v1.MediaService/Transcribe", MEDIA),
            ("/mimir.v1.PredictService/Predict", SMALL),
            // No file, though others of their services carry one.
            ("/mimir.v1.SolutionService/LookupSolution", SMALL),
            ("/mimir.v1.DocumentService/Ask", SMALL),
            ("/mimir.v1.AuthService/ChangePassword", SMALL),
            ("/mimir.v1.AuthService/SignIn", OPEN),
            ("/grpc.health.v1.Health/Check", HEALTH),
        ] {
            assert_eq!(most(path), limit, "{path}");
            let words = too_large(path).words;
            assert!(words.contains(&format!("{limit} bytes")), "{path}: {words}");
        }
    }

    #[test]
    fn split_by_service() {
        let split = Split::new(&LARGE_SERVICES, (), ());
        assert!(split.takes("/mimir.v1.VisitService/ListVisitPlans"));
        assert!(!split.takes("/mimir.v1.VisitServiceX/ListVisitPlans"));
        assert!(!split.takes("/mimir.v1.UserService/ListUsers"));
        assert!(!split.takes("/api/upload"));
        assert!(!split.takes("/mimir.v1.VisitService/"));
    }
}
