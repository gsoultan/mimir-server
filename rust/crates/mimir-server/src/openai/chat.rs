// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! What chat completions and completions ask: the settings they share, the
//! messages as the model reads them, the tools offered and the shape the
//! answer must take.

use std::rc::Rc;

use kakarot::Code;
use kinetio_http::stream::{BodyReader, ResponseWriter};
use kinetio_http::Request;
use mimir_runtime::{JsonShape, Message, ROLE_ASSISTANT, ROLE_SYSTEM, ROLE_USER};
use mimir_store as tables;
use serde::Deserialize;
use serde_json::value::RawValue;

use super::answer::{Asked, Sending, Writer};
use super::json::compact;
use super::lists::one_or_many;
use super::tools::{write_calls, write_response, Earlier, Tool, ToolUse};
use super::{not_json, parse, send, sent, valid_id, Caller, OpenAi, Refused};
use crate::asking::Shelved;
use crate::documents::service::api_name;
use crate::files;
use crate::predict::writing::{Start, Writing};
use crate::text::go_quote;

/// How many passages a chat with a collection is answered from.
const SOURCES: usize = 5;

#[derive(Default, Deserialize)]
struct StreamOptions {
    #[serde(default)]
    include_usage: Option<bool>,
}

/// The fields chat and completions share.
#[derive(Deserialize)]
struct Settings {
    #[serde(default)]
    model: Option<String>,
    #[serde(default)]
    stream: Option<bool>,
    #[serde(default)]
    max_tokens: Option<i64>,
    #[serde(default)]
    max_completion_tokens: Option<i64>,
    #[serde(default)]
    temperature: Option<f64>,
    #[serde(default)]
    seed: Option<i64>,
    #[serde(default)]
    stop: Option<Box<RawValue>>,
    #[serde(default)]
    n: Option<i64>,
    #[serde(default)]
    stream_options: Option<StreamOptions>,
}

impl Settings {
    fn of(sent: &str) -> Result<(Settings, Vec<String>), Refused> {
        let s: Settings = parse(sent)?;
        let stop = match &s.stop {
            None => Vec::new(),
            Some(raw) => one_or_many(raw.get())
                .ok_or_else(|| not_json("stop must be a string or a list of strings"))?,
        };
        Ok((s, stop))
    }

    fn model(&self) -> &str {
        self.model.as_deref().unwrap_or("")
    }

    /// How to send the answer.
    fn sending(&self) -> Sending {
        let options = self.stream_options.as_ref();
        Sending {
            stream: self.stream == Some(true),
            usage: options.is_some_and(|o| o.include_usage == Some(true)),
        }
    }

    /// The settings as they ask model m to write, with its defaults for
    /// what they leave out; what to start from is for the caller to fill.
    fn writing(&self, m: &tables::MlModel, stop: Vec<String>) -> Result<Writing, Refused> {
        if self.n.is_some_and(|n| n != 1) {
            return Err(Refused::invalid(
                "n must be 1: these models write one answer at a time",
            ));
        }
        if stop.len() > 4 {
            return Err(Refused::invalid("stop can have at most 4 strings"));
        }
        let sent = self.max_completion_tokens.or(self.max_tokens);
        let tokens = sent.map_or(m.max_tokens, |n| {
            i32::try_from(n).unwrap_or(if n < 0 { 0 } else { i32::MAX })
        });
        if tokens < 1 {
            return Err(Refused::invalid("max_tokens must be at least 1"));
        }
        Ok(Writing {
            start: Start::Chat(Vec::new()),
            max_tokens: tokens,
            temperature: self.temperature.unwrap_or(m.temperature),
            // The same bits, as Go turns one into the other.
            seed: self.seed.map_or(0, i64::cast_unsigned),
            stop,
            json: None,
        })
    }
}

#[derive(Deserialize)]
struct ChatMessage {
    #[serde(default)]
    role: Option<String>,
    #[serde(default)]
    content: Option<Box<RawValue>>,
    #[serde(default)]
    tool_calls: Option<Vec<Earlier>>,
}

