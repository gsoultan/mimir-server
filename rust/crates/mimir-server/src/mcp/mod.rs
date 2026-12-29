// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! AI assistants use the server's models through the Model Context Protocol,
//! at /mcp over its Streamable HTTP transport. Claude, ChatGPT, Cursor and
//! other MCP clients connect with a mimir API key and get tools to list the
//! models and collections the key may use, ask a model about one row, score a
//! whole table, and search or ask a collection of documents. Keys, per-model
//! access and limits apply as for any other call.
//!
//! The server is stateless: every request stands alone, so it hands out no
//! session id and opens no stream of its own (GET is refused, as the
//! transport allows).

pub mod answers;
mod rows;
pub mod toolbox;
pub mod tools;

use std::rc::Rc;

use kakarot::Ctx;
use kinetio::yield_now;
use kinetio_http::stream::{BodyReader, ResponseWriter};
use kinetio_http::{Method, Request, StatusCode};
use serde::{Deserialize, Serialize};
use serde_json::value::{to_raw_value, RawValue};
use serde_json::{json, Value};

use crate::auth::Guard;
use crate::downloads::reply::{Body, Reply};
use crate::streamed::{read, text_of, with_key, Sending, Streamed};
use toolbox::{Output, Toolbox};

/// Where the server answers MCP clients.
pub const PATH: &str = "/mcp";

/// The largest request read: room for a table of a few thousand short rows.
const MAX_BODY: usize = 4 << 20;

/// The most messages of a batch. Each takes a few bytes to send, and its
/// answer may be thousands.
const MAX_BATCH: usize = 100;

/// Once the answers to a batch are this large, the rest of it isn't
/// answered.
const MAX_ANSWERS: usize = 16 << 20;

/// The protocol versions spoken, newest first.
const VERSIONS: [&str; 3] = ["2025-06-18", "2025-03-26", "2024-11-05"];

// JSON-RPC error codes.
const PARSE_ERROR: i32 = -32700;
const INVALID_REQUEST: i32 = -32600;
const NO_METHOD: i32 = -32601;
const INVALID_PARAMS: i32 = -32602;

#[derive(Deserialize)]
struct Asked<'a> {
    #[serde(default)]
    jsonrpc: Option<String>,
    #[serde(default, borrow)]
    id: Option<&'a RawValue>,
    #[serde(default)]
    method: Option<String>,
    #[serde(default, borrow)]
    params: Option<&'a RawValue>,
}

/// What `initialize` says of the client that matters here.
#[derive(Default, Deserialize)]
struct Hello {
    #[serde(default, rename = "protocolVersion")]
    version: Option<String>,
}

#[derive(Deserialize)]
struct ToolCall<'a> {
    #[serde(default)]
    name: Option<String>,
    #[serde(default, borrow)]
    arguments: Option<&'a RawValue>,
}

#[derive(Serialize)]
struct RpcError {
    code: i32,
    message: String,
}

#[derive(Serialize)]
struct Answer {
    jsonrpc: &'static str,
    id: Value,
    #[serde(skip_serializing_if = "Option::is_none")]
    result: Option<Box<RawValue>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    error: Option<RpcError>,
}

impl Answer {
    fn failed(id: Value, code: i32, message: impl Into<String>) -> Answer {
        Answer {
            jsonrpc: "2.0",
            id,
            result: None,
            error: Some(RpcError {
                code,
                message: message.into(),
            }),
        }
    }

    fn told(id: Value, result: impl Serialize) -> Answer {
        Answer {
            jsonrpc: "2.0",
            id,
            // Values and strings: writing them can't fail.
            result: to_raw_value(&result).ok(),
            error: None,
        }
    }
}

#[derive(Serialize)]
struct Text<'a> {
    #[serde(rename = "type")]
    kind: &'static str,
    text: &'a str,
}

/// A tool's answer as MCP sends it: as JSON text for every client, and as
/// structured content for those that read it. A failed call is a result
/// too, so the assistant reads why and can try again.
#[derive(Serialize)]
struct Told<'a> {
    content: [Text<'a>; 1],
    #[serde(rename = "structuredContent", skip_serializing_if = "Option::is_none")]
    structured: Option<&'a RawValue>,
    #[serde(rename = "isError", skip_serializing_if = "std::ops::Not::not")]
    failed: bool,
}

