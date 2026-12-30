// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! Bodies on their way in. A call of the API gets its body once all of it
//! is here, so that a caller who sends slowly, or stops half way, keeps a
//! place and memory for only so long.
//!
//! What bounds a body: its size ([`limits::body_of`]) and how long it may
//! take ([`Gate::patience`]). Past [`FREE`] its caller must also be one who
//! may make the call, and past [`SMALL_UPLOAD`] there must be room at the gate
//! ([`Gate::admit`]). While memory is critical a large body waits where it is,
//! and small ones that come slowly are turned away once there are many of
//! them. What isn't taken in is thrown away as it comes, for a few seconds at
//! most. Only the way in is timed, never the answering.

use std::future::{poll_fn, Future};
use std::pin::pin;
use std::sync::Arc;
use std::task::{Context, Poll};
use std::time::Duration;

use kakarot::Ctx;
use kinetio_http::stream::BodyReader;
use kinetio_http::{Method, Request, Response, StatusCode};
use kinetio_http_service::stream::{exchange, Transport};

use crate::auth::Guard;
use crate::limits;
use crate::refusal::{Refusal, Speaks};
use crate::uploads::{carries_file, Coming, Gate, Slot, LOW_MEMORY, SMALL_UPLOAD};

/// How much anyone may send before the server looks at who they are.
const FREE: u64 = 64 << 10;

/// How much of a body that is still coming isn't counted: most calls send
/// less in all.
const UNCOUNTED: u64 = 4 << 10;

/// How often a body that waits for memory looks again, which is as often as
/// memory is measured.
const LOOKS: Duration = Duration::from_millis(250);

/// A worker's link. Its body lasts as long as the worker does, so it isn't
/// waited for.
const LINK: &str = "/mimir.v1.WorkerService/Link";

/// Where a request says how its body, or each message in it, is compressed.
const ENCODINGS: [&str; 3] = [
    "content-encoding",
    "grpc-encoding",
    "connect-content-encoding",
];

/// What a compressed request is told. None of the server's own programs
/// sends one, and a few of its bytes can stand for hundreds of megabytes.
const COMPRESSED: Refusal = Refusal {
    code: "unimplemented",
    grpc: "12",
    status: StatusCode::NOT_IMPLEMENTED,
    words: "This server doesn't read compressed requests. Send it again without compression.",
    retry: None,
};

/// What a request is told that didn't arrive in time.
const TOO_SLOW: Refusal = Refusal {
    code: "deadline_exceeded",
    grpc: "4",
    status: StatusCode::GATEWAY_TIMEOUT,
    words: "Your request took too long to arrive. Check your connection and try again.",
    retry: None,
};

/// A body for its handler, and its place at the gate if it takes one, to be
/// held until the call is answered.
pub type Here = (BodyReader, Option<Slot>);

/// What became of a body, and what is left of it that nobody will read.
/// That is to be thrown away once the request is answered: many programs
/// send all of it before they read the answer.
pub type Taken<E> = (Result<Here, E>, Option<BodyReader>);

/// Takes in the bodies of one core's calls.
pub struct Arrivals {
    /// Where the large ones are counted.
    pub gate: Arc<Gate>,
    /// Says who may make a call, so that nobody else sends it a large body.
    pub guard: Option<Guard>,
}

impl Arrivals {
    /// The body of `req` once its handler may have it, or what to answer
    /// instead.
    pub async fn take_in(&self, req: &Request<'_>, body: BodyReader) -> Taken<Box<Response>> {
        if compressed(req) {
            return (Err(Box::new(refuse_compressed(req))), Some(body));
        }
        let (here, rest) = self.wait_for(req, body).await;
        let here = here.map_err(|why| Box::new(why.answer(speaks(req))));
        (here, rest)
    }

