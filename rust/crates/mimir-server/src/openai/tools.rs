// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! Tool calling follows the format most open chat models learned it in
//! (Qwen 2.5 and 3, Hermes, and others that copied them): the tools are
//! listed as JSON inside `<tools>` in the instructions, the model writes
//! each call as `{"name": ..., "arguments": ...}` inside `<tool_call>`, and
//! the tools' answers come back inside `<tool_response>` in a user turn.
//! Models that write a bare call object instead, as Llama 3.1 does, are
//! read too.

use serde::Deserialize;
use serde_json::value::RawValue;
use serde_json::{json, Value};

use super::json::{compact, compact_safe};
use super::random_id;
use crate::settings::gojson::{quote, Obj};
use crate::text::go_quote;

const OPEN: &str = "<tool_call>";
const CLOSE: &str = "</tool_call>";
const MAX_TOOLS: usize = 128;
/// The space that may stand around a call.
const SPACE: [char; 4] = [' ', '\t', '\r', '\n'];

/// One function the caller offers the model.
#[derive(Deserialize)]
pub struct Tool {
    #[serde(default, rename = "type")]
    kind: Option<String>,
    #[serde(default)]
    function: Option<Function>,
}

#[derive(Default, Deserialize)]
struct Function {
    #[serde(default)]
    name: Option<String>,
    #[serde(default)]
    description: Option<String>,
    #[serde(default)]
    parameters: Option<Box<RawValue>>,
}

/// A call an assistant made earlier in the chat.
#[derive(Deserialize)]
pub struct Earlier {
    #[serde(default)]
    function: Option<EarlierFunction>,
}

#[derive(Default, Deserialize)]
struct EarlierFunction {
    #[serde(default)]
    name: Option<String>,
    #[serde(default)]
    arguments: Option<String>,
}

/// One call the model asked for.
#[derive(Clone, Debug, PartialEq)]
pub struct Call {
    pub id: String,
    pub name: String,
    pub arguments: String,
}

impl Call {
    /// As OpenAI writes it.
    pub fn json(&self) -> Value {
        json!({
            "id": self.id,
            "type": "function",
            "function": {"name": self.name, "arguments": self.arguments},
        })
    }
}

/// A function offered, and its signature as the model reads it.
struct Offered {
    name: String,
    signature: String,
}

/// What a chat request says about tools: which the model may call, and how.
pub struct ToolUse {
    tools: Vec<Offered>,
    /// The model has to call a tool.
    pub must: bool,
    /// The one it has to call.
    only: Option<String>,
    /// Only the first call counts, for `parallel_tool_calls` false.
    one: bool,
}

fn name_fits(n: &str) -> bool {
    (1..=64).contains(&n.len())
        && n.bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'.' | b'-'))
}