impl<'a> Told<'a> {
    fn of(done: &'a Result<Output, String>) -> Told<'a> {
        let (text, structured) = match done {
            Ok(out) => (&out.text, Some(&*out.json)),
            Err(why) => (why, None),
        };
        let kind = "text";
        Told {
            content: [Text { kind, text }],
            structured,
            failed: structured.is_none(),
        }
    }
}

/// The MCP server on one core.
pub struct Mcp {
    guard: Guard,
    tools: Rc<Toolbox>,
}

impl Mcp {
    pub fn new(guard: Guard, tools: Rc<Toolbox>) -> Mcp {
        Mcp { guard, tools }
    }

    async fn reply(&self, req: &Request<'_>, body: BodyReader) -> Reply {
        if req.method() != Method::Post {
            let why = "This MCP server answers POST requests only; it opens no stream of its own.";
            let mut reply = plain(StatusCode::METHOD_NOT_ALLOWED, why);
            reply.headers.push(("allow", "POST".to_owned()));
            return reply;
        }
        let (ctx, _) = match with_key(&self.guard, req).await {
            Ok(by) => by,
            Err((status, why)) => {
                let mut reply = plain(status, &why);
                if status == StatusCode::UNAUTHORIZED {
                    let how = r#"Bearer realm="mimir""#.to_owned();
                    reply.headers.push(("www-authenticate", how));
                }
                return reply;
            }
        };
        let Some(body) = read(req, body, MAX_BODY).await else {
            let why = "A request can be at most 4 MB.";
            let why = Answer::failed(Value::Null, INVALID_REQUEST, why);
            return said(StatusCode::PAYLOAD_TOO_LARGE, &why);
        };
        self.answer(&ctx, text_of(body).trim()).await
    }

    async fn answer(&self, ctx: &Ctx, sent: &str) -> Reply {
        let nothing = || Reply::new(StatusCode::ACCEPTED, "application/json", empty());
        // A list of messages is a batch, as the 2025-03-26 version allows.
        if sent.starts_with('[') {
            let batch: Vec<&RawValue> = serde_json::from_str(sent).unwrap_or_default();
            if batch.is_empty() {
                let why = "The request isn't valid JSON-RPC.";
                let why = Answer::failed(Value::Null, PARSE_ERROR, why);
                return said(StatusCode::BAD_REQUEST, &why);
            }
            if batch.len() > MAX_BATCH {
                let why = format!("A batch can be at most {MAX_BATCH} messages.");
                let why = Answer::failed(Value::Null, INVALID_REQUEST, why);
                return said(StatusCode::BAD_REQUEST, &why);
            }
            let mut out = String::from("[");
            for one in batch {
                if out.len() > MAX_ANSWERS {
                    let why =
                        "The answers to this batch are too large together. Ask for less at once.";
                    let why = Answer::failed(Value::Null, INVALID_REQUEST, why);
                    return said(StatusCode::PAYLOAD_TOO_LARGE, &why);
                }
                if let Some(answer) = self.handle(ctx, one.get()).await {
                    if out.len() > 1 {
                        out.push(',');
                    }
                    out += &written(&answer);
                }
                // Many need nothing from elsewhere, and the core has others
                // to answer.
                yield_now().await;
            }
            if out.len() == 1 {
                return nothing();
            }
            out.push(']');
            return Reply::json(StatusCode::OK, out);
        }
        // A notification or a client's response needs no answer.
        let Some(answer) = self.handle(ctx, sent).await else {
            return nothing();
        };
        let broken = |e: &RpcError| [PARSE_ERROR, INVALID_REQUEST].contains(&e.code);
        let status = if answer.error.as_ref().is_some_and(broken) {
            StatusCode::BAD_REQUEST
        } else {
            StatusCode::OK
        };
        said(status, &answer)
    }