    async fn wait_for(&self, req: &Request<'_>, body: BodyReader) -> Taken<&'static Refusal> {
        let path = req.path();
        let said = content_length(req);
        if !is_call(path) {
            // What stands beside the API reads its body itself, in time and
            // up to a limit of its own.
            let large = said.map_or(carries_file(path), |n| n > SMALL_UPLOAD);
            let slot = match large {
                true => self.gate.admit(path, said).map(Some),
                false => Ok(None),
            };
            return match slot {
                Ok(slot) => here(body, slot),
                Err(why) => (Err(why), Some(body)),
            };
        }
        if req.method() == Method::Get || path == LINK {
            return here(body, None);
        }
        let mut body = Arriving::new(req, body);
        // gRPC seldom says beforehand how much it sends, so any call may
        // start.
        let free = limits::body_of(req).min(FREE);
        if said.is_none_or(|n| n <= free) {
            match body.up_to(free, said, &self.gate).await {
                Came::More => {}
                came => return body.became(came, None),
            }
        }
        // Boxed: this is rare and large, and every call would make room for
        // it.
        Box::pin(self.wait_for_more(req, said, body)).await
    }

    /// The same for a body past [`FREE`], or one that says it will be.
    async fn wait_for_more(
        &self,
        req: &Request<'_>,
        said: Option<u64>,
        mut body: Arriving,
    ) -> Taken<&'static Refusal> {
        let path = req.path();
        let most = limits::body_of(req);
        if said.unwrap_or(0).max(body.size) > most {
            return (Err(limits::too_large(path)), Some(body.rest));
        }
        // What has come says how much there will be, if its first message
        // says its length.
        let size = said.or(body.framed.then_some(body.size));
        let mut slot = None;
        if size.is_some_and(|n| n > SMALL_UPLOAD) {
            slot = match self.gate.admit(path, size) {
                Ok(slot) => Some(slot),
                Err(why) => return (Err(why), Some(body.rest)),
            };
        }
        if let Some(guard) = &self.guard {
            if guard.check(Ctx::background(), req).await.is_err() {
                // The call says why, which it does before it reads.
                body.here.close();
                return (Ok((body.handler, None)), Some(body.rest));
            }
        }
        if slot.is_none() {
            match body.up_to(most.min(SMALL_UPLOAD), said, &self.gate).await {
                Came::More => {}
                came => return body.became(came, None),
            }
            if body.size > most {
                return (Err(limits::too_large(path)), Some(body.rest));
            }
            let size = said.or(body.framed.then_some(body.size));
            slot = match self.gate.admit(path, size) {
                Ok(slot) => Some(slot),
                Err(why) => return (Err(why), Some(body.rest)),
            };
        }
        body.has_place = true;
        body.counted = None;
        match body.up_to(most, said, &self.gate).await {
            Came::More => (Err(limits::too_large(path)), Some(body.rest)),
            came => body.became(came, slot),
        }
    }
}

/// `body` is its handler's, and nothing is left of it.
fn here<E>(body: BodyReader, slot: Option<Slot>) -> Taken<E> {
    (Ok((body, slot)), None)
}

/// How far a body came.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Came {
    /// All of it, as far as its handler reads it.
    Whole,
    /// It is larger than what was to be taken in.
    More,
    /// Not all of it in time.
    Late,
    /// Not all of it, and its caller is gone.
    Gone,
    /// Not all of it, and there is no memory for the rest.
    Short,
}

/// A body of which some may be here.
struct Arriving {
    /// What is still to come.
    rest: BodyReader,
    /// Where it goes: the far end of what the handler will read.
    here: Transport,
    handler: BodyReader,
    /// Whether its message says its own length ([`framed`]).
    framed: bool,
    /// How much of it is here.
    came: u64,
    /// How large it is, by what is known so far.
    size: u64,
    whole: bool,
    /// Whether it has its place at the gate, which counts it.
    has_place: bool,
    /// What is here of it, if it is small and still coming.
    counted: Option<Coming>,
    /// Whether it is waiting for memory.
    waits: bool,
}

impl Arriving {
    fn new(req: &Request<'_>, rest: BodyReader) -> Arriving {
        let (handler, _, here) = exchange();
        Arriving {
            rest,
            here,
            handler,
            framed: framed(req),
            came: 0,
            size: 0,
            whole: false,
            has_place: false,
            counted: None,
            waits: false,
        }
    }

    /// Takes in the body until it is whole or larger than `most`. That may
    /// take as long as a body of the size `said`, or else of `most`, has.
    async fn up_to(&mut self, most: u64, said: Option<u64>, gate: &Arc<Gate>) -> Came {
        let patience = gate.patience(said.unwrap_or(most));
        let coming = async {
            loop {
                if self.size > most {
                    return Came::More;
                }
                if self.whole {
                    return Came::Whole;
                }
                if self.has_place {
                    self.wait_for_memory(gate).await;
                }
                match poll_fn(|cx| self.poll_more(cx, gate)).await {
                    Came::More => {}
                    came => return came,
                }
            }
        };
        match in_time(patience, coming).await {
            Some(came) => came,
            None if self.waits => Came::Short,
            None => Came::Late,
        }
    }

    /// Waits until more of a large body can be taken in.
    async fn wait_for_memory(&mut self, gate: &Gate) {
        while gate.is_short() {
            self.waits = true;
            kinetio::time::sleep(LOOKS).await;
        }
        self.waits = false;
    }

    /// Whether a small body may wait for the rest of it.
    fn may_wait(&mut self, gate: &Arc<Gate>) -> bool {
        if self.has_place || self.came <= UNCOUNTED {
            return true;
        }
        let counted = self.counted.get_or_insert_with(|| Coming::new(gate));
        counted.grew_to(self.came)
    }

    /// Takes in what has come: `Came::More`, unless its caller is gone or
    /// there is no memory to wait for what hasn't.
    fn poll_more(&mut self, cx: &mut Context<'_>, gate: &Arc<Gate>) -> Poll<Came> {
        let mut read = Poll::Pending;
        // Straight to where the handler finds it: most bodies are never
        // copied.
        self.here.deliver(|into| {
            read = pin!(self.rest.read(into)).poll(cx);
            if let Poll::Ready(Ok(n)) = read {
                let came = bytes(into.len());
                let says = message_size(into).filter(|_| self.framed);
                self.came = came;
                self.size = came.max(says.unwrap_or(0));
                self.whole = n == 0 || says.is_some_and(|size| came >= size);
            }
        });
        match read {
            Poll::Ready(Ok(_)) => Poll::Ready(Came::More),
            Poll::Ready(Err(_)) => Poll::Ready(Came::Gone),
            Poll::Pending if self.may_wait(gate) => Poll::Pending,
            Poll::Pending => Poll::Ready(Came::Short),
        }
    }