#[derive(Deserialize)]
struct ChatRequest {
    #[serde(default)]
    messages: Option<Vec<ChatMessage>>,
    #[serde(default)]
    tools: Option<Vec<Tool>>,
    #[serde(default)]
    tool_choice: Option<Box<RawValue>>,
    #[serde(default)]
    parallel_tool_calls: Option<bool>,
    #[serde(default)]
    response_format: Option<ResponseFormat>,
}

/// The shape a chat's answer must take: text, any JSON object, or a JSON
/// object of a schema.
#[derive(Deserialize)]
struct ResponseFormat {
    #[serde(default, rename = "type")]
    kind: Option<String>,
    #[serde(default)]
    json_schema: Option<JsonSchema>,
}

#[derive(Deserialize)]
struct JsonSchema {
    #[serde(default)]
    schema: Option<Box<RawValue>>,
}

#[derive(Deserialize)]
struct Prompted {
    #[serde(default)]
    prompt: Option<Box<RawValue>>,
}

/// One message of a chat, its content as text.
struct Said {
    role: String,
    content: String,
    calls: Vec<Earlier>,
}

/// A message's content: a string, or a list of parts of which only text
/// parts are understood.
fn content(raw: Option<&RawValue>) -> Result<String, String> {
    #[derive(Deserialize)]
    struct Part {
        #[serde(default, rename = "type")]
        kind: Option<String>,
        #[serde(default)]
        text: Option<String>,
    }
    let Some(raw) = raw.map(RawValue::get) else {
        return Ok(String::new());
    };
    if let Ok(s) = serde_json::from_str::<String>(raw) {
        return Ok(s);
    }
    let Ok(parts) = serde_json::from_str::<Vec<Part>>(raw) else {
        return Err("a message's content must be text or a list of text parts".to_owned());
    };
    let mut out = String::new();
    for p in parts {
        let kind = p.kind.unwrap_or_default();
        if kind != "text" {
            return Err(format!("these models read text only, not {kind} parts"));
        }
        out.push_str(p.text.as_deref().unwrap_or(""));
    }
    Ok(out)
}

fn read_messages(sent: Vec<ChatMessage>) -> Result<Vec<Said>, Refused> {
    let read = |m: ChatMessage| {
        Ok(Said {
            role: m.role.unwrap_or_default(),
            content: content(m.content.as_deref()).map_err(not_json)?,
            calls: m.tool_calls.unwrap_or_default(),
        })
    };
    sent.into_iter().map(read).collect()
}

/// Compiles a format, with what to tell the model so that it means to write
/// that shape too; `None` for text.
fn shape(format: Option<ResponseFormat>) -> Result<Option<(JsonShape, String)>, Refused> {
    let Some(f) = format else {
        return Ok(None);
    };
    match f.kind.as_deref().unwrap_or("") {
        "" | "text" => Ok(None),
        "json_object" => {
            let note = "Answer with one JSON object and nothing else.";
            Ok(Some((JsonShape::any_object(), note.to_owned())))
        }
        "json_schema" => {
            let Some(schema) = f.json_schema.and_then(|s| s.schema) else {
                return Err(Refused::invalid(
                    "response_format json_schema needs json_schema.schema",
                ));
            };
            let made = JsonShape::new(schema.get().as_bytes());
            let shape = made.map_err(|e| Refused::invalid(e.reason()))?;
            let schema = compact(schema.get());
            let note = format!("Answer with one JSON object and nothing else, matching this JSON Schema:\n{schema}");
            Ok(Some((shape, note)))
        }
        other => Err(Refused::invalid(format!(
            "response_format type is text, json_object or json_schema, not {}",
            go_quote(other)
        ))),
    }
}

/// The same, with a schema compiled aside: it may fill the whole request.
async fn shape_aside(
    format: Option<ResponseFormat>,
) -> Result<Option<(JsonShape, String)>, Refused> {
    match format {
        Some(f) if f.json_schema.is_some() => files::aside(move || shape(Some(f))).await,
        f => shape(f),
    }
}

fn wrong_role(message: String) -> Refused {
    Refused::invalid(message)
}

