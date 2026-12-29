// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! The server's language models over the HTTP API OpenAI's clients speak,
//! under /v1: chat completions, completions, embeddings and the model list,
//! with answers streamed as server-sent events on request, search
//! re-ranking, and speech to text as audio transcriptions and translations.
//! Apps and libraries made for OpenAI point their base URL here and send a
//! mimir API key; keys, per-model access and limits apply as for any other
//! call. internal/openai.

mod answer;
mod audio;
mod chat;
pub(crate) mod json;
mod lists;
mod tools;

use std::rc::Rc;

use kakarot::{Code, Ctx, Error};
use kinetio_http::stream::{BodyReader, ResponseWriter};
use kinetio_http::{Method, Request, StatusCode};
use serde::de::DeserializeOwned;

use crate::accounts::service::valid_id;
use crate::auth::{failed_precondition, rate_limited, Guard, Principal};
use crate::documents::library::Library;
use crate::downloads::reply::{Body, Reply};
use crate::predict::{Asker, Asks};
use crate::settings::gojson::Obj;
use crate::streamed::{read, text_of, with_key, Sending, Streamed};

/// The largest request body read, but for a recording.
const MAX_BODY: usize = 1 << 20;

const PATH: &str = "/v1/";

const NO_SUCH_PATH: &str = "This server answers /v1/models, /v1/chat/completions, /v1/completions, /v1/embeddings, /v1/rerank, /v1/audio/transcriptions and /v1/audio/translations.";

/// Whether a request is one of these calls.
#[must_use]
pub fn serves(req: &Request<'_>) -> bool {
    req.path().starts_with(PATH)
}

/// One of the calls.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Call {
    Models,
    Chat,
    Completions,
    Embeddings,
    Rerank,
    Transcriptions,
    Translations,
}

impl Call {
    fn of(method: Method, path: &str) -> Option<Call> {
        let read = matches!(method, Method::Get | Method::Head);
        let sent = method == Method::Post;
        match path {
            "/v1/models" if read => Some(Call::Models),
            "/v1/chat/completions" if sent => Some(Call::Chat),
            "/v1/completions" if sent => Some(Call::Completions),
            "/v1/embeddings" if sent => Some(Call::Embeddings),
            "/v1/rerank" if sent => Some(Call::Rerank),
            "/v1/audio/transcriptions" if sent => Some(Call::Transcriptions),
            "/v1/audio/translations" if sent => Some(Call::Translations),
            _ => None,
        }
    }
}

/// Why a call isn't answered: an HTTP status, an OpenAI error type and a
/// message.
#[derive(Debug)]
struct Refused {
    status: u16,
    kind: &'static str,
    message: String,
}

type Answered = Result<Reply, Refused>;

impl Refused {
    fn new(status: u16, kind: &'static str, message: impl Into<String>) -> Refused {
        Refused {
            status,
            kind,
            message: message.into(),
        }
    }

    /// The request itself is wrong.
    fn invalid(message: impl Into<String>) -> Refused {
        Refused::new(400, "invalid_request_error", message)
    }

    /// The refusal of an error of this server. Go's `describe`.
    fn of(e: Error) -> Refused {
        let (status, kind) = if e.is(Code::INVALID) || e.is(failed_precondition()) {
            (400, "invalid_request_error")
        } else if e.is(Code::NOT_FOUND) {
            (404, "model_not_found")
        } else if e.is(Code::FORBIDDEN) {
            (403, "permission_denied")
        } else if e.is(rate_limited()) {
            (429, "rate_limit_exceeded")
        } else if e.is(Code::UNAVAILABLE) {
            (503, "server_error")
        } else if e.is(Code::CANCELED) {
            (499, "canceled")
        } else {
            let sorry = "Something went wrong on the server.";
            return Refused::new(500, "server_error", sorry);
        };
        Refused::new(status, kind, e.message)
    }

    fn json(&self) -> String {
        let said = Obj::new()
            .str("code", self.kind)
            .str("message", &self.message)
            .str("type", self.kind);
        Obj::new().raw("error", &said.end()).end()
    }

    fn reply(&self) -> Reply {
        let failed = StatusCode::INTERNAL_SERVER_ERROR;
        let status = StatusCode::from_u16(self.status).unwrap_or(failed);
        Reply::json(status, self.json())
    }
}

impl From<Error> for Refused {
    fn from(e: Error) -> Refused {
        Refused::of(e)
    }
}

/// Who calls, and the context their limits answer in.
struct Caller {
    ctx: Ctx,
    p: Rc<Principal>,
}

impl Caller {
    fn asker(&self) -> Asker<'_> {
        Asker::Caller(&self.ctx, &self.p)
    }
}

/// The calls, answered on one core.
pub struct OpenAi {
    guard: Guard,
    asks: Rc<Asks>,
    library: Rc<Library>,
}

impl OpenAi {
    pub fn new(guard: Guard, asks: Rc<Asks>, library: Rc<Library>) -> OpenAi {
        OpenAi {
            guard,
            asks,
            library,
        }
    }

