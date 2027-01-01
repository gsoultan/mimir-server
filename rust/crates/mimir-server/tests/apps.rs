// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! What programs and AI assistants ask: the API that programs made for
//! OpenAI speak and MCP, over HTTP with an API key, and the questions about
//! data people ask in plain words, against a real database and the tiny models of the Go
//! converter's tests. Needs MIMIR_TEST_DATABASE_URL; without it each test
//! passes untried.

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

mod common;
mod taught;

use base64::prelude::{Engine as _, BASE64_STANDARD};
use common::*;
use kinetio_http::Method::{Get, Post};
use mimir_runtime::convert;
use serde_json::{json, Value};
use taught::{put, signed, sum, Taught};

const CHAT: &str = "/v1/chat/completions";
const TRANSCRIBE: &str = "/v1/audio/transcriptions";

/// A server with some models and an app that has an API key.
struct Bench {
    db: PgDb,
    s: Running,
    team: tables::Team,
    who: String,
    key: String,
}

fn bench() -> Option<Bench> {
    let url = url_of_test();
    if url.is_empty() {
        return None;
    }
    let db = PgDb::connect(&url).unwrap();
    let team = team(&db, "Apps");
    let u = user(&db, &team.id, &format!("apps-{}@example.com", id()), 3, "");
    let (_, who) = session(&db, &u);
    let s = server(url);
    let key = String::new();
    Some(Bench {
        db,
        s,
        team,
        who,
        key,
    })
}

/// A file of the Go converter's tests.
fn test_file(name: &str) -> Vec<u8> {
    let dir = concat!(env!("CARGO_MANIFEST_DIR"), "/../../testdata/models/");
    std::fs::read(format!("{dir}{name}")).unwrap()
}

/// One of those files as a Mimir Model file.
fn converted(b: Vec<u8>) -> Vec<u8> {
    convert::to_mim(&b).unwrap().0.unwrap_or(b)
}

/// The tiny language model, made to read 4,096 tokens rather than 64, so
/// the instructions of tools fit.
fn llama() -> Vec<u8> {
    let mut b = test_file("tiny-llama.gguf");
    let key = b"llama.context_length";
    let at = b.windows(key.len()).position(|w| w == key).unwrap() + key.len();
    b[at + 4..at + 8].copy_from_slice(&4096_u32.to_le_bytes());
    converted(b)
}

/// A wavering tone as a WAV file.
fn tone(seconds: f64) -> Vec<u8> {
    let rate = 16_000_u32;
    let n = (seconds * f64::from(rate)) as u32;
    let mut out = b"RIFF".to_vec();
    out.extend((36 + n * 2).to_le_bytes());
    out.extend(b"WAVEfmt \x10\0\0\0\x01\0\x01\0");
    out.extend(rate.to_le_bytes());
    out.extend((rate * 2).to_le_bytes());
    out.extend(b"\x02\0\x10\0data");
    out.extend((n * 2).to_le_bytes());
    for i in 0..n {
        let x = f64::from(i) / f64::from(rate) * std::f64::consts::TAU;
        let v = 0.3 * (440.0 * x).sin() * (3.0 * x).sin();
        out.extend(((v * 32767.0) as i16).to_le_bytes());
    }
    out
}

impl Bench {
    /// Puts a model of these weights in the team.
    fn put(&self, name: &str, kind: &str, weights: &[u8]) -> tables::MlModel {
        let mut m = tables::MlModel {
            architecture: kind.into(),
            size_bytes: i64::try_from(weights.len()).unwrap(),
            sha256: sum(weights),
            input_shape: Vec::new(),
            labels: Vec::new(),
            features: Vec::new(),
            columns: json!([]),
            ..model(&self.team.id, name, "", &id())
        };
        put(&m, weights);
        m.insert(&self.db).unwrap();
        m
    }

    /// Gives the app a key to these models, as a viewer of them.
    fn allow(&mut self, models: &[&tables::MlModel]) {
        self.allow_as("ROLE_VIEWER", models);
    }

    fn allow_as(&mut self, role: &str, models: &[&tables::MlModel]) {
        let ids: Vec<&str> = models.iter().map(|m| m.id.as_str()).collect();
        let access = json!({"role": role, "modelIds": ids});
        let body = json!({"name": "app", "access": access}).to_string();
        let method = "ApiKeyService/CreateApiKey";
        let (status, made) = call(self.s.addr, method, &body, &signed(&self.who));
        assert_eq!(status.as_u16(), 200, "{made}");
        self.key = field(&made, "secret").to_owned();
    }