/// The messages as the model reads them, and the instructions among them,
/// if any: system and developer messages, wherever they are. Earlier tool
/// calls and their answers are written as the model writes and reads them,
/// answers to calls made together in one user turn.
fn chat_of(said: Vec<Said>) -> Result<(Option<String>, Vec<Message>), Refused> {
    let mut instructions: Option<Vec<String>> = None;
    let mut all: Vec<Message> = Vec::with_capacity(said.len() + 1);
    let mut answers = false; // the last message is answers to tool calls
    for m in said {
        let tool = m.role == "tool";
        match m.role.as_str() {
            "system" | "developer" => instructions.get_or_insert_default().push(m.content),
            ROLE_USER => all.push(Message::new(ROLE_USER, m.content)),
            ROLE_ASSISTANT => {
                let content = write_calls(m.content, m.calls);
                all.push(Message::new(ROLE_ASSISTANT, content));
            }
            "tool" => {
                let answer = write_response(&m.content);
                match all.last_mut().filter(|_| answers) {
                    Some(last) => {
                        last.content.push('\n');
                        last.content.push_str(&answer);
                    }
                    None => all.push(Message::new(ROLE_USER, answer)),
                }
            }
            other => {
                return Err(wrong_role(format!(
                    "Messages can be from system, developer, user, assistant or tool, not {}.",
                    go_quote(other)
                )))
            }
        }
        answers = tool;
    }
    Ok((instructions.map(|all| all.join("\n\n")), all))
}

/// Adds `more` to instructions, on a line of its own.
fn add(system: &mut String, more: &str) {
    if !system.trim().is_empty() {
        system.push_str("\n\n");
    }
    system.push_str(more);
}

impl OpenAi {
    pub(super) async fn chat(
        &self,
        req: &Request<'_>,
        by: &Caller,
        body: BodyReader,
        to: ResponseWriter,
    ) {
        match self.chat_asked(req, by, body).await {
            Ok(asked) => self.write(req, by, asked, to).await,
            Err(e) => send(req, Err(e), to).await,
        }
    }

    pub(super) async fn completions(
        &self,
        req: &Request<'_>,
        by: &Caller,
        body: BodyReader,
        to: ResponseWriter,
    ) {
        match self.completion_asked(req, by, body).await {
            Ok(asked) => self.write(req, by, asked, to).await,
            Err(e) => send(req, Err(e), to).await,
        }
    }

    async fn chat_asked(
        &self,
        req: &Request<'_>,
        by: &Caller,
        body: BodyReader,
    ) -> Result<Asked, Refused> {
        let sent = sent(req, body).await?;
        let (settings, stop) = Settings::of(&sent)?;
        let mut chat: ChatRequest = parse(&sent)?;
        let said = read_messages(chat.messages.take().unwrap_or_default())?;
        let name = settings.model();
        match self.asks.language_model(&by.p, name).await {
            Ok(m) => Self::to_model(m, &settings, stop, chat, said).await,
            Err(e) if e.is(Code::NOT_FOUND) && !valid_id(name) => {
                match self.library.collection_by_api_name(&by.p, name).await {
                    Ok(c) => self.to_collection(by, c, &settings, stop, chat, said).await,
                    Err(_) => Err(e.into()),
                }
            }
            Err(e) => Err(e.into()),
        }
    }

    /// A chat with a language model.
    async fn to_model(
        m: Rc<Shelved>,
        settings: &Settings,
        stop: Vec<String>,
        req: ChatRequest,
        said: Vec<Said>,
    ) -> Result<Asked, Refused> {
        let mut w = settings.writing(&m.row, stop)?;
        let tools = ToolUse::of(
            req.tools.unwrap_or_default(),
            req.tool_choice.as_deref(),
            req.parallel_tool_calls,
        );
        let tools = tools.map_err(Refused::invalid)?;
        let shape = shape_aside(req.response_format).await?;
        if shape.is_some() && tools.is_some() {
            return Err(Refused::invalid("Use tools or a JSON response_format, not both: an answer that calls a tool isn't the JSON asked for."));
        }
        let (instructions, mut chat) = chat_of(said)?;
        // Without any sent, the model's own instructions apply.
        let mut system = instructions.unwrap_or_else(|| m.row.instructions.clone());
        if let Some(tools) = &tools {
            add(&mut system, &tools.instructions());
        }
        if let Some((shape, note)) = shape {
            w.json = Some(shape);
            add(&mut system, &note);
        }
        if !system.trim().is_empty() {
            chat.insert(0, Message::new(ROLE_SYSTEM, system));
        }
        w.start = Start::Chat(chat);
        Ok(Asked {
            name: api_name(&m.row.name),
            chat: true,
            sending: settings.sending(),
            tools,
            writing: w,
            writer: Writer::Model(m),
        })
    }

