// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! Sets of plain HTTP calls that send their answers themselves, such as the
//! OpenAI-style API, in front of what answers the other requests.

use std::future::Future;
use std::pin::Pin;
use std::rc::Rc;

use kakarot::{Code, Ctx};
use kinetio_http::stream::{BodyReader, ResponseWriter};
use kinetio_http::{HeaderList, Request, Response, Service, StatusCode};

use crate::auth::{Guard, Principal, MODELS_PREDICT};
use crate::uploads::patience;

/// An answer being made and sent. Boxed: what these calls await is large,
/// and every other call would make room for it.
pub type Sending<'a> = Pin<Box<dyn Future<Output = ()> + 'a>>;

/// A set of calls.
pub trait Streamed {
    /// Whether a request is one of these.
    fn serves(&self, req: &Request<'_>) -> bool;

    /// Answers one of these.
    fn serve<'a>(
        &'a self,
        req: &'a Request<'_>,
        body: BodyReader,
        to: ResponseWriter,
    ) -> Sending<'a>;
}

/// Sets of calls in front of the server's others.
pub struct Before<L> {
    pub calls: Vec<Box<dyn Streamed>>,
    pub rest: L,
}

impl<L> Before<L> {
    fn of(&self, req: &Request<'_>) -> Option<&dyn Streamed> {
        let mut all = self.calls.iter().map(|c| &**c);
        all.find(|c| c.serves(req))
    }
}

impl<L: Service> Service for Before<L> {
    async fn call(&self, req: Request<'_>) -> Response {
        if self.of(&req).is_some() {
            // Every one of these calls is a stream.
            return Response::new(StatusCode::INTERNAL_SERVER_ERROR);
        }
        self.rest.call(req).await
    }

    fn is_stream(&self, req: &Request<'_>) -> bool {
        self.of(req).is_some() || self.rest.is_stream(req)
    }

    async fn call_stream(&self, req: Request<'_>, body: BodyReader, response: ResponseWriter) {
        match self.of(&req) {
            Some(calls) => calls.serve(&req, body, response).await,
            None => self.rest.call_stream(req, body, response).await,
        }
    }
}

/// Whoever sent a request with a valid mimir API key that may ask models;
/// or the status it is refused with, and why.
pub async fn with_key(
    guard: &Guard,
    req: &Request<'_>,
) -> Result<(Ctx, Rc<Principal>), (StatusCode, String)> {
    let refused = |why: &str| Err((StatusCode::UNAUTHORIZED, why.to_owned()));
    let sent = req.header("authorization").unwrap_or_default();
    if !sent.starts_with("Bearer ") {
        return refused("Send a mimir API key: Authorization: Bearer mimir_...");
    }
    let p = match guard.caller(req).await {
        Ok(Some(p)) if p.key.is_some() => p,
        Err(e) if e.is(Code::UNAUTHORIZED) => return refused(&e.message),
        _ => return refused("That API key isn't valid. It may have been revoked."),
    };
    if !p.can(MODELS_PREDICT) {
        let why = "This key may not ask models.".to_owned();
        return Err((StatusCode::FORBIDDEN, why));
    }
    Ok((kakarot::auth::with(&Ctx::background(), p.clone()), p))
}

/// A request's body of up to `most` bytes; `None` for one larger, or that
/// didn't arrive.
pub async fn read(req: &Request<'_>, mut body: BodyReader, most: usize) -> Option<Vec<u8>> {
    let said = req.header("content-length");
    let said = said.and_then(|v| v.trim().parse::<usize>().ok());
    if said.is_some_and(|n| n > most) {
        return None;
    }
    let mut out = Vec::new();
    let read = async {
        loop {
            match body.read(&mut out).await {
                Ok(0) => return true,
                Ok(_) if out.len() <= most => {}
                _ => return false,
            }
        }
    };
    let size = u64::try_from(said.unwrap_or(most)).unwrap_or(u64::MAX);
    let read = kinetio::time::timeout(patience(size), read).await;
    matches!(read, Ok(true)).then_some(out)
}

/// `body` as text. Broken letters are read as the replacement character, as
/// Go does.
pub fn text_of(body: Vec<u8>) -> String {
    String::from_utf8(body).unwrap_or_else(|e| String::from_utf8_lossy(e.as_bytes()).into_owned())
}

/// Sends the head of an answer that goes out as it is made.
pub fn start(to: &mut ResponseWriter, kind: &'static str) {
    let mut headers = HeaderList::new();
    for (name, value) in [
        ("content-type", kind),
        ("cache-control", "no-store"),
        // A proxy would hold it back until it is whole.
        ("x-accel-buffering", "no"),
    ] {
        // Constant and valid: insert cannot fail.
        let _ = headers.insert(name, value);
    }
    to.send_head(StatusCode::OK, headers);
}