    /// What a body that `came` so far means for its call, but for one that
    /// is larger than what was to be taken in.
    fn became(self, came: Came, slot: Option<Slot>) -> Taken<&'static Refusal> {
        match came {
            Came::Whole => {
                self.here.end();
                here(self.handler, slot)
            }
            // A handler that reads it finds that its caller has gone.
            Came::Gone => {
                self.here.close();
                here(self.handler, None)
            }
            // It had its time, so no more is waited for.
            Came::Late => (Err(&TOO_SLOW), None),
            Came::Short | Came::More => (Err(&LOW_MEMORY), Some(self.rest)),
        }
    }
}

/// What `work` comes to, or `None` when it takes longer than `limit`. Most
/// bodies come with the head of their request or right behind it, so the
/// clock is only set when `work` isn't done at the second look.
async fn in_time<T>(limit: Duration, work: impl Future<Output = T>) -> Option<T> {
    let mut work = pin!(work);
    let mut looked = false;
    let at_once = poll_fn(|cx| match work.as_mut().poll(cx) {
        Poll::Ready(done) => Poll::Ready(Some(done)),
        Poll::Pending if looked => Poll::Ready(None),
        Poll::Pending => {
            looked = true;
            cx.waker().wake_by_ref();
            Poll::Pending
        }
    });
    match at_once.await {
        Some(done) => Some(done),
        None => kinetio::time::timeout(limit, work).await.ok(),
    }
}

/// Whether the message in the body of `req` has its length ahead of it, as
/// in gRPC and in what Connect streams. Its handler reads no further than
/// that, whether or not the caller has said that it is done.
fn framed(req: &Request<'_>) -> bool {
    let kind = req.header("content-type").unwrap_or_default();
    let kind = kind.trim_start();
    let text = kind.starts_with("application/grpc-web-text");
    !text && (kind.starts_with("application/grpc") || kind.starts_with("application/connect+"))
}

/// How large a body is that starts with `head`, by the length of its first
/// message: that is four of the five bytes ahead of it.
fn message_size(head: &[u8]) -> Option<u64> {
    let [_, length @ ..] = head.first_chunk::<5>()?;
    Some(u64::from(u32::from_be_bytes(*length)) + 5)
}

fn bytes(n: usize) -> u64 {
    u64::try_from(n).unwrap_or(u64::MAX)
}

/// Whether `path` is a call of the API or of the health check, rather than
/// one of those beside them.
fn is_call(path: &str) -> bool {
    path.starts_with("/mimir.v1.") || path.starts_with("/grpc.")
}

/// The length a request says its body has, if it says.
fn content_length(req: &Request<'_>) -> Option<u64> {
    req.header("content-length")?.trim().parse().ok()
}

/// Whether a request says that it is compressed. A Connect call made with
/// GET has its message in its address, and says so there.
fn compressed(req: &Request<'_>) -> bool {
    let is = |how: &[u8]| !how.is_empty() && !how.eq_ignore_ascii_case(b"identity");
    if req.method() == Method::Get {
        let how = req
            .query_param("compression")
            .filter(|_| is_call(req.path()));
        return how.is_some_and(|how| is(how.as_bytes()));
    }
    let says = |name: &str| ENCODINGS.iter().any(|e| name.eq_ignore_ascii_case(e));
    let mut headers = req.headers().iter();
    headers.any(|h| says(h.name) && is(h.value.trim_ascii()))
}

/// Turns a compressed request away in the way of its protocol, which also
/// has the server say what it does read.
fn refuse_compressed(req: &Request<'_>) -> Response {
    if !is_call(req.path()) {
        let refusal = Refusal {
            status: StatusCode::UNSUPPORTED_MEDIA_TYPE,
            ..COMPRESSED
        };
        let answer = refusal.answer(Speaks::Http);
        return answer.header("accept-encoding", "identity");
    }
    let to = speaks(req);
    let reads = match to {
        Speaks::Grpc | Speaks::GrpcWeb => "grpc-accept-encoding",
        Speaks::ConnectStream(_) => "connect-accept-encoding",
        Speaks::Connect | Speaks::Http => "accept-encoding",
    };
    COMPRESSED.answer(to).header(reads, "identity")
}

/// What the caller of `req` reads. A call of the API is never plain HTTP: a
/// Connect call made with GET says what it is in its address only.
fn speaks(req: &Request<'_>) -> Speaks {
    match Speaks::of(req) {
        Speaks::Http if is_call(req.path()) => Speaks::Connect,
        speaks => speaks,
    }
}

#[cfg(test)]
mod tests;