    /// A chat sent to a collection, answered from its documents: system and
    /// developer messages add to the collection's instructions, and the answer
    /// cites the passages it was given as [1], [2] and so on. Collections call
    /// no tools: tools offered are left unused, and a chat that must call one
    /// is refused.
    async fn to_collection(
        &self,
        by: &Caller,
        c: tables::Collection,
        settings: &Settings,
        stop: Vec<String>,
        req: ChatRequest,
        said: Vec<Said>,
    ) -> Result<Asked, Refused> {
        let tools = ToolUse::of(
            req.tools.unwrap_or_default(),
            req.tool_choice.as_deref(),
            req.parallel_tool_calls,
        );
        if tools.map_or(true, |u| u.is_some_and(|u| u.must)) {
            return Err(Refused::invalid("Collections answer from their documents and don't call tools; leave tool_choice out or set it to auto or none."));
        }
        let (mut extra, mut chat) = (Vec::new(), Vec::new());
        for m in said {
            match m.role.as_str() {
                "system" | "developer" => extra.push(m.content),
                ROLE_USER | ROLE_ASSISTANT => chat.push(Message::new(m.role, m.content)),
                other => {
                    return Err(wrong_role(format!(
                    "Messages can be from system, developer, user or assistant, not {}: collections don't call tools.",
                    go_quote(other)
                )))
                }
            }
        }
        let name = api_name(&c.name);
        let extra = extra.join("\n\n");
        let found = self
            .library
            .ground(&by.ctx, &by.p, c, chat, &extra, SOURCES);
        let g = found.await?;
        let writing = settings.writing(&g.model.row, stop)?;
        Ok(Asked {
            name,
            chat: true,
            sending: settings.sending(),
            tools: None,
            writing,
            writer: Writer::Collection(Box::new(g)),
        })
    }