    fn send(&self, method: kinetio_http::Method, path: &str, body: &str) -> Got {
        let auth = format!("Bearer {}", self.key);
        let headers = [
            ("authorization", auth.as_str()),
            ("content-type", "application/json"),
        ];
        http(self.s.addr, method, path, body.as_bytes(), &headers)
    }

    fn post(&self, path: &str, body: &Value) -> (u16, Value) {
        let got = self.send(Post, path, &body.to_string());
        (got.status, json(got.text()))
    }

    fn told(&self, path: &str, body: &Value) -> Value {
        let (status, said) = self.post(path, body);
        assert_eq!(status, 200, "{path} {body}: {said}");
        said
    }

    /// Sends a recording as a form.
    fn record(&self, path: &str, fields: &[(&str, &str)], file: Option<(&str, &[u8])>) -> Got {
        let mut b = Vec::new();
        for (name, value) in fields {
            let head = format!("--xYz\r\ncontent-disposition: form-data; name=\"{name}\"\r\n\r\n");
            b.extend(head.as_bytes());
            b.extend(value.as_bytes());
            b.extend(b"\r\n");
        }
        if let Some((name, data)) = file {
            let about = format!("form-data; name=\"file\"; filename=\"{name}\"");
            b.extend(format!("--xYz\r\ncontent-disposition: {about}\r\n\r\n").as_bytes());
            b.extend(data);
            b.extend(b"\r\n");
        }
        b.extend(b"--xYz--\r\n");
        let auth = format!("Bearer {}", self.key);
        let headers = [
            ("authorization", auth.as_str()),
            ("content-type", "multipart/form-data; boundary=xYz"),
        ];
        http(self.s.addr, Post, path, &b, &headers)
    }
}

/// The events of a stream, but for what ends it.
fn events(got: &Got) -> Vec<Value> {
    assert_eq!(got.status, 200, "{}", got.text());
    let kind = got.header("content-type");
    assert!(kind.starts_with("text/event-stream"), "{kind}");
    let lines = got.text().lines().filter_map(|l| l.strip_prefix("data: "));
    let mut all: Vec<&str> = lines.collect();
    assert_eq!(all.pop(), Some("[DONE]"), "{}", got.text());
    all.into_iter().map(json).collect()
}

fn hello() -> Value {
    json!([{"role": "user", "content": "Hello"}])
}

fn a_tiny_chat() -> Option<(Bench, tables::MlModel)> {
    let mut b = bench()?;
    let m = b.put("Tiny Llama", "language-model", &llama());
    b.put(
        "Hidden",
        "language-model",
        &converted(test_file("tiny-llama.gguf")),
    );
    b.allow(&[&m]);
    Some((b, m))
}

#[test]
fn apps_chat_with_a_model_by_its_name() {
    let Some((b, m)) = a_tiny_chat() else { return };
    let list = json(b.send(Get, "/v1/models", "").text());
    let ids: Vec<&Value> = list["data"]
        .as_array()
        .unwrap()
        .iter()
        .map(|m| &m["id"])
        .collect();
    assert_eq!(ids, [&json!("tiny-llama")], "{list}");

    let parts = json!([{"type": "text", "text": "Hello"}]);
    let said = b.told(
        CHAT,
        &json!({"model": "tiny-llama", "max_tokens": 5, "messages": [
            {"role": "system", "content": "Be kind."}, {"role": "user", "content": parts},
        ]}),
    );
    assert_eq!(said["object"], "chat.completion");
    assert_eq!(said["choices"].as_array().unwrap().len(), 1);
    let wrote = said["usage"]["completion_tokens"].as_i64().unwrap();
    assert!((1..=5).contains(&wrote), "{said}");

    // The same answer in pieces.
    let mut ask =
        json!({"model": "tiny-llama", "max_tokens": 5, "temperature": 0, "messages": hello()});
    let whole = b.told(CHAT, &ask);
    ask["stream"] = json!(true);
    ask["stream_options"] = json!({"include_usage": true});
    let all = events(&b.send(Post, CHAT, &ask.to_string()));
    let (first, last) = (&all[0], &all[all.len() - 1]);
    assert_eq!(first["object"], "chat.completion.chunk");
    assert_eq!(first["choices"][0]["delta"]["role"], "assistant");
    assert_eq!(
        last["choices"][0]["finish_reason"],
        whole["choices"][0]["finish_reason"]
    );
    // It had read the whole prompt for the first by then.
    let counts = |of: &Value| {
        let mut usage = of["usage"].clone();
        let cached = usage["prompt_tokens_details"]["cached_tokens"].take();
        (usage, cached.as_i64().unwrap())
    };
    let ((again, cached), (before, had)) = (counts(last), counts(&whole));
    assert_eq!(again, before);
    assert!(cached >= had, "{last}");
    let pieces = all
        .iter()
        .filter_map(|e| e["choices"][0]["delta"]["content"].as_str());
    let text: String = pieces.collect();
    assert_eq!(text, whole["choices"][0]["message"]["content"]);

    let prompt =
        json!({"model": m.id, "prompt": "Once upon a time", "max_tokens": 4, "temperature": 0});
    let said = b.told("/v1/completions", &prompt);
    assert_eq!(said["object"], "text_completion");
    assert!(said["choices"][0]["text"].is_string(), "{said}");
}