impl ToolUse {
    /// Checks a request's tools and `tool_choice`: `None` when the model is
    /// offered no tools, as for "none". Go's `readTools`.
    pub fn of(
        tools: Vec<Tool>,
        choice: Option<&RawValue>,
        parallel: Option<bool>,
    ) -> Result<Option<ToolUse>, String> {
        if tools.len() > MAX_TOOLS {
            return Err(format!("tools can have at most {MAX_TOOLS} functions"));
        }
        let mut offered: Vec<Offered> = Vec::with_capacity(tools.len());
        for t in tools {
            let t = read_tool(t)?;
            if offered.iter().any(|o| o.name == t.name) {
                return Err(format!("two functions are called {}", t.name));
            }
            offered.push(t);
        }
        let mut u = ToolUse {
            tools: offered,
            must: false,
            only: None,
            one: parallel == Some(false),
        };
        let choice = choice.map(RawValue::get);
        let choice = choice.map_or(Ok(Value::Null), serde_json::from_str);
        let none = match choice {
            Ok(Value::Null) => false,
            Ok(Value::String(mode)) => match mode.as_str() {
                "auto" => false,
                "none" => true,
                "required" => {
                    u.must = true;
                    false
                }
                _ => {
                    return Err(format!(
                        "tool_choice is auto, none, required or a function, not {}",
                        go_quote(&mode)
                    ))
                }
            },
            Ok(v) if v["type"] == "function" => {
                let name = v["function"]["name"].as_str().unwrap_or("");
                if !u.has(name) {
                    return Err(format!(
                        "tool_choice names {}, which isn't one of the tools",
                        go_quote(name)
                    ));
                }
                u.must = true;
                u.only = Some(name.to_owned());
                false
            }
            _ => {
                return Err(r#"tool_choice is auto, none, required or {"type": "function", "function": {"name": ...}}"#.to_owned())
            }
        };
        if u.must && u.tools.is_empty() {
            return Err(
                "tool_choice asks for a tool call, but the request has no tools".to_owned(),
            );
        }
        Ok((!none && !u.tools.is_empty()).then_some(u))
    }

    fn has(&self, name: &str) -> bool {
        self.tools.iter().any(|t| t.name == name)
    }

    /// What the model reads about its tools, after the rest of its
    /// instructions.
    pub fn instructions(&self) -> String {
        let mut b = String::from("# Tools\n\nYou may call one or more functions to assist with the user query.\n\nYou are provided with function signatures within <tools></tools> XML tags:\n<tools>");
        let wanted = |t: &&Offered| self.only.as_ref().is_none_or(|only| t.name == *only);
        for t in self.tools.iter().filter(wanted) {
            b.push('\n');
            b.push_str(&t.signature);
        }
        b.push_str("\n</tools>\n\nFor each function call, return a json object with function name and arguments within <tool_call></tool_call> XML tags:\n<tool_call>\n{\"name\": <function-name>, \"arguments\": <args-json-object>}\n</tool_call>");
        if let Some(only) = &self.only {
            b.push_str(&format!("\n\nCall the function {only} now."));
        } else if self.must {
            b.push_str("\n\nCall at least one function now.");
        }
        b
    }

    /// Splits what the model wrote into the text before its first call, as
    /// written, and the calls. A model that wrote no call it was offered
    /// gives the whole text and no calls.
    pub fn read<'a>(&self, text: &'a str) -> (&'a str, Vec<Call>) {
        let found = match text.split_once(OPEN) {
            Some((before, rest)) => self.tagged(rest).map(|calls| (before, calls)),
            None => self.bare(text.trim()).map(|calls| ("", calls)),
        };
        match found {
            Some((before, mut calls)) if !calls.is_empty() => {
                if self.one {
                    calls.truncate(1);
                }
                (before, calls)
            }
            _ => (text, Vec::new()),
        }
    }

    /// The calls of a text that follows the first opening tag; `None` when
    /// one of them isn't a call of a function offered.
    fn tagged(&self, mut rest: &str) -> Option<Vec<Call>> {
        let mut calls = Vec::new();
        loop {
            // The answer may have run out before the call was closed.
            let (body, after) = rest.split_once(CLOSE).unwrap_or((rest, ""));
            calls.push(self.call(body)?);
            match after.trim_start_matches(SPACE).strip_prefix(OPEN) {
                Some(next) => rest = next,
                None => return Some(calls),
            }
        }
    }

    /// The calls of a text that is one bare call, or several, one after
    /// another on lines of their own or separated by ";" as Llama 3.1
    /// writes them.
    fn bare(&self, text: &str) -> Option<Vec<Call>> {
        if !text.starts_with('{') {
            return None;
        }
        let (mut rest, mut calls) = (text, Vec::new());
        while !rest.is_empty() {
            let mut values = serde_json::Deserializer::from_str(rest).into_iter::<&RawValue>();
            let part = values.next()?.ok()?.get();
            calls.push(self.call(part)?);
            let left = rest.get(values.byte_offset()..)?;
            rest = left.trim_start_matches(SPACE.as_slice());
            rest = rest.trim_start_matches([' ', '\t', '\r', '\n', ';']);
        }
        Some(calls)
    }

