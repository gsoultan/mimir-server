// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! How large a request message each service reads: the `ReadMaxBytes` the
//! Go server gives each handler in internal/server/server.go. A call served
//! here takes what the same call takes there, so an upload that works
//! against the Go server works against this one.
//!
//! One set of gRPC routes has one limit, so the services are split over
//! four: [`Split`] sends each request to the set that serves its service.

use kinetio_http::stream::{BodyReader, ResponseWriter};
use kinetio_http::{Request, Response, Service};

/// Most services: Go's `maxPredictBytes`.
pub const SMALL: usize = 16 << 20;

/// The services that take uploads: Go's `maxModelBytes` (and the model
/// upload limit, `--max-model-mb`, at its default).
pub const LARGE: usize = 256 << 20;

/// Documents: Go's `api.MaxDocumentBytes + maxPredictBytes`.
pub const DOCUMENTS: usize = (64 << 20) + SMALL;

/// Recordings and photos: Go's `maxMediaBytes`.
pub const MEDIA: usize = 128 << 20;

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
    fn split_by_service() {
        let split = Split::new(&LARGE_SERVICES, (), ());
        assert!(split.takes("/mimir.v1.VisitService/ListVisitPlans"));
        assert!(!split.takes("/mimir.v1.VisitServiceX/ListVisitPlans"));
        assert!(!split.takes("/mimir.v1.UserService/ListUsers"));
        assert!(!split.takes("/api/upload"));
        assert!(!split.takes("/mimir.v1.VisitService/"));
    }
}
