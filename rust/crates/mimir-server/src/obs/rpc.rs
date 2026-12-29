// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! Counts and times the calls of the services a core serves, by procedure. It
//! goes around a service rather than in it, so calls turned away for who made
//! them count too.

use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;
use std::time::Instant;

use kinetio_http::grpc::{Call, Code, Cons, GrpcService, Routes, Status};
use kinetio_http::stream::{BodyReader, ResponseWriter};
use kinetio_http::{Request, Response, Service};

use super::Metrics;

/// [`Routes`] whose services' calls are counted in `metrics`, when there
/// are any.
#[must_use]
pub fn counted(metrics: Option<Arc<Metrics>>) -> CountedRoutes<Routes> {
    CountedRoutes {
        routes: Routes::new(),
        metrics,
    }
}

/// Made by [`counted`]; it is put together as [`Routes`] are.
#[derive(Clone, Debug)]
pub struct CountedRoutes<R> {
    routes: R,
    metrics: Option<Arc<Metrics>>,
}

impl<L, F> CountedRoutes<Routes<L, F>> {
    /// [`Routes::max_message_size`].
    #[must_use]
    pub fn max_message_size(self, bytes: usize) -> CountedRoutes<Routes<L, F>> {
        CountedRoutes {
            routes: self.routes.max_message_size(bytes),
            metrics: self.metrics,
        }
    }

    /// [`Routes::max_message_memory`].
    #[must_use]
    pub fn max_message_memory(self, bytes: usize) -> CountedRoutes<Routes<L, F>> {
        CountedRoutes {
            routes: self.routes.max_message_memory(bytes),
            metrics: self.metrics,
        }
    }

    /// [`Routes::add_service`].
    #[must_use]
    pub fn add_service<S: GrpcService>(
        self,
        service: S,
    ) -> CountedRoutes<Routes<Cons<Counted<S>, L>, F>> {
        let service = Counted {
            inner: service,
            metrics: self.metrics.clone(),
        };
        CountedRoutes {
            routes: self.routes.add_service(service),
            metrics: self.metrics,
        }
    }

    /// [`Routes::fallback`].
    #[must_use]
    pub fn fallback<F2: Service>(self, fallback: F2) -> CountedRoutes<Routes<L, F2>> {
        CountedRoutes {
            routes: self.routes.fallback(fallback),
            metrics: self.metrics,
        }
    }
}

/// The work of a call, whichever it is. Every service adds layers to the
/// routes' own type; without a box here, everything around them would have
/// them too, more than the compiler takes with this many services.
type Work<'a, T> = Pin<Box<dyn Future<Output = T> + 'a>>;

impl<R: Service> Service for CountedRoutes<R> {
    async fn call(&self, req: Request<'_>) -> Response {
        let work: Work<'_, Response> = Box::pin(self.routes.call(req));
        work.await
    }

    fn is_stream(&self, req: &Request<'_>) -> bool {
        self.routes.is_stream(req)
    }

    async fn call_stream(&self, req: Request<'_>, body: BodyReader, response: ResponseWriter) {
        let work: Work<'_, ()> = Box::pin(self.routes.call_stream(req, body, response));
        work.await;
    }
}

/// A service whose calls are counted.
#[derive(Clone, Debug)]
pub struct Counted<S> {
    inner: S,
    metrics: Option<Arc<Metrics>>,
}

impl<S: GrpcService> GrpcService for Counted<S> {
    const NAME: &'static str = S::NAME;

    async fn call(&self, method: &str, call: Call<'_>) -> Result<(), Status> {
        let Some(metrics) = &self.metrics else {
            return self.inner.call(method, call).await;
        };
        let mut going = Going {
            metrics,
            procedure: format!("/{}/{method}", S::NAME),
            since: Instant::now(),
            code: Some(Code::Cancelled),
        };
        let ended = self.inner.call(method, call).await;
        going.code = match &ended {
            Ok(()) => Some(Code::Ok),
            // Also what a method nobody has answers. Its name is the
            // caller's, so counting it would let callers add series.
            Err(status) if status.code() == Code::Unimplemented => None,
            Err(status) => Some(status.code()),
        };
        ended
    }
}

/// A call going on, counted when it ends. One dropped part way is one whose
/// caller went away.
struct Going<'a> {
    metrics: &'a Metrics,
    procedure: String,
    since: Instant,
    code: Option<Code>,
}

impl Drop for Going<'_> {
    fn drop(&mut self) {
        if let Some(code) = self.code {
            self.metrics
                .call(&self.procedure, name(code), self.since.elapsed());
        }
    }
}

/// A status code as Connect names it.
fn name(code: Code) -> &'static str {
    match code {
        Code::Ok => "ok",
        Code::Cancelled => "canceled",
        Code::Unknown => "unknown",
        Code::InvalidArgument => "invalid_argument",
        Code::DeadlineExceeded => "deadline_exceeded",
        Code::NotFound => "not_found",
        Code::AlreadyExists => "already_exists",
        Code::PermissionDenied => "permission_denied",
        Code::ResourceExhausted => "resource_exhausted",
        Code::FailedPrecondition => "failed_precondition",
        Code::Aborted => "aborted",
        Code::OutOfRange => "out_of_range",
        Code::Unimplemented => "unimplemented",
        Code::Internal => "internal",
        Code::Unavailable => "unavailable",
        Code::DataLoss => "data_loss",
        Code::Unauthenticated => "unauthenticated",
    }
}