    async fn completion_asked(
        &self,
        req: &Request<'_>,
        by: &Caller,
        body: BodyReader,
    ) -> Result<Asked, Refused> {
        let sent = sent(req, body).await?;
        let (settings, stop) = Settings::of(&sent)?;
        let asked: Prompted = parse(&sent)?;
        let prompt = asked.prompt.as_deref().map(RawValue::get);
        let prompt = one_or_many(prompt.unwrap_or("null"));
        let Some([prompt]) = prompt.as_deref() else {
            return Err(Refused::invalid(
                "prompt must be a string, or a list of one string.",
            ));
        };
        let m = self.asks.language_model(&by.p, settings.model()).await?;
        let mut writing = settings.writing(&m.row, stop)?;
        writing.start = Start::Prompt(prompt.clone());
        Ok(Asked {
            name: api_name(&m.row.name),
            chat: false,
            sending: settings.sending(),
            tools: None,
            writing,
            writer: Writer::Model(m),
        })
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use std::future::{poll_fn, Future};
    use std::pin::pin;
    use std::task::Poll;

    use super::*;

    fn said(json: &str) -> Result<Vec<Said>, Refused> {
        read_messages(serde_json::from_str(json).unwrap())
    }

    #[test]
    fn a_chat_is_read() {
        let all = said(
            r#"[{"role":"system","content":"Be kind."},{"role":"user","content":[{"type":"text","text":"Weather"},{"type":"text","text":" in Oslo?"}]},
            {"role":"assistant","content":null,"tool_calls":[{"id":"c","type":"function","function":{"name":"w","arguments":"{}"}}]},
            {"role":"tool","tool_call_id":"c","content":"Sunny"},{"role":"tool","content":"Warm"},{"role":"developer","content":"Be brief."},{"role":"user","content":"And?"}]"#,
        )
        .unwrap();
        let (system, chat) = chat_of(all).unwrap();
        assert_eq!(system.as_deref(), Some("Be kind.\n\nBe brief."));
        let chat: Vec<_> = chat.iter().map(|m| (&*m.role, &*m.content)).collect();
        assert_eq!(
            chat,
            [
                ("user", "Weather in Oslo?"),
                ("assistant", "<tool_call>\n{\"name\":\"w\",\"arguments\":{}}\n</tool_call>"),
                ("user", "<tool_response>\nSunny\n</tool_response>\n<tool_response>\nWarm\n</tool_response>"),
                ("user", "And?"),
            ]
        );
        assert_eq!(chat_of(Vec::new()).unwrap(), (None, Vec::new()));
        let why = |json: &str| match said(json).and_then(chat_of) {
            Err(e) => e.message,
            Ok(_) => String::new(),
        };
        let photo = r#"[{"role":"user","content":[{"type":"image_url"}]}]"#;
        assert!(why(photo).ends_with("these models read text only, not image_url parts"));
        assert!(why(r#"[{"role":"user","content":3}]"#).contains("a list of text parts"));
        assert!(why(r#"[{"role":"function","content":"a"}]"#).contains("not \"function\"."));
    }

    #[test]
    fn shapes_come_with_what_to_tell_the_model() {
        let of = |json: &str| shape(Some(serde_json::from_str(json).unwrap()));
        assert!(shape(None).unwrap().is_none());
        assert!(of(r#"{"type":"text"}"#).unwrap().is_none());
        assert!(of(r#"{"type":"json_object"}"#).unwrap().is_some());
        let sent =
            r#"{"type":"json_schema","json_schema":{"name":"a","schema":{ "type": "object" }}}"#;
        let (_, note) = of(sent).unwrap().unwrap();
        assert!(note.ends_with(":\n{\"type\":\"object\"}"), "{note}");
        for (json, why) in [
            (r#"{"type":"json_schema"}"#, "needs json_schema.schema"),
            (
                r#"{"type":"json_schema","json_schema":{"schema":{"type":"string"}}}"#,
                "must describe a JSON object",
            ),
            (r#"{"type":"xml"}"#, "not \"xml\""),
        ] {
            let e = of(json).err().unwrap();
            assert!(e.message.contains(why), "{}", e.message);
        }
    }

    #[test]
    fn a_schema_leaves_the_core_while_it_is_compiled() {
        let none = r#"{"type":[]},"#.repeat(40_000);
        let schema = format!(
            r#"{{"type":"object","properties":{{"a":{{"anyOf":[{none}{{"type":"null"}}]}}}}}}"#
        );
        let sent = format!(r#"{{"type":"json_schema","json_schema":{{"schema":{schema}}}}}"#);
        let format = serde_json::from_str(&sent).unwrap();
        kinetio::block_on(async {
            let mut made = pin!(shape_aside(Some(format)));
            let first = poll_fn(|cx| Poll::Ready(made.as_mut().poll(cx).is_ready()));
            assert!(!first.await, "the core compiled it");
            assert!(made.await.unwrap().is_some());
        });
    }

    #[test]
    fn settings_are_read() {
        let of = |json: &str| Settings::of(json).map(|(s, stop)| (s.max_tokens, stop));
        let (tokens, stop) = of(r#"{"max_tokens":5,"stop":"a","other":[1]}"#).unwrap();
        assert_eq!((tokens, stop), (Some(5), vec!["a".to_owned()]));
        assert_eq!(of(r#"{"stop":["a","b"]}"#).unwrap().1.len(), 2);
        assert_eq!(of(r#"{"stop":null}"#).unwrap().1.len(), 0);
        for bad in ["{", "[]", r#"{"stop":3}"#, r#"{"max_tokens":"5"}"#] {
            let e = of(bad).err().unwrap();
            assert_eq!(e.status, 400);
            assert!(e.message.starts_with("The request isn't valid JSON"));
        }
    }
}
