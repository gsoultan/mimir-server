// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! Questions about a team's data asked in plain words in the web app, such as
//! "which customers in Surabaya will likely leave?". A language model of the
//! team picks which of the server's tools to use (which model to ask about
//! which dataset, or which documents to read), the server runs them as the
//! person asking, and the model answers from what they returned. The person
//! sees each step, and the rows a model was asked about as a table.
//!
//! Each step the model writes is a JSON object in a fixed shape, which the
//! server makes it keep to as it writes, so even a small model's steps can
//! always be read.

mod prompt;
mod steps;
mod table;

use std::rc::Rc;

use kakarot::{Code, Ctx, Error, Result};
use kinetio_http::stream::{BodyReader, ResponseWriter};
use kinetio_http::{Method, Request, StatusCode};
use mimir_runtime::{ROLE_ASSISTANT, ROLE_USER};
use serde::{Deserialize, Serialize};
use serde_json::value::RawValue;

use crate::asking::Shelved;
use crate::auth::{failed_precondition, rate_limited, Guard};
use crate::downloads::reply::Reply;
use crate::log;
use crate::mcp::toolbox::{or_default, Toolbox};
use crate::predict::Asks;
use crate::settings::gojson::Obj;
use crate::streamed::{read, start, text_of, Sending, Streamed};
use table::Table;

/// Where the web app asks.
pub const PATH: &str = "/api/ask-data";

/// The call whoever asks must be allowed to make.
const LIKE: &str = "/mimir.v1.PredictService/Chat";

/// The largest request read.
const MAX_BODY: usize = 1 << 20;
/// The longest question, in characters, and the most earlier turns sent
/// with it.
const MAX_QUESTION: usize = 2000;
const MAX_TURNS: usize = 20;

/// Whether a request is a question about data.
#[must_use]
pub fn serves(req: &Request<'_>) -> bool {
    req.method() == Method::Post && req.path() == PATH
}

/// One message of the conversation so far.
#[derive(Deserialize)]
struct Turn {
    /// user or assistant.
    #[serde(default, deserialize_with = "or_default")]
    role: String,
    #[serde(default, deserialize_with = "or_default")]
    content: String,
}

/// A question, with the conversation before it.
#[derive(Deserialize)]
struct Asked {
    /// The language model to think with, by id.
    #[serde(default, deserialize_with = "or_default")]
    model: String,
    #[serde(default, deserialize_with = "or_default")]
    question: String,
    #[serde(default, deserialize_with = "or_default")]
    turns: Vec<Turn>,
}

impl Asked {
    fn read(sent: &str) -> Result<Asked> {
        let read = serde_json::from_str::<Asked>(sent);
        let mut asked = read.map_err(|_| unread())?;
        asked.question = asked.question.trim().to_owned();
        if asked.question.is_empty() {
            return Err(invalid("Write a question."));
        }
        if asked.question.chars().count() > MAX_QUESTION {
            let msg = format!("A question can be at most {MAX_QUESTION} characters.");
            return Err(invalid(msg));
        }
        if asked.turns.len() > MAX_TURNS {
            return Err(invalid("This conversation is long; start a new one."));
        }
        let theirs = |t: &Turn| [ROLE_USER, ROLE_ASSISTANT].contains(&t.role.as_str());
        if !asked.turns.iter().all(theirs) {
            let msg = "Earlier turns are from the user or the assistant.";
            return Err(invalid(msg));
        }
        Ok(asked)
    }
}

/// A tool the model used: which, with what, and what it gave.
#[derive(Serialize)]
struct Step<'a> {
    tool: &'a str,
    title: &'a str,
    arguments: &'a RawValue,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    failed: bool,
    /// The tool's answer, or why it failed.
    result: &'a str,
}

/// One line of the answer: a step, then another, and at last the answer, or
/// an error.
#[derive(Default, Serialize)]
struct Event<'a> {
    #[serde(skip_serializing_if = "Option::is_none")]
    step: Option<Step<'a>>,
    #[serde(skip_serializing_if = "str::is_empty")]
    answer: &'a str,
    #[serde(skip_serializing_if = "Option::is_none")]
    table: Option<Table>,
    #[serde(skip_serializing_if = "str::is_empty")]
    error: &'a str,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    done: bool,
}

/// The lines of one answer.
struct Lines(ResponseWriter);

impl Lines {
    async fn send(&mut self, event: Event<'_>) -> Result<()> {
        // Strings and numbers: writing them can't fail.
        let mut line = serde_json::to_string(&event).unwrap_or_default();
        line.push('\n');
        let sent = self.0.write(line.as_bytes()).await;
        sent.map_err(|_| Error::new(Code::CANCELED, "The question was stopped."))
    }
}