#[test]
fn a_chat_has_tools_and_answers_in_shapes() {
    let Some((b, _)) = a_tiny_chat() else { return };
    // An earlier call of a tool and what it said: the model reads them all,
    // and answers in text or with calls of the tools offered.
    let city = json!({"type": "object", "properties": {"city": {"type": "string"}}});
    let asked = json!({"name": "get_weather", "arguments": "{\"city\":\"Oslo\"}"});
    let mut ask = json!({"model": "tiny-llama", "max_tokens": 5,
    "tools": [{"type": "function", "function": {"name": "get_weather", "parameters": city}}],
    "messages": [
        {"role": "user", "content": "Weather in Oslo?"},
        {"role": "assistant", "content": null,
         "tool_calls": [{"id": "call_1", "type": "function", "function": asked}]},
        {"role": "tool", "tool_call_id": "call_1", "content": "Sunny"},
    ]});
    let said = b.told(CHAT, &ask);
    let ended = said["choices"][0]["finish_reason"].as_str().unwrap();
    assert!(["stop", "length", "tool_calls"].contains(&ended), "{said}");
    ask["stream"] = json!(true);
    assert!(!events(&b.send(Post, CHAT, &ask.to_string())).is_empty());

    // Made to call a tool, it calls one, whatever a tiny model would write.
    ask["stream"] = json!(false);
    ask["max_tokens"] = json!(60);
    ask["tool_choice"] = json!("required");
    let said = b.told(CHAT, &ask);
    let calls = &said["choices"][0]["message"]["tool_calls"];
    if said["choices"][0]["finish_reason"] == "tool_calls" {
        assert_eq!(calls[0]["function"]["name"], "get_weather", "{said}");
        let sent = calls[0]["function"]["arguments"].as_str().unwrap();
        assert!(json(sent).is_object(), "{said}");
    }

    let on = json!({"type": "object", "properties": {"on": {"type": "boolean"}},
        "required": ["on"], "additionalProperties": false});
    let shape = |schema: Value| json!({"type": "json_schema", "json_schema": {"name": "answer", "schema": schema}});
    let mut ask = json!({"model": "tiny-llama", "max_tokens": 40, "messages": hello(),
        "response_format": shape(on)});
    let said = b.told(CHAT, &ask);
    let choice = &said["choices"][0];
    assert_eq!(choice["finish_reason"], "stop", "{said}");
    let answer = json(choice["message"]["content"].as_str().unwrap());
    assert!(answer["on"].is_boolean(), "{said}");
    ask["response_format"] = shape(json!({"type": "string"}));
    assert_eq!(b.post(CHAT, &ask).0, 400);
}