    /// Whoever calls, with their API key.
    async fn signed_in(&self, req: &Request<'_>) -> Result<Caller, Refused> {
        match with_key(&self.guard, req).await {
            Ok((ctx, p)) => Ok(Caller { ctx, p }),
            Err((status, why)) => {
                let forbidden = status == StatusCode::FORBIDDEN;
                let kind = if forbidden {
                    "permission_denied"
                } else {
                    "invalid_api_key"
                };
                Err(Refused::new(status.as_u16(), kind, why))
            }
        }
    }

    async fn answer(
        &self,
        call: Call,
        req: &Request<'_>,
        by: &Caller,
        body: BodyReader,
    ) -> Answered {
        match call {
            Call::Embeddings => self.embeddings(by, &sent(req, body).await?).await,
            Call::Rerank => self.rerank(by, &sent(req, body).await?).await,
            Call::Transcriptions => self.listen(req, by, body, false).await,
            Call::Translations => self.listen(req, by, body, true).await,
            Call::Models | Call::Chat | Call::Completions => self.models(by).await,
        }
    }
}

impl Streamed for OpenAi {
    fn serves(&self, req: &Request<'_>) -> bool {
        serves(req)
    }

    fn serve<'a>(
        &'a self,
        req: &'a Request<'_>,
        body: BodyReader,
        to: ResponseWriter,
    ) -> Sending<'a> {
        Box::pin(self.sent(req, body, to))
    }
}

impl OpenAi {
    async fn sent(&self, req: &Request<'_>, body: BodyReader, response: ResponseWriter) {
        let answered = match Call::of(req.method(), req.path()) {
            None => Err(Refused::new(404, "not_found", NO_SUCH_PATH)),
            Some(call) => match self.signed_in(req).await {
                Err(e) => Err(e),
                // The two that may stream their answer send it themselves.
                Ok(by) if call == Call::Chat => return self.chat(req, &by, body, response).await,
                Ok(by) if call == Call::Completions => {
                    return self.completions(req, &by, body, response).await
                }
                Ok(by) => self.answer(call, req, &by, body).await,
            },
        };
        send(req, answered, response).await;
    }
}

/// Sends an answer that is whole, or why there is none.
async fn send(req: &Request<'_>, answered: Answered, to: ResponseWriter) {
    let reply = answered.unwrap_or_else(|e| e.reply());
    reply.send(req, to, "openai").await;
}

/// The JSON sent with a request.
async fn sent(req: &Request<'_>, body: BodyReader) -> Result<String, Refused> {
    let large = "The request can be at most 1 MB.";
    let large = || Refused::new(413, "invalid_request_error", large);
    let body = read(req, body, MAX_BODY).await.ok_or_else(large)?;
    Ok(text_of(body))
}

fn not_json(why: impl std::fmt::Display) -> Refused {
    Refused::invalid(format!(
        "The request isn't valid JSON for this endpoint: {why}"
    ))
}

fn parse<T: DeserializeOwned>(sent: &str) -> Result<T, Refused> {
    // serde fills a struct from a list too; no request is one.
    if sent.trim_start().starts_with('[') {
        return Err(not_json("a list isn't a request"));
    }
    serde_json::from_str(sent).map_err(not_json)
}

/// A plain text answer.
fn text(kind: &str, body: String) -> Reply {
    Reply::new(StatusCode::OK, kind, Body::Whole(body.into_bytes()))
}

/// Random letters and digits for an id: 24 of them.
fn random_id() -> String {
    let mut b = [0u8; 12];
    // It only tells answers apart, so one without randomness still works.
    let _ = getrandom::fill(&mut b);
    b.iter().map(|b| format!("{b:02x}")).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_what_go_s_patterns_do() {
        let of = |m, p| Call::of(m, p);
        assert_eq!(of(Method::Get, "/v1/models"), Some(Call::Models));
        assert_eq!(of(Method::Head, "/v1/models"), Some(Call::Models));
        assert_eq!(of(Method::Post, "/v1/models"), None);
        assert_eq!(of(Method::Post, "/v1/chat/completions"), Some(Call::Chat));
        assert_eq!(of(Method::Get, "/v1/chat/completions"), None);
        assert_eq!(of(Method::Post, "/v1/chat/completions/"), None);
        assert_eq!(of(Method::Post, "/v1/images/generations"), None);
    }

    #[test]
    fn errors_are_told_as_go_tells_them() {
        let of = |code, why: &str| Refused::of(Error::new(code, why.to_owned()));
        let gone = of(Code::NOT_FOUND, "There's no <model>.");
        assert_eq!(gone.status, 404);
        assert_eq!(
            gone.json(),
            r#"{"error":{"code":"model_not_found","message":"There's no \u003cmodel\u003e.","type":"model_not_found"}}"#
        );
        assert_eq!(of(rate_limited(), "Slow down.").status, 429);
        let broke = of(Code::INTERNAL, "the disk is gone");
        assert_eq!(broke.status, 500);
        assert_eq!(broke.message, "Something went wrong on the server.");
        assert_eq!(broke.reply().status.as_u16(), 500);
    }
}