    /// Reads one call: `{"name": ..., "arguments": {...}}`, with
    /// "parameters" for "arguments" as Llama writes it. A call of a
    /// function that wasn't offered isn't one.
    fn call(&self, body: &str) -> Option<Call> {
        #[derive(Deserialize)]
        struct Raw {
            name: String,
            #[serde(default)]
            arguments: Option<Box<RawValue>>,
            #[serde(default)]
            parameters: Option<Box<RawValue>>,
        }
        let raw: Raw = serde_json::from_str(body.trim()).ok()?;
        if !self.has(&raw.name) {
            return None;
        }
        let sent = raw.arguments.or(raw.parameters);
        let arguments = match sent.as_deref().map(RawValue::get) {
            None => "{}".to_owned(),
            // Arguments may already be written as a string of JSON.
            Some(json) => serde_json::from_str(json).unwrap_or_else(|_| compact(json)),
        };
        Some(Call {
            id: format!("call_{}", random_id()),
            name: raw.name,
            arguments,
        })
    }
}

fn read_tool(t: Tool) -> Result<Offered, String> {
    let kind = t.kind.unwrap_or_default();
    if kind != "function" {
        return Err(format!(
            "tools can be functions only, not {}",
            go_quote(&kind)
        ));
    }
    let f = t.function.unwrap_or_default();
    let name = f.name.unwrap_or_default();
    if !name_fits(&name) {
        return Err(format!(
            "a function's name is 1 to 64 letters, digits, _, . or -, not {}",
            go_quote(&name)
        ));
    }
    let mut function = Obj::new()
        .str("name", &name)
        .str_omit("description", f.description.as_deref().unwrap_or(""));
    if let Some(p) = &f.parameters {
        if !p.get().starts_with('{') {
            return Err(format!(
                "the parameters of {name} must be a JSON schema object"
            ));
        }
        function = function.raw("parameters", &compact_safe(p.get()));
    }
    let signature = Obj::new()
        .str("type", "function")
        .raw("function", &function.end())
        .end();
    Ok(Offered { name, signature })
}

/// An assistant's earlier tool calls as the model writes them, after any
/// text it wrote first.
pub fn write_calls(text: String, calls: Vec<Earlier>) -> String {
    let mut out = text;
    for c in calls {
        let f = c.function.unwrap_or_default();
        let sent = f.arguments.unwrap_or_default();
        let arguments = match serde_json::from_str::<&RawValue>(&sent) {
            Ok(_) => compact_safe(&sent),
            Err(_) => quote(&sent),
        };
        let call = Obj::new()
            .str("name", f.name.as_deref().unwrap_or(""))
            .raw("arguments", &arguments)
            .end();
        if !out.is_empty() {
            out.push('\n');
        }
        out.push_str(&format!("{OPEN}\n{call}\n{CLOSE}"));
    }
    out
}

/// One tool's answer as the model reads it.
pub fn write_response(content: &str) -> String {
    format!("<tool_response>\n{content}\n</tool_response>")
}

/// Passes on a streamed answer's text while holding back what may be a tool
/// call, which is sent whole once the answer is done.
#[derive(Default)]
pub struct Streamer {
    held: String,
    /// How many bytes of the answer were passed on.
    pub sent: usize,
    /// Something other than space was written.
    started: bool,
    /// A call has begun, or the answer opened with "{" and may be a bare
    /// one: the rest is held back.
    in_call: bool,
}

