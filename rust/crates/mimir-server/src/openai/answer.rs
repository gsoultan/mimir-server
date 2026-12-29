// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! An answer sent whole, or as server-sent events when the request asked
//! to stream. With tools, the tool calls in it are sent as such.

use std::rc::Rc;

use chrono::Utc;
use kakarot::{Code, Error};
use kinetio_http::stream::ResponseWriter;
use kinetio_http::{Request, StatusCode};
use mimir_runtime::Generation;
use serde_json::{json, Map, Value};

use super::tools::{Streamer, ToolUse};
use super::{random_id, send, Caller, OpenAi, Refused};
use crate::asking::Shelved;
use crate::documents::ask::Grounding;
use crate::downloads::reply::Reply;
use crate::predict::writing::Writing;
use crate::streamed::start;

/// Who writes the answer.
pub enum Writer {
    Model(Rc<Shelved>),
    /// The language model of a collection, from the passages found.
    Collection(Box<Grounding>),
}

/// How the answer is sent.
#[derive(Clone, Copy)]
pub struct Sending {
    pub stream: bool,
    /// Whether the last event says how many tokens there were.
    pub usage: bool,
}

/// A request checked and ready to be answered.
pub struct Asked {
    /// The model's name, as apps call it.
    pub name: String,
    pub chat: bool,
    pub sending: Sending,
    pub tools: Option<ToolUse>,
    pub writing: Writing,
    pub writer: Writer,
}

fn finish(g: &Generation) -> &'static str {
    if g.finished {
        "stop"
    } else {
        "length"
    }
}

/// The tokens of an answer as OpenAI counts them, with the prompt's tokens
/// the model had already read for an earlier answer as cached tokens.
fn usage(g: &Generation) -> Value {
    json!({
        "prompt_tokens": g.prompt_tokens,
        "completion_tokens": g.generated_tokens,
        "total_tokens": g.prompt_tokens + g.generated_tokens,
        "prompt_tokens_details": {"cached_tokens": g.cached_tokens},
    })
}

/// What every part of one answer carries.
struct Head {
    id: String,
    name: String,
    chat: bool,
    created: i64,
}

impl Head {
    fn of(name: String, chat: bool) -> Head {
        let kind = if chat { "chatcmpl" } else { "cmpl" };
        Head {
            id: format!("{kind}-{}", random_id()),
            name,
            chat,
            created: Utc::now().timestamp(),
        }
    }

    fn with(&self, object: &str, choice: Value, usage: Option<Value>) -> Value {
        let mut out = json!({
            "id": self.id,
            "object": object,
            "created": self.created,
            "model": self.name,
            "choices": [choice],
        });
        if let (Some(usage), Some(o)) = (usage, out.as_object_mut()) {
            o.insert("usage".to_owned(), usage);
        }
        out
    }

    /// The whole answer.
    fn whole(&self, g: &Generation, tools: Option<&ToolUse>) -> Value {
        if !self.chat {
            let choice = json!({"index": 0, "finish_reason": finish(g), "text": g.text});
            return self.with("text_completion", choice, Some(usage(g)));
        }
        let (before, calls) = tools.map_or((g.text.as_str(), Vec::new()), |t| t.read(&g.text));
        let mut reason = finish(g);
        let mut message = json!({"role": "assistant", "content": g.text});
        if let (false, Some(m)) = (calls.is_empty(), message.as_object_mut()) {
            let said = before.trim();
            let content = (!said.is_empty()).then_some(said);
            m.insert("content".to_owned(), json!(content));
            let calls: Vec<Value> = calls.iter().map(|c| c.json()).collect();
            m.insert("tool_calls".to_owned(), json!(calls));
            reason = "tool_calls";
        }
        let choice = json!({"index": 0, "finish_reason": reason, "message": message});
        self.with("chat.completion", choice, Some(usage(g)))
    }