fn unread() -> Error {
    invalid("The question can't be read.")
}

fn invalid(msg: impl Into<String>) -> Error {
    Error::new(Code::INVALID, msg.into())
}

/// An error's words for people. What broke in the server is only logged.
fn words(e: Error) -> String {
    if e.is(Code::INTERNAL) {
        log::error("ask data", &[("error", e.message.into())]);
        return "Something went wrong on the server.".to_owned();
    }
    e.message
}

fn refusal(e: Error) -> Reply {
    let status = if e.is(Code::INVALID) {
        400
    } else if e.is(Code::UNAUTHORIZED) {
        401
    } else if e.is(Code::FORBIDDEN) {
        403
    } else if e.is(Code::NOT_FOUND) {
        404
    } else if e.is(failed_precondition()) {
        412
    } else if e.is(rate_limited()) {
        429
    } else {
        500
    };
    let broke = StatusCode::INTERNAL_SERVER_ERROR;
    let status = StatusCode::from_u16(status).unwrap_or(broke);
    Reply::json(status, Obj::new().str("error", &words(e)).end())
}

/// What answers the questions, on one core.
pub struct AskData {
    guard: Guard,
    asks: Rc<Asks>,
    tools: Rc<Toolbox>,
}

impl AskData {
    pub fn new(guard: Guard, asks: Rc<Asks>, tools: Rc<Toolbox>) -> AskData {
        AskData { guard, asks, tools }
    }

    /// Whoever asks, what, and the language model to think with.
    async fn asked(
        &self,
        req: &Request<'_>,
        body: BodyReader,
    ) -> Result<(Ctx, Asked, Rc<Shelved>)> {
        let ctx = self.guard.check_as(Ctx::background(), req, LIKE).await?;
        let body = read(req, body, MAX_BODY).await.ok_or_else(unread)?;
        let asked = Asked::read(&text_of(body))?;
        let p = crate::auth::principal(&ctx).ok_or_else(crate::auth::forbidden)?;
        let model = self.asks.language_model(p, &asked.model).await?;
        Ok((ctx, asked, model))
    }
}

impl Streamed for AskData {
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

impl AskData {
    async fn sent(&self, req: &Request<'_>, body: BodyReader, mut to: ResponseWriter) {
        let (ctx, asked, model) = match self.asked(req, body).await {
            Ok(asked) => asked,
            Err(e) => return refusal(e).send(req, to, "ask data").await,
        };
        start(&mut to, "application/x-ndjson");
        let mut lines = Lines(to);
        if let Err(e) = self.ask(&ctx, &model, asked, &mut lines).await {
            let error = &words(e);
            let last = Event {
                error,
                done: true,
                ..Event::default()
            };
            if lines.send(last).await.is_err() {
                return; // whoever asked is gone
            }
        }
        lines.0.finish(None);
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    #[test]
    fn questions_are_checked() {
        let why = |sent: &str| Asked::read(sent).err().map(|e| e.message);
        assert_eq!(why(r#"{"model":"m","question":" Who? "}"#), None);
        assert_eq!(why("{").as_deref(), Some("The question can't be read."));
        let empty = r#"{"question":"  ","turns":null}"#;
        assert_eq!(why(empty).as_deref(), Some("Write a question."));
        let long = format!(r#"{{"question":"{}"}}"#, "é".repeat(MAX_QUESTION));
        assert_eq!(why(&long), None);
        let long = long.replacen('é', "éé", 1);
        assert_eq!(
            why(&long).as_deref(),
            Some("A question can be at most 2000 characters.")
        );
        let other = r#"{"question":"Who?","turns":[{"role":"system","content":"x"}]}"#;
        assert_eq!(
            why(other).as_deref(),
            Some("Earlier turns are from the user or the assistant.")
        );
    }

    #[test]
    fn a_line_says_only_what_there_is() {
        let line = |e: Event<'_>| serde_json::to_string(&e).unwrap();
        let answer = Event {
            answer: "Two.",
            done: true,
            ..Event::default()
        };
        assert_eq!(line(answer), r#"{"answer":"Two.","done":true}"#);
        let arguments: Box<RawValue> = serde_json::from_str(r#"{"model":"Fruit"}"#).unwrap();
        let step = Step {
            tool: "predict",
            title: "Ask a model",
            arguments: &arguments,
            failed: false,
            result: "x",
        };
        let step = Event {
            step: Some(step),
            ..Event::default()
        };
        assert_eq!(
            line(step),
            r#"{"step":{"tool":"predict","title":"Ask a model","arguments":{"model":"Fruit"},"result":"x"}}"#
        );
    }
}