impl Streamer {
    /// Takes the next piece of the answer and gives what can go on: "" for
    /// nothing yet.
    pub fn write(&mut self, piece: &str) -> String {
        if self.in_call {
            return String::new();
        }
        self.held.push_str(piece);
        if !self.started {
            let said = self.held.trim_start_matches(SPACE);
            if said.is_empty() {
                return String::new();
            }
            self.started = true;
            if said.starts_with('{') {
                self.in_call = true;
                return String::new();
            }
        }
        let go = match self.held.find(OPEN) {
            Some(at) => {
                self.in_call = true;
                at
            }
            // An ending that may be the start of a call stays.
            None => {
                let starts = (1..OPEN.len()).rev().filter_map(|n| OPEN.get(..n));
                let kept = starts.into_iter().find(|s| self.held.ends_with(s));
                self.held.len() - kept.map_or(0, str::len)
            }
        };
        let rest = self.held.split_off(go);
        let out = std::mem::replace(&mut self.held, rest);
        self.sent += out.len();
        out
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    fn tools(json: &str) -> Vec<Tool> {
        serde_json::from_str(json).unwrap()
    }

    fn raw(json: &str) -> Box<RawValue> {
        RawValue::from_string(json.to_owned()).unwrap()
    }

    const WEATHER: &str = r#"[{"type":"function","function":{"name":"get_weather","description":"The weather <now>","parameters":{"type": "object", "properties": {"city": {"type": "string"}}}}},{"type":"function","function":{"name":"now"}}]"#;

    fn offered(choice: Option<&str>, parallel: Option<bool>) -> ToolUse {
        let choice = choice.map(raw);
        ToolUse::of(tools(WEATHER), choice.as_deref(), parallel)
            .unwrap()
            .unwrap()
    }

    #[test]
    fn tools_are_checked_as_go_checks_them() {
        let of = |t: &str, choice: Option<&str>| {
            let choice = choice.map(raw);
            ToolUse::of(tools(t), choice.as_deref(), None).map(|u| u.is_some())
        };
        assert_eq!(of("[]", None), Ok(false));
        assert_eq!(of(WEATHER, None), Ok(true));
        assert_eq!(of(WEATHER, Some("null")), Ok(true));
        assert_eq!(of(WEATHER, Some("\"none\"")), Ok(false));
        let named = r#"{"type":"function","function":{"name":"now"}}"#;
        assert_eq!(of(WEATHER, Some(named)), Ok(true));
        for (t, choice, why) in [
            (r#"[{"type":"retrieval"}]"#, None, "functions only"),
            (
                r#"[{"type":"function","function":{"name":"a b"}}]"#,
                None,
                "1 to 64 letters",
            ),
            (
                r#"[{"type":"function","function":{"name":"a"}},{"type":"function","function":{"name":"a"}}]"#,
                None,
                "two functions are called a",
            ),
            (
                r#"[{"type":"function","function":{"name":"a","parameters":[]}}]"#,
                None,
                "must be a JSON schema object",
            ),
            (WEATHER, Some("\"always\""), "not \"always\""),
            (
                WEATHER,
                Some("3"),
                "tool_choice is auto, none, required or {",
            ),
            (
                WEATHER,
                Some(r#"{"type":"function","function":{"name":"b"}}"#),
                "names \"b\"",
            ),
            ("[]", Some("\"required\""), "has no tools"),
        ] {
            let e = of(t, choice).unwrap_err();
            assert!(e.contains(why), "{e}");
        }
    }

    #[test]
    fn the_model_reads_the_tools_as_go_writes_them() {
        let all = offered(None, None).instructions();
        assert!(all.contains("<tools>\n{\"type\":\"function\",\"function\":{\"name\":\"get_weather\",\"description\":\"The weather \\u003cnow\\u003e\",\"parameters\":{\"type\":\"object\",\"properties\":{\"city\":{\"type\":\"string\"}}}}}\n{\"type\":\"function\",\"function\":{\"name\":\"now\"}}\n</tools>"), "{all}");
        assert!(all.ends_with("</tool_call>"));
        let must = offered(Some("\"required\""), None).instructions();
        assert!(must.ends_with("\n\nCall at least one function now."));
        let named = r#"{"type":"function","function":{"name":"now"}}"#;
        let one = offered(Some(named), None).instructions();
        assert!(one.ends_with("\n\nCall the function now now."));
        assert!(!one.contains("get_weather"));
    }

    fn calls(u: &ToolUse, text: &str) -> (String, Vec<(String, String)>) {
        let (before, calls) = u.read(text);
        let all = calls.into_iter().map(|c| (c.name, c.arguments));
        (before.to_owned(), all.collect())
    }

    fn call(name: &str, arguments: &str) -> (String, String) {
        (name.to_owned(), arguments.to_owned())
    }

    #[test]
    fn calls_are_read_from_what_a_model_wrote() {
        let u = offered(None, None);
        let oslo = call("get_weather", r#"{"city":"Oslo"}"#);
        let text = "Let me look.\n<tool_call>\n{\"name\": \"get_weather\", \"arguments\": {\"city\": \"Oslo\"}}\n</tool_call>";
        assert_eq!(
            calls(&u, text),
            ("Let me look.\n".into(), vec![oslo.clone()])
        );
        // Two, the last cut off before its end tag.
        let two = format!("{text}\n<tool_call>{{\"name\":\"now\"}}");
        assert_eq!(calls(&u, &two).1, vec![oslo.clone(), call("now", "{}")]);
        assert_eq!(calls(&offered(None, Some(false)), &two).1.len(), 1);
        // Bare, as Llama writes them, with a string of arguments.
        let bare = r#"{"name":"get_weather","parameters":{"city":"Oslo"}}; {"name":"now","arguments":"{\"a\":1}"}"#;
        assert_eq!(
            calls(&u, bare),
            (String::new(), vec![oslo, call("now", r#"{"a":1}"#)])
        );
        // None of these is a call of a tool that was offered.
        for text in [
            "Sunny, 20 degrees.",
            "<tool_call>{\"name\":\"rm\"}</tool_call>",
            "<tool_call>get_weather</tool_call>",
            "{\"weather\":\"sunny\"}",
            "{\"name\":\"now\"} and so on",
            "",
        ] {
            assert_eq!(calls(&u, text), (text.to_owned(), Vec::new()), "{text}");
        }
    }

    #[test]
    fn earlier_calls_are_written_as_the_model_writes_them() {
        let sent: Vec<Earlier> = serde_json::from_str(
            r#"[{"id":"1","type":"function","function":{"name":"now","arguments":"{ \"a\": 1 }"}},{"function":{"name":"b","arguments":"oops"}}]"#,
        )
        .unwrap();
        assert_eq!(
            write_calls("Hm.".to_owned(), sent),
            "Hm.\n<tool_call>\n{\"name\":\"now\",\"arguments\":{\"a\":1}}\n</tool_call>\n<tool_call>\n{\"name\":\"b\",\"arguments\":\"oops\"}\n</tool_call>"
        );
    }

    /// What goes out of a text that comes in pieces of n bytes.
    fn streamed(text: &str, n: usize) -> (String, usize) {
        let mut s = Streamer::default();
        let mut out = String::new();
        for piece in text.as_bytes().chunks(n) {
            out.push_str(&s.write(std::str::from_utf8(piece).unwrap()));
        }
        (out, s.sent)
    }

    #[test]
    fn a_stream_holds_back_what_may_be_a_call() {
        for n in [1, 3, 7, 100] {
            let text = "Let me look. <tool_call>{\"name\":\"now\"}</tool_call>";
            assert_eq!(streamed(text, n), ("Let me look. ".to_owned(), 13));
            assert_eq!(streamed(" {\"name\":\"now\"}", n), (String::new(), 0));
            assert_eq!(streamed("a <b> c", n), ("a <b> c".to_owned(), 7));
            // The start of a tag stays until more is known.
            assert_eq!(streamed("a <tool", n), ("a ".to_owned(), 2));
        }
    }
}