    /// One event of a streamed answer.
    fn chunk(&self, part: Part<'_>, usage: Option<Value>) -> Value {
        if !self.chat {
            let choice = json!({"index": 0, "finish_reason": part.reason, "text": part.text});
            return self.with("text_completion", choice, usage);
        }
        let mut delta = Map::new();
        if part.first {
            delta.insert("role".to_owned(), json!("assistant"));
        }
        if !part.text.is_empty() {
            delta.insert("content".to_owned(), json!(part.text));
        }
        if !part.calls.is_empty() {
            delta.insert("tool_calls".to_owned(), json!(part.calls));
        }
        let choice = json!({"index": 0, "finish_reason": part.reason, "delta": delta});
        self.with("chat.completion.chunk", choice, usage)
    }
}

/// What one event of a streamed answer says.
#[derive(Default)]
struct Part<'a> {
    text: &'a str,
    first: bool,
    reason: Option<&'a str>,
    calls: Vec<Value>,
}

/// The caller stopped listening.
fn left() -> Error {
    Error::new(
        Code::CANCELED,
        "The request ended before the model finished writing.",
    )
}

/// The events of one streamed answer, whose head goes out with the first.
struct Events {
    head: Head,
    to: ResponseWriter,
    started: bool,
    first: bool,
}

impl Events {
    fn start(&mut self) {
        if std::mem::replace(&mut self.started, true) {
            return;
        }
        start(&mut self.to, "text/event-stream");
    }

    async fn event(&mut self, data: &str) -> Result<(), Error> {
        self.start();
        let line = format!("data: {data}\n\n");
        self.to.write(line.as_bytes()).await.map_err(|_| left())
    }

    async fn part(&mut self, part: Part<'_>, usage: Option<Value>) -> Result<(), Error> {
        let first = std::mem::replace(&mut self.first, false);
        let chunk = self.head.chunk(Part { first, ..part }, usage);
        self.event(&chunk.to_string()).await
    }

    async fn text(&mut self, text: &str) -> Result<(), Error> {
        self.part(
            Part {
                text,
                ..Part::default()
            },
            None,
        )
        .await
    }

    /// Sends what is left of an answer that went out as it was written:
    /// what was held back, which is the calls or text that wasn't one, why
    /// it ended, and the end of the events.
    async fn finish(
        &mut self,
        g: &Generation,
        tools: Option<(&ToolUse, usize)>,
        with_usage: bool,
    ) -> Result<(), Error> {
        let mut reason = finish(g);
        if let Some((tools, sent)) = tools {
            let (before, calls) = tools.read(&g.text);
            let held = before.get(sent..).unwrap_or("");
            if !held.is_empty() {
                self.text(held).await?;
            }
            if !calls.is_empty() {
                let numbered = calls.iter().enumerate().map(|(i, c)| {
                    let mut call = c.json();
                    if let Some(o) = call.as_object_mut() {
                        o.insert("index".to_owned(), json!(i));
                    }
                    call
                });
                let calls = numbered.collect();
                self.part(
                    Part {
                        calls,
                        ..Part::default()
                    },
                    None,
                )
                .await?;
                reason = "tool_calls";
            }
        }
        let last = Part {
            reason: Some(reason),
            ..Part::default()
        };
        self.part(last, with_usage.then(|| usage(g))).await?;
        self.event("[DONE]").await
    }
}

impl OpenAi {
    /// Has the answer written, and sends it.
    pub(super) async fn write(
        &self,
        req: &Request<'_>,
        by: &Caller,
        asked: Asked,
        to: ResponseWriter,
    ) {
        let head = Head::of(asked.name, asked.chat);
        if asked.sending.stream {
            let events = Events {
                head,
                to,
                started: false,
                first: true,
            };
            let how = (asked.writing, asked.sending.usage);
            return self
                .stream(req, by, asked.writer, how, asked.tools, events)
                .await;
        }
        let written = match &asked.writer {
            Writer::Model(m) => self.asks.write(by.asker(), m, asked.writing).await,
            Writer::Collection(g) => {
                let done = self.library.write_grounded(by.asker(), g, asked.writing);
                done.await.map(|(w, _)| w)
            }
        };
        let answered = written.map_err(Refused::of).map(|w| {
            let whole = head.whole(&w.text, asked.tools.as_ref());
            Reply::json(StatusCode::OK, whole.to_string())
        });
        send(req, answered, to).await;
    }