#[test]
fn apps_embed_and_rank_texts() {
    let Some((mut b, m)) = a_tiny_chat() else {
        return;
    };
    let ranker = b.put("Ranker", "reranker", &test_file("tiny-rerank.mim"));
    b.allow(&[&m, &ranker]);
    let texts = json!(["Once upon a time", "Once upon a time", "A dragon"]);
    let said = b.told(
        "/v1/embeddings",
        &json!({"model": "tiny-llama", "input": texts}),
    );
    let data = said["data"].as_array().unwrap();
    assert_eq!((said["object"].as_str(), data.len()), (Some("list"), 3));
    let vectors: Vec<Vec<f64>> = data
        .iter()
        .map(|d| serde_json::from_value(d["embedding"].clone()).unwrap())
        .collect();
    assert_eq!(data[2]["index"], 2);
    let dot = |a: usize, b: usize| -> f64 {
        let pairs = vectors[a].iter().zip(&vectors[b]);
        pairs.map(|(x, y)| x * y).sum()
    };
    assert!((dot(0, 0) - 1.0).abs() < 1e-3 && dot(0, 1) > 0.999 && dot(0, 2) < 0.9999);
    assert!(said["usage"]["prompt_tokens"].as_i64().unwrap() >= 3);
    let packed = json!({"model": "tiny-llama", "input": "A dragon", "encoding_format": "base64"});
    let said = b.told("/v1/embeddings", &packed);
    let bytes = BASE64_STANDARD.decode(said["data"][0]["embedding"].as_str().unwrap());
    let numbers = bytes.unwrap();
    let (numbers, []) = numbers.as_chunks() else {
        panic!("{} bytes", numbers.len());
    };
    let numbers = numbers.iter().map(|b| f32::from_le_bytes(*b));
    let numbers: Vec<f64> = numbers.map(f64::from).collect();
    assert_eq!(numbers.len(), vectors[2].len());
    assert!(numbers
        .iter()
        .zip(&vectors[2])
        .all(|(a, b)| (a - b).abs() < 1e-5));

    let ask = json!({"model": "ranker", "query": "Who?", "documents": ["one", "two", "three"],
        "top_n": 2, "return_documents": true});
    let said = b.told("/v1/rerank", &ask);
    let found = said["results"].as_array().unwrap();
    assert_eq!(found.len(), 2, "{said}");
    let score = |i: usize| found[i]["relevance_score"].as_f64().unwrap();
    assert!(score(0) >= score(1), "{said}");
}

#[test]
fn what_an_app_may_not_ask_is_refused_as_openai_does() {
    let Some((b, _)) = a_tiny_chat() else { return };
    let chat = |more: Value| {
        let mut body =
            json!({"model": "tiny-llama", "messages": [{"role": "user", "content": "hi"}]});
        for (k, v) in more.as_object().unwrap() {
            body[k] = v.clone();
        }
        body
    };
    let embed = |input: Value| json!({"model": "tiny-llama", "input": input});
    let tool = |name: &str| json!({"type": "function", "function": {"name": name}});
    let refused = [
        (
            "a model the key can't use",
            CHAT,
            chat(json!({"model": "hidden"})),
            404,
        ),
        (
            "an unknown model",
            CHAT,
            chat(json!({"model": "nope"})),
            404,
        ),
        (
            "a function's message",
            CHAT,
            chat(json!({"messages": [{"role": "function", "content": "hi"}]})),
            400,
        ),
        (
            "a tool that isn't a function",
            CHAT,
            chat(json!({"tools": [{"type": "retrieval"}]})),
            400,
        ),
        (
            "a missing tool",
            CHAT,
            chat(json!({"tools": [tool("a")], "tool_choice": tool("b")})),
            400,
        ),
        ("no messages", CHAT, chat(json!({"messages": []})), 400),
        ("two answers", CHAT, chat(json!({"n": 2})), 400),
        (
            "tokens to embed",
            "/v1/embeddings",
            embed(json!([[1, 2, 3]])),
            400,
        ),
        ("nothing to embed", "/v1/embeddings", embed(json!([])), 400),
        ("an empty text", "/v1/embeddings", embed(json!(" ")), 400),
        (
            "other dimensions",
            "/v1/embeddings",
            json!({"model": "tiny-llama", "input": "hi", "dimensions": 3}),
            400,
        ),
        ("an unknown path", "/v1/images/generations", json!({}), 404),
    ];
    for (what, path, body, status) in refused {
        let (got, said) = b.post(path, &body);
        assert_eq!(got, status, "{what}: {said}");
        let words = said["error"]["message"].as_str().unwrap_or("");
        assert!(!words.is_empty(), "{what}: {said}");
    }
    let broken = b.send(Post, "/v1/completions", "{");
    assert_eq!(broken.status, 400, "{}", broken.text());
    for auth in [None, Some("Bearer mimir_nope")] {
        let headers: Vec<(&str, &str)> = auth.iter().map(|a| ("authorization", *a)).collect();
        let got = http(b.s.addr, Get, "/v1/models", b"", &headers);
        assert_eq!(got.status, 401, "{}", got.text());
        assert!(json(got.text())["error"]["message"].is_string());
    }
}