    /// The answer to one message, unless it needs none.
    async fn handle(&self, ctx: &Ctx, sent: &str) -> Option<Answer> {
        let asked: Asked<'_> = match serde_json::from_str(sent) {
            Ok(asked) => asked,
            Err(e) => {
                let why = format!("The request isn't valid JSON-RPC: {e}");
                return Some(Answer::failed(Value::Null, PARSE_ERROR, why));
            }
        };
        // Notifications, such as notifications/initialized, have no id.
        let id: Value = serde_json::from_str(asked.id?.get()).unwrap_or_default();
        let method = asked.method.unwrap_or_default();
        if asked.jsonrpc.as_deref() != Some("2.0") || method.is_empty() {
            let why = r#"A request needs "jsonrpc": "2.0" and a method."#;
            return Some(Answer::failed(id, INVALID_REQUEST, why));
        }
        let params = asked.params.map_or("{}", RawValue::get);
        Some(match method.as_str() {
            "initialize" => Answer::told(id, hello(params)),
            "ping" => Answer::told(id, json!({})),
            "tools/list" => Answer::told(id, json!({"tools": *tools::TOOLS})),
            "tools/call" => self.run(ctx, id, params).await,
            other => {
                let why = format!("This server doesn't answer {other}.");
                Answer::failed(id, NO_METHOD, why)
            }
        })
    }

    async fn run(&self, ctx: &Ctx, id: Value, params: &str) -> Answer {
        let Ok(call) = serde_json::from_str::<ToolCall<'_>>(params) else {
            let why = "tools/call takes a name and arguments.";
            return Answer::failed(id, INVALID_PARAMS, why);
        };
        let name = call.name.unwrap_or_default();
        let args = call.arguments.map_or("{}", RawValue::get);
        match self.tools.call(ctx, &name, args).await {
            Some(done) => Answer::told(id, Told::of(&done)),
            None => {
                let why = format!("There's no tool called {name}.");
                Answer::failed(id, INVALID_PARAMS, why)
            }
        }
    }
}

impl Streamed for Mcp {
    fn serves(&self, req: &Request<'_>) -> bool {
        serves(req)
    }

    fn serve<'a>(
        &'a self,
        req: &'a Request<'_>,
        body: BodyReader,
        to: ResponseWriter,
    ) -> Sending<'a> {
        Box::pin(async move { self.reply(req, body).await.send(req, to, "mcp").await })
    }
}

/// Whether a request is an MCP client's.
#[must_use]
pub fn serves(req: &Request<'_>) -> bool {
    req.path() == PATH
}

fn hello(params: &str) -> Value {
    let theirs = serde_json::from_str::<Hello>(params).unwrap_or_default();
    let theirs = theirs.version.unwrap_or_default();
    let known = VERSIONS.iter().find(|v| **v == theirs);
    json!({
        "protocolVersion": known.unwrap_or(&VERSIONS[0]),
        "capabilities": {"tools": {"listChanged": false}},
        "serverInfo": {
            "name": "mimir-server",
            "title": "mimir",
            "version": crate::VERSION.trim_start_matches('v'),
        },
        "instructions": tools::INSTRUCTIONS,
    })
}

fn empty() -> Body {
    Body::Whole(Vec::new())
}

/// A few words of plain text.
fn plain(status: StatusCode, words: &str) -> Reply {
    let body = Body::Whole(format!("{words}\n").into_bytes());
    Reply::new(status, "text/plain; charset=utf-8", body)
}

fn written(answer: &impl Serialize) -> String {
    // Values and strings: writing them can't fail.
    serde_json::to_string(answer).unwrap_or_default()
}

fn said(status: StatusCode, answer: &impl Serialize) -> Reply {
    Reply::json(status, written(answer))
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    #[test]
    fn a_client_gets_its_version_or_the_newest() {
        let said = |sent: &str| hello(sent)["protocolVersion"].clone();
        assert_eq!(said(r#"{"protocolVersion":"2024-11-05"}"#), "2024-11-05");
        assert_eq!(said(r#"{"protocolVersion":"1999-01-01"}"#), "2025-06-18");
        assert_eq!(said("null"), "2025-06-18");
    }

    #[test]
    fn what_a_tool_says_is_told_in_both_ways() {
        let done = Output::of(&json!({"label": "apple"}));
        let told = serde_json::to_string(&Told::of(&done)).unwrap();
        assert_eq!(
            told,
            r#"{"content":[{"type":"text","text":"{\n  \"label\": \"apple\"\n}"}],"structuredContent":{"label":"apple"}}"#
        );
        let failed = Err("No such model.".to_owned());
        assert_eq!(
            serde_json::to_string(&Told::of(&failed)).unwrap(),
            r#"{"content":[{"type":"text","text":"No such model."}],"isError":true}"#
        );
    }
}