    async fn stream(
        &self,
        req: &Request<'_>,
        by: &Caller,
        writer: Writer,
        (writing, usage): (Writing, bool),
        tools: Option<ToolUse>,
        mut events: Events,
    ) {
        let mut held = tools.is_some().then(Streamer::default);
        let mut tell = async |piece: String| {
            let piece = match &mut held {
                Some(held) => held.write(&piece),
                None => piece,
            };
            if piece.is_empty() {
                return Ok(());
            }
            events.text(&piece).await
        };
        let written = match &writer {
            Writer::Model(m) => self.asks.write_to(by.asker(), m, writing, tell).await,
            Writer::Collection(g) => {
                let tell = async |piece: String, _: &[_]| tell(piece).await;
                let done = self.library.write_grounded_to(by.asker(), g, writing, tell);
                done.await.map(|(w, _)| w)
            }
        };
        let done = match written {
            Ok(w) => {
                let sent = held.map_or(0, |h| h.sent);
                let tools = tools.as_ref().map(|t| (t, sent));
                events.finish(&w.text, tools, usage).await
            }
            Err(e) if !events.started => {
                return send(req, Err(Refused::of(e)), events.to).await;
            }
            // The status has gone out, so the events say what went wrong.
            Err(e) => {
                let e = Refused::of(e);
                let said = json!({"error": {"message": e.message, "type": e.kind}});
                events.event(&said.to_string()).await
            }
        };
        if done.is_ok() {
            events.to.finish(None);
        }
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    fn wrote(text: &str) -> Generation {
        Generation {
            text: text.to_owned(),
            prompt_tokens: 7,
            cached_tokens: 3,
            generated_tokens: 2,
            finished: true,
            ..Generation::default()
        }
    }

    fn tools() -> ToolUse {
        let offered = r#"[{"type":"function","function":{"name":"now"}}]"#;
        let offered = serde_json::from_str(offered).unwrap();
        ToolUse::of(offered, None, None).unwrap().unwrap()
    }

    #[test]
    fn whole_answers_are_openai_s() {
        let head = Head::of("tiny".to_owned(), true);
        let out = head.whole(&wrote("Hi"), None);
        assert_eq!(out["object"], "chat.completion");
        assert_eq!(out["model"], "tiny");
        assert!(out["id"].as_str().unwrap().starts_with("chatcmpl-"));
        assert_eq!(
            out["choices"][0],
            json!({"index": 0, "finish_reason": "stop", "message": {"role": "assistant", "content": "Hi"}})
        );
        assert_eq!(
            out["usage"],
            json!({"prompt_tokens": 7, "completion_tokens": 2, "total_tokens": 9, "prompt_tokens_details": {"cached_tokens": 3}})
        );
        let called = head.whole(&wrote("{\"name\":\"now\"}"), Some(&tools()));
        let choice = &called["choices"][0];
        assert_eq!(choice["finish_reason"], "tool_calls");
        assert_eq!(choice["message"]["content"], Value::Null);
        let call = &choice["message"]["tool_calls"][0];
        assert_eq!(call["function"], json!({"name": "now", "arguments": "{}"}));
        let text = Head::of("tiny".to_owned(), false).whole(&wrote("Hi"), None);
        assert_eq!(text["object"], "text_completion");
        assert_eq!(text["choices"][0]["text"], "Hi");
    }

    #[test]
    fn events_are_openai_s() {
        let head = Head::of("tiny".to_owned(), true);
        let first = Part {
            text: "Hi",
            first: true,
            ..Part::default()
        };
        let first = head.chunk(first, None);
        assert_eq!(first["object"], "chat.completion.chunk");
        assert_eq!(
            first["choices"][0],
            json!({"index": 0, "finish_reason": null, "delta": {"role": "assistant", "content": "Hi"}})
        );
        assert_eq!(first.get("usage"), None);
        let last = Part {
            reason: Some("stop"),
            ..Part::default()
        };
        let last = head.chunk(last, Some(json!({})));
        assert_eq!(
            last["choices"][0],
            json!({"index": 0, "finish_reason": "stop", "delta": {}})
        );
        assert_eq!(last["usage"], json!({}));
    }
}