#[test]
fn apps_have_recordings_written_out() {
    let Some(mut b) = bench() else { return };
    let whisper = converted(test_file("tiny-whisper.zip"));
    let m = b.put("Whisper Tiny", "speech-to-text", &whisper);
    b.allow(&[&m]);
    let mp3 = concat!(env!("CARGO_MANIFEST_DIR"), "/../../testdata/tone.mp3");
    let mp3 = std::fs::read(mp3).unwrap();
    let (long, short) = (tone(2.0), tone(0.5));
    let call = Some(("call.wav", &long[..]));

    let got = b.record(TRANSCRIBE, &[("model", "whisper-tiny")], call);
    assert_eq!(got.status, 200, "{}", got.text());
    assert!(json(got.text())["text"].is_string(), "{}", got.text());
    let fields = [
        ("model", m.id.as_str()),
        ("response_format", "verbose_json"),
        ("language", "en"),
    ];
    let got = b.record(TRANSCRIBE, &fields, Some(("memo.mp3", &mp3)));
    let said = json(got.text());
    assert_eq!(
        (got.status, &said["task"], &said["language"]),
        (200, &json!("transcribe"), &json!("en"))
    );
    assert!(said["duration"].as_f64().unwrap() > 1.5, "{said}");
    let as_text = |kind: &'static str| [("model", "whisper-tiny"), ("response_format", kind)];
    let got = b.record("/v1/audio/translations", &as_text("vtt"), call);
    assert_eq!(
        (got.status, got.header("content-type")),
        (200, "text/vtt; charset=utf-8")
    );
    assert!(got.text().starts_with("WEBVTT\n"), "{}", got.text());
    let got = b.record(TRANSCRIBE, &as_text("srt"), call);
    let kind = got.header("content-type");
    assert!(
        got.status == 200 && kind.starts_with("application/x-subrip"),
        "{kind}"
    );

    let small = Some(("a.wav", &short[..]));
    let tiny = [("model", "whisper-tiny")];
    let refused: [(&[(&str, &str)], _, _, _); 5] = [
        (&tiny, None, 400, "Send the recording as file"),
        (&[], small, 400, "model"),
        (
            &[("model", "nope")],
            small,
            404,
            "no speech to text model called nope",
        ),
        (&tiny, Some(("voice.m4a", &b"not audio"[..])), 400, ""),
        (&as_text("xml"), small, 400, "response_format"),
    ];
    for (fields, file, status, words) in refused {
        let got = b.record(TRANSCRIBE, fields, file);
        assert_eq!(got.status, status, "{fields:?}: {}", got.text());
        assert!(got.text().contains(words), "{fields:?}: {}", got.text());
    }
}

/// A call of the assistant's protocol.
fn rpc(b: &Bench, method: &str, params: &Value) -> Value {
    let body = json!({"jsonrpc": "2.0", "id": 1, "method": method, "params": params});
    let (status, said) = b.post("/mcp", &body);
    assert_eq!(status, 200, "{method}: {said}");
    assert_eq!(
        (&said["jsonrpc"], &said["id"]),
        (&json!("2.0"), &json!(1)),
        "{said}"
    );
    said
}

/// What a tool answered.
fn tool(b: &Bench, name: &str, args: &Value) -> Value {
    let said = rpc(b, "tools/call", &json!({"name": name, "arguments": args}));
    let result = &said["result"];
    assert_ne!(result["isError"], true, "{name} {args}: {said}");
    // The text says the same.
    let text = result["content"][0]["text"].as_str().unwrap();
    assert_eq!(json(text), result["structuredContent"], "{said}");
    result["structuredContent"].clone()
}

/// Why a tool didn't answer, as the assistant reads it.
fn trouble(b: &Bench, name: &str, args: &Value) -> String {
    let said = rpc(b, "tools/call", &json!({"name": name, "arguments": args}));
    let result = &said["result"];
    assert_eq!(result["isError"], true, "{name} {args}: {said}");
    assert_eq!(result["content"].as_array().unwrap().len(), 1, "{said}");
    result["content"][0]["text"].as_str().unwrap().to_owned()
}

/// Rows with the label Go's model gives each, as a dataset of the team.
fn tickets(b: &Bench, t: &Taught) -> (tables::Dataset, Vec<(Value, String)>) {
    let names: Vec<&str> = t
        .row
        .columns
        .as_array()
        .unwrap()
        .iter()
        .map(|c| c["name"].as_str().unwrap())
        .collect();
    let mut csv = format!("{},team\n", names.join(","));
    let mut rows = Vec::new();
    for asked in &t.asked {
        let best = asked
            .output
            .iter()
            .enumerate()
            .max_by(|a, b| a.1.total_cmp(b.1));
        let label = t.row.labels[best.unwrap().0].clone();
        for name in &names {
            csv += asked.fields[*name].as_str().unwrap_or("");
            csv.push(',');
        }
        csv += &label;
        csv.push('\n');
        rows.push((asked.fields.clone(), label));
    }
    let mut d = dataset(&b.team.id, "Tickets", 1, "2026-02-01T00:00:00Z");
    d.features = names.iter().map(|n| (*n).to_owned()).collect();
    d.columns = t.row.columns.clone();
    d.labels = t.row.labels.clone();
    d.target = "team".into();
    d.rows = i64::try_from(rows.len()).unwrap();
    d.insert(&b.db).unwrap();
    let dir = test_data().join("datasets");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join(format!("{}.csv", d.id)), csv).unwrap();
    (d, rows)
}

#[test]
fn an_ai_assistant_uses_the_tools() {
    let Some(mut b) = bench() else { return };
    let t = taught::taught(&b.db, &b.team.id, "table-boost").unwrap();
    let mut row = t.row.clone();
    row.name = "Which team".into();
    row.update(&b.db).unwrap();
    let hidden = b.put("Digits", "mnist-mlp", b"none");
    let (_, rows) = tickets(&b, &t);
    b.allow(&[&row]);

    let hello = |v: &str| {
        json!({"protocolVersion": v, "capabilities": {},
        "clientInfo": {"name": "test", "version": "1"}})
    };
    for (asked, given) in [("2025-03-26", "2025-03-26"), ("1999-01-01", "2025-06-18")] {
        let said = rpc(&b, "initialize", &hello(asked));
        assert_eq!(said["result"]["protocolVersion"], given, "{said}");
        assert!(said["result"]["instructions"].is_string(), "{said}");
    }
    let note = json!({"jsonrpc": "2.0", "method": "notifications/initialized"});
    assert_eq!(b.send(Post, "/mcp", &note.to_string()).status, 202);
    let said = rpc(&b, "tools/list", &json!({}));
    let tools = said["result"]["tools"].as_array().unwrap();
    assert_eq!(tools.len(), 6, "{said}");
    assert!(
        tools.iter().all(|t| t["inputSchema"]["type"] == "object"),
        "{said}"
    );

    // Only what the key reaches is listed: a viewer's sees no datasets.
    let list = tool(&b, "list_models", &json!({}));
    let text = list.to_string();
    assert!(text.contains(r#""name":"words_in_message""#), "{list}");
    assert!(
        !text.contains(&hidden.id) && !text.contains("Tickets"),
        "{list}"
    );

    let (fields, label) = &rows[0];
    for name in [row.id.as_str(), "which-team"] {
        let said = tool(&b, "predict", &json!({"model": name, "fields": fields}));
        assert_eq!(said["label"], label.as_str(), "{said}");
        assert!(
            !said["prediction_id"].as_str().unwrap().is_empty(),
            "{said}"
        );
    }
    let table = json!([fields, {"words_in_message": "lots"}, rows[1].0]);
    let said = tool(
        &b,
        "score_table",
        &json!({"model": "Which team", "rows": table}),
    );
    assert_eq!(said["failed"], 1, "{said}");
    let answers = said["rows"].as_array().unwrap();
    assert_eq!(answers.len(), 3, "{said}");
    assert_eq!(answers[1]["row"], 2);
    assert!(!answers[1]["error"].as_str().unwrap().is_empty(), "{said}");
    assert_eq!(answers[2]["label"], rows[1].1.as_str(), "{said}");

    // Mistakes are answers the assistant reads, but for a tool there
    // isn't.
    let which = json!("Which team");
    for (name, args, says) in [
        (
            "predict",
            json!({"model": hidden.id, "fields": {}}),
            "No model",
        ),
        (
            "predict",
            json!({"model": "Digits", "fields": {}}),
            "no model called",
        ),
        (
            "predict",
            json!({"model": which, "fields": {}, "colour": "red"}),
            "unknown field",
        ),
        (
            "score_table",
            json!({"model": which, "rows": []}),
            "at least one row",
        ),
        (
            "search_documents",
            json!({"collection": "nope", "query": "x"}),
            "no collection",
        ),
        (
            "ask_documents",
            json!({"collection": "Shop help", "question": " "}),
            "question",
        ),
        // A viewer may not read a dataset.
        (
            "score_dataset",
            json!({"model": which, "dataset": "Tickets"}),
            "",
        ),
    ] {
        let why = trouble(&b, name, &args);
        assert!(
            !why.is_empty() && why.contains(says),
            "{name} {args}: {why}"
        );
    }
    for (method, params, code) in [
        (
            "tools/call",
            json!({"name": "delete_everything", "arguments": {}}),
            -32602,
        ),
        ("resources/list", json!({}), -32601),
    ] {
        let said = rpc(&b, method, &params);
        assert_eq!(said["error"]["code"], code, "{said}");
    }

    let ping = json!({"jsonrpc": "2.0", "id": 1, "method": "ping"}).to_string();
    let batch = format!("[{ping},{note},{}]", ping.replace(":1", ":2"));
    let got = b.send(Post, "/mcp", &batch);
    assert_eq!(got.status, 200, "{}", got.text());
    assert_eq!(
        json(got.text()).as_array().unwrap().len(),
        2,
        "{}",
        got.text()
    );
    // A batch is of at most 100 messages, whatever they are.
    let many = |n: usize| format!("[{}]", vec![ping.as_str(); n].join(","));
    let got = b.send(Post, "/mcp", &many(100));
    assert_eq!(json(got.text()).as_array().unwrap().len(), 100);
    let got = b.send(Post, "/mcp", &many(101));
    assert_eq!(got.status, 400, "{}", got.text());
    assert!(
        got.text().contains("at most 100 messages"),
        "{}",
        got.text()
    );
    assert_eq!(b.send(Post, "/mcp", &format!("[{note}]")).status, 202);
    assert_eq!(b.send(Post, "/mcp", r#"{"jsonrpc":"#).status, 400);
    assert_eq!(b.send(Get, "/mcp", "").status, 405);
    for auth in [None, Some("Bearer mimir_nope")] {
        let headers: Vec<(&str, &str)> = auth.iter().map(|a| ("authorization", *a)).collect();
        let got = http(b.s.addr, Post, "/mcp", ping.as_bytes(), &headers);
        assert_eq!(got.status, 401, "{}", got.text());
        assert!(got.header("www-authenticate").starts_with("Bearer"));
    }
}

/// Apps and assistants call a model by its name. That is looked for among the
/// names of the team's models: the values that the columns of the others may
/// have can take a hundred kilobytes each.
#[test]
fn a_model_is_called_by_name_without_reading_the_others() {
    let Some((mut b, writer)) = a_tiny_chat() else {
        return;
    };
    let t = taught::taught(&b.db, &b.team.id, "table-boost").unwrap();
    let mut row = t.row.clone();
    row.name = "Which team".into();
    row.update(&b.db).unwrap();
    let (_, rows) = tickets(&b, &t);
    b.allow(&[&writer, &row]);
    let mut wide = tables::MlModel {
        columns: unreadable(),
        ..model(&b.team.id, "Wide", "", "")
    };
    wide.insert(&b.db).unwrap();

    let list = b.send(Get, "/v1/models", "");
    let ask = json!({"model": "tiny-llama", "max_tokens": 1, "messages": hello()});
    let wrote = b.post(CHAT, &ask);
    let args = json!({"model": "which-team", "fields": rows[0].0});
    let params = json!({"name": "predict", "arguments": args});
    let use_ = json!({"jsonrpc": "2.0", "id": 1, "method": "tools/call", "params": params});
    let used = b.post("/mcp", &use_);
    // One that can't be read isn't left behind for other tests.
    wide.delete(&b.db).unwrap();

    assert_eq!(list.status, 200, "{}", list.text());
    let list = json(list.text());
    let ids: Vec<&Value> = list["data"]
        .as_array()
        .unwrap()
        .iter()
        .map(|m| &m["id"])
        .collect();
    assert_eq!(ids, ["tiny-llama"], "{list}");
    assert_eq!(wrote.0, 200, "{}", wrote.1);
    assert_eq!(wrote.1["usage"]["completion_tokens"], 1, "{}", wrote.1);
    let label = &used.1["result"]["structuredContent"]["label"];
    assert_eq!(*label, rows[0].1.as_str(), "{}", used.1);
}

#[test]
fn an_editors_assistant_asks_about_the_rows_of_a_dataset() {
    let Some(mut b) = bench() else { return };
    let t = taught::taught(&b.db, &b.team.id, "table-boost").unwrap();
    let (d, rows) = tickets(&b, &t);
    b.allow_as("ROLE_EDITOR", &[&t.row]);
    let list = tool(&b, "list_models", &json!({}));
    assert_eq!(list["datasets"][0]["name"], "Tickets", "{list}");
    let columns = list["datasets"][0]["columns"].as_array().unwrap();
    assert_eq!(columns.last(), Some(&json!("team")), "{list}");

    let of = |label: &str| rows.iter().filter(|r| r.1 == label).count();
    let label = rows[0].1.as_str();
    let ask = json!({"model": t.row.id, "dataset": "tickets", "where": {"team": label},
        "answer": label, "limit": 3});
    let said = tool(&b, "score_dataset", &ask);
    let n = of(label);
    for part in ["matched", "asked", "kept"] {
        assert_eq!(said[part], n, "{part}: {said}");
    }
    let found = said["rows"].as_array().unwrap();
    assert_eq!(found.len(), n.min(3), "{said}");
    let mut last = 1.0;
    for r in found {
        assert_eq!(
            (&r["label"], &r["values"]["team"]),
            (&json!(label), &json!(label))
        );
        let chance = r["chance"].as_f64().unwrap();
        assert!(chance <= last, "{said}");
        last = chance;
    }
    let ask = json!({"model": t.row.id, "dataset": d.id, "where": {"colour": "red"}});
    let why = trouble(&b, "score_dataset", &ask);
    assert!(why.contains("channel, product"), "{why}");
}

#[test]
fn people_ask_about_their_data_in_plain_words() {
    let Some((b, m)) = a_tiny_chat() else { return };
    let t = taught::taught(&b.db, &b.team.id, "table-boost").unwrap();
    tickets(&b, &t);
    let ask = |who: Option<&str>, body: &Value| {
        let mut headers = vec![("content-type", "application/json"), ("user-agent", CHROME)];
        headers.extend(who.map(|w| ("cookie", w)));
        let body = body.to_string();
        http(b.s.addr, Post, "/api/ask-data", body.as_bytes(), &headers)
    };
    let who = Some(b.who.as_str());
    let got = ask(
        who,
        &json!({"model": m.id, "question": "Which tickets are about billing?"}),
    );
    assert_eq!(got.status, 200, "{}", got.text());
    assert_eq!(got.header("content-type"), "application/x-ndjson");
    // Steps, the first a look at what there is, then an answer or a
    // reason, whatever the tiny model writes.
    let mut events: Vec<Value> = got.text().lines().map(json).collect();
    let last = events.pop().unwrap();
    assert_eq!(last["done"], true, "{last}");
    assert!(
        last["answer"].is_string() || last["error"].is_string(),
        "{last}"
    );
    assert_eq!(events[0]["step"]["tool"], "list_models", "{}", events[0]);
    let first = events[0]["step"]["result"].as_str().unwrap();
    assert!(first.contains("Tickets"), "{first}");
    assert!(events
        .iter()
        .all(|e| e["step"].is_object() && e["done"].is_null()));

    let question = |q: &str| json!({"model": m.id, "question": q});
    assert_eq!(ask(None, &question("Hi")).status, 401);
    assert_eq!(ask(who, &question("  ")).status, 400);
}
