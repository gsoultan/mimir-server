// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! Models that write, listen and match, through the API and as documents
//! and the OpenAI-style API have them, against a real database. The models
//! are the tiny ones of the Go converter's tests. Needs
//! MIMIR_TEST_DATABASE_URL; without it each test passes untried.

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
use mimir_runtime::{convert, Message, Purpose, ROLE_USER};
use mimir_server::auth::{Access, Principal};
use mimir_server::predict::writing::{Start, Writing};
use mimir_server::predict::{Asker, Asks};
use serde_json::{json, Value};
use taught::{put, say, signed, sum};

struct Bench {
    db: PgDb,
    s: Running,
    team: tables::Team,
    /// Someone who may do everything, signed in.
    who: String,
}

fn bench() -> Option<Bench> {
    let url = url_of_test();
    if url.is_empty() {
        return None;
    }
    let db = PgDb::connect(&url).unwrap();
    let team = team(&db, "Writers");
    let u = user(&db, &team.id, &format!("write-{}@example.com", id()), 3, "");
    let (_, who) = session(&db, &u);
    let s = server(url);
    Some(Bench { db, s, team, who })
}

/// A file of the Go converter's tests.
fn test_file(name: &str) -> Vec<u8> {
    let dir = concat!(env!("CARGO_MANIFEST_DIR"), "/../../testdata/models/");
    std::fs::read(format!("{dir}{name}")).unwrap()
}

/// One of those files as a Mimir Model file.
fn converted(name: &str) -> Vec<u8> {
    let b = test_file(name);
    convert::to_mim(&b).unwrap().0.unwrap_or(b)
}

const LLAMA: &str = "tiny-llama.gguf";

/// An answer without what differs from one to the next.
fn steady(mut v: Value) -> Value {
    if let Some(o) = v.as_object_mut() {
        o.remove("durationMicros");
    }
    v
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

    fn call(&self, method: &str, body: Value) -> (u16, Value) {
        say(self.s.addr, method, &body, &self.who)
    }

    fn told(&self, method: &str, body: Value) -> Value {
        let (status, body) = self.call(method, body);
        assert_eq!(status, 200, "{method}: {body}");
        body
    }

    fn refused(&self, method: &str, body: Value) -> String {
        let (status, body) = self.call(method, body);
        assert_ne!(status, 200, "{body}");
        body["message"].as_str().unwrap().to_owned()
    }

    fn stream(&self, method: &str, body: &Value) -> (String, Value) {
        stream(self.s.addr, method, body, &self.who)
    }
}

/// The text of a stream put together, and its last message or its error.
fn stream(addr: SocketAddr, method: &str, body: &Value, cookie: &str) -> (String, Value) {
    let sent = body.to_string();
    let mut framed = vec![0];
    framed.extend(u32::try_from(sent.len()).unwrap().to_be_bytes());
    framed.extend(sent.as_bytes());
    let mut headers = signed(cookie).to_vec();
    headers.push(("content-type", "application/connect+json"));
    let path = format!("/mimir.v1.{method}");
    let got = http(addr, kinetio_http::Method::Post, &path, &framed, &headers);
    assert_eq!(got.status, 200, "{}", String::from_utf8_lossy(&got.body));
    let (mut text, mut last) = (String::new(), Value::Null);
    let mut rest = &got.body[..];
    while let Some((head, more)) = rest.split_at_checked(5) {
        let size = u32::from_be_bytes([head[1], head[2], head[3], head[4]]) as usize;
        let v: Value = serde_json::from_slice(&more[..size]).unwrap();
        rest = &more[size..];
        if head[0] & 2 != 0 {
            if !v["error"].is_null() {
                last = v["error"].clone();
            }
            break;
        }
        text += v["text"].as_str().unwrap_or("");
        last = steady(v);
    }
    (text, last)
}

/// Runs `work` as another part of the server would, asking models itself.
fn within<T>(work: impl AsyncFnOnce(&Rc<Asks>) -> T) -> T {
    let shared = Shared {
        meter: METER.clone(),
        answers: ANSWERS.clone(),
        uploads: UPLOADS.clone(),
        ..Shared::new(Some(url_of_test()), &test_data().display().to_string())
    };
    let core = Core::new(&shared);
    kinetio::Runtime::new()
        .unwrap()
        .block_on(async { work(&Asks::new(&core)).await })
}

#[test]
fn language_models_write_whole_and_piece_by_piece() {
    let Some(b) = bench() else { return };
    let m = b.put("Tiny Llama", "language-model", &converted(LLAMA));
    let ask = json!({"modelId": m.id, "prompt": "Once upon a time", "maxTokens": 5});
    let whole = b.told("PredictService/Generate", ask.clone());
    let written = whole["text"].as_str().unwrap();
    let count = whole["generatedTokens"].as_i64().unwrap();
    assert!((1..=5).contains(&count), "{whole}");
    let (pieces, last) = b.stream("PredictService/GenerateStream", &ask);
    assert_eq!(pieces, written);
    assert_eq!(last["done"], json!(true), "{last}");
    assert_eq!(last["generatedTokens"], whole["generatedTokens"]);

    // A chat, with the model's instructions or those sent for them.
    let said = |role: &str, text: &str| json!({"role": role, "content": text});
    let mut chat = json!({"modelId": m.id, "maxTokens": 6, "temperature": 0, "messages": [
        said("user", "Hello"), said("assistant", "Hi"), said("user", "Tell me"),
    ]});
    let (_, last) = b.stream("PredictService/Chat", &chat);
    assert_eq!(last["done"], json!(true), "{last}");
    assert!(last["contextTokens"].as_i64().unwrap() > 0, "{last}");
    chat["instructions"] = json!("Be brief.");
    let (_, told) = b.stream("PredictService/Chat", &chat);
    let tokens = |v: &Value| v["promptTokens"].as_i64().unwrap();
    assert!(tokens(&told) > tokens(&last), "{told} {last}");
}

#[test]
fn what_no_model_can_write_is_refused_in_words() {
    let Some(b) = bench() else { return };
    let m = b.put("Tiny Llama", "language-model", &converted(LLAMA));
    let chat = |more: Value| {
        let mut body = json!({"modelId": m.id});
        for (k, v) in more.as_object().unwrap() {
            body[k] = v.clone();
        }
        let (text, last) = b.stream("PredictService/Chat", &body);
        assert_eq!(text, "", "{last}");
        last["message"].as_str().unwrap().to_owned()
    };
    let ask = |role: &str, text: &str| json!([{"role": role, "content": text}]);
    let last = "A chat must end with a message from the user.";
    let nothing = "Write the start of a text for the model to continue.";
    assert_eq!(chat(json!({})), nothing);
    assert_eq!(chat(json!({"instructions": "Be brief."})), last);
    assert_eq!(chat(json!({"messages": ask("assistant", "hi")})), last);
    let both = json!([{"role": "system", "content": "x"}, {"role": "user", "content": "hi"}]);
    assert_eq!(
        chat(json!({ "messages": both })),
        "Send the instructions in instructions, not as a message."
    );
    let tool = json!([{"role": "tool", "content": "x"}, {"role": "user", "content": "hi"}]);
    assert_eq!(
        chat(json!({ "messages": tool })),
        "A message's role is system, user or assistant, not \"tool\"."
    );
    let hi = ask("user", "hi");
    assert_eq!(
        chat(json!({"messages": hi, "instructions": "x".repeat(8001)})),
        "Instructions can be at most 8000 characters."
    );
    assert_eq!(
        chat(json!({"messages": hi, "maxTokens": 1025})),
        "max_tokens must be between 1 and 1024."
    );
    assert_eq!(
        chat(json!({"messages": hi, "temperature": 2.5})),
        "temperature must be between 0 and 2."
    );
    assert_eq!(
        chat(json!({"messages": ask("user", &"x".repeat(70_000))})),
        "The chat can be at most 64 KB; start a new one."
    );
    let long = chat(json!({"messages": ask("user", &"a b c d ".repeat(100))}));
    assert!(
        long.ends_with("Start a new chat, or shorten the instructions."),
        "{long}"
    );
    let many = vec![json!({"role": "user", "content": "x"}); 201];
    assert_eq!(
        chat(json!({ "messages": many })),
        "A chat can have at most 200 messages; start a new one."
    );

    let write = "PredictService/Generate";
    for (prompt, tokens) in [
        (String::new(), 5),
        ("x".repeat(70_000), 5),
        ("a b c d ".repeat(100), 5),
        ("Once".to_owned(), -1),
    ] {
        b.refused(
            write,
            json!({"modelId": m.id, "prompt": prompt, "maxTokens": tokens}),
        );
    }
    let table = b.put("Table", "table-knn", b"weights");
    assert_eq!(
        b.refused(write, json!({"modelId": table.id, "prompt": "x"})),
        "Table isn't a language model: ask it with Predict."
    );
    b.refused(write, json!({"modelId": id(), "prompt": "x"}));
    let broken = b.put("Broken", "language-model", b"weights");
    b.refused(write, json!({"modelId": broken.id, "prompt": "x"}));
    // A stream needs a sign-in as calls do.
    let anyone = stream(
        b.s.addr,
        "PredictService/Chat",
        &json!({"modelId": m.id, "messages": hi}),
        "mimir_session=nobody",
    );
    assert_eq!(anyone.1["code"], json!("unauthenticated"), "{}", anyone.1);
}

/// A chat that takes more memory than there ever is says what to do.
#[test]
fn a_chat_too_large_for_the_server_says_what_to_do() {
    let Some(b) = bench() else { return };
    let small = b.put("Tiny Llama", "language-model", &converted(LLAMA));
    let gguf = test_file(LLAMA);
    let mut source = mim::import::parse_gguf(&gguf).unwrap();
    let long = mim::import::LlamaOptions {
        context: 40_960,
        a8: true,
        f16_cache: true,
        slots: 1,
    };
    mim::import::build_llama(&mut source, &long).unwrap();
    let long = b.put(
        "Long Llama",
        "language-model",
        &source.to_vec(true).unwrap(),
    );
    // It is one for all tests here, and enough for the others.
    mimir_runtime::set_compute_budget(100 << 20);
    let hi = |m: &tables::MlModel| {
        let said = json!([{"role": "user", "content": "hi"}]);
        let ask = json!({"modelId": m.id, "messages": said, "maxTokens": 3});
        b.stream("PredictService/Chat", &ask)
    };
    let (text, last) = hi(&long);
    assert_eq!(text, "");
    assert_eq!(last["code"], json!("resource_exhausted"), "{last}");
    assert_eq!(
        last["message"],
        json!("Long Llama can't answer here: a chat with it takes 121 MB of memory and this server can give it 100 MB. Convert it again with a shorter context (mim-import -graph -ctx 4096), or give the server more memory.")
    );
    assert_eq!(hi(&small).1["done"], json!(true));
}

#[test]
fn a_fine_tune_writes_on_its_base_model() {
    let Some(b) = bench() else { return };
    let base = b.put("Tiny Llama", "language-model", &converted(LLAMA));
    let tuned = include_bytes!("../../mimir-runtime/testdata/tuned.mim");
    let mut m = b.put("Tuned", "language-model", tuned);
    m.base_model_id = base.id.clone();
    m.update(&b.db).unwrap();
    let write = "PredictService/Generate";
    let ask = |id: &str| json!({"modelId": id, "prompt": "The cat", "maxTokens": 4});
    let ours = b.told(write, ask(&m.id));
    let theirs = b.told(write, ask(&base.id));
    assert_ne!(ours["text"], theirs["text"]);
    let mut orphan = b.put("Orphan", "language-model", tuned);
    orphan.base_model_id = id();
    orphan.update(&b.db).unwrap();
    assert_eq!(
        b.refused(write, ask(&orphan.id)),
        "The model Orphan was fine-tuned from is gone."
    );
}

#[test]
fn other_parts_ask_models_by_the_name_apps_send() {
    let Some(b) = bench() else { return };
    let m = b.put("Tiny Llama", "language-model", &converted(LLAMA));
    let embedder = b.put("Embedder", "text-embedding", &test_file("tiny-embed.mim"));
    let ranker = b.put("Ranker", "reranker", &test_file("tiny-rerank.mim"));
    b.put("Twin", "language-model", b"one");
    b.put("twin", "language-model", b"two");
    b.put("Table", "table-knn", b"weights");
    let row = user(
        &b.db,
        &b.team.id,
        &format!("app-{}@example.com", id()),
        3,
        "",
    );
    let access = Access {
        role: row.role,
        all_models: true,
        model_ids: Vec::new(),
    };
    let all = Principal::new(
        mimir_server::auth::User {
            id: row.id,
            team_id: b.team.id.clone(),
            ..mimir_server::auth::User::default()
        },
        None,
        None,
        access,
    );
    within(async |asks| {
        let p = &all;
        let found = asks.language_model(p, "tiny-llama").await.unwrap();
        assert_eq!(found.row.id, m.id);
        let said = |e: kakarot::Error| e.message;
        assert_eq!(
            said(asks.language_model(p, "nope").await.err().unwrap()),
            "There's no language model called nope that this key may use."
        );
        assert_eq!(
            said(asks.language_model(p, "twin").await.err().unwrap()),
            "Several models are called twin; send the model's id instead."
        );
        assert_eq!(
            said(asks.rerank_model(p, &embedder.id).await.err().unwrap()),
            "Embedder isn't a search re-ranker."
        );
        assert_eq!(asks.language_models(p).await.unwrap().len(), 3);
        assert_eq!(asks.search_models(p).await.unwrap().len(), 2);

        // Embeddings, from an embedding model and from a language model.
        let texts = || vec!["Once upon a time".to_owned(), "A dragon".to_owned()];
        for name in ["embedder", "tiny-llama"] {
            let e = asks.embedding_model(p, name).await.unwrap();
            let made = asks.embed(Asker::Server, &e, texts(), Purpose::Query);
            let made = made.await.unwrap();
            assert_eq!(made.vectors.len(), 2, "{name}");
            assert!(made.tokens > 2, "{name}");
            let size: f32 = made.vectors[0].iter().map(|v| v * v).sum();
            assert!((size - 1.0).abs() < 1e-3, "{name}: {size}");
            let none = asks.embed(Asker::Server, &e, vec![" ".into()], Purpose::AsIs);
            assert_eq!(
                said(none.await.unwrap_err()),
                "A text to embed can't be empty."
            );
        }

        let r = asks.rerank_model(p, "ranker").await.unwrap();
        assert_eq!(r.row.id, ranker.id);
        let ranks = asks.rank(Asker::Server, &r, "Who?", texts()).await.unwrap();
        assert!(ranks.len() == 2 && ranks.iter().all(|v| (0.0..=1.0).contains(v)));
        let none = asks.rank(Asker::Server, &r, "Who?", Vec::new()).await;
        assert_eq!(
            said(none.unwrap_err()),
            "Send at least one passage to score."
        );

        // What is written arrives in pieces, and stops when nobody wants
        // more.
        let ask = || Writing {
            start: Start::Chat(vec![Message::new(ROLE_USER, "Hello")]),
            max_tokens: 8,
            temperature: 0.0,
            seed: 0,
            stop: Vec::new(),
            json: None,
        };
        let mut pieces = String::new();
        let told = asks.write_to(Asker::Server, &found, ask(), async |t| {
            pieces += &t;
            Ok(())
        });
        let told = told.await.unwrap();
        assert_eq!(pieces, told.text.text);
        let whole = asks.write(Asker::Server, &found, ask()).await.unwrap();
        assert_eq!(whole.text.text, pieces);
        let stopped = asks.write_to(Asker::Server, &found, ask(), async |_| {
            Err(kakarot::Error::new(kakarot::Code::CANCELED, "enough"))
        });
        assert_eq!(said(stopped.await.unwrap_err()), "enough");
    });
}

/// Two seconds of a tone as a WAV file.
fn recording() -> Vec<u8> {
    let rate = 16_000u32;
    let size = 2 * 2 * rate;
    let mut b = b"RIFF".to_vec();
    b.extend((36 + size).to_le_bytes());
    b.extend(b"WAVEfmt \x10\0\0\0\x01\0\x01\0");
    b.extend(rate.to_le_bytes());
    b.extend((2 * rate).to_le_bytes());
    b.extend(b"\x02\0\x10\0data");
    b.extend(size.to_le_bytes());
    for i in 0..2 * rate {
        let v = (f64::from(i) * 0.1).sin() * 9000.0;
        b.extend((v as i16).to_le_bytes());
    }
    b
}

#[test]
fn recordings_are_written_down() {
    let Some(b) = bench() else { return };
    let m = b.put("Ears", "speech-to-text", &converted("tiny-whisper.zip"));
    let listen = "MediaService/Transcribe";
    let sound = BASE64_STANDARD.encode(recording());
    let ask = |more: Value| {
        let mut body = json!({"modelId": m.id, "recording": sound});
        for (k, v) in more.as_object().unwrap() {
            body[k] = v.clone();
        }
        body
    };
    let heard = b.told(listen, ask(json!({})));
    assert_eq!(heard["seconds"], json!(2), "{heard}");
    b.told(listen, ask(json!({"language": " EN ", "translate": true})));
    b.refused(listen, ask(json!({"language": "xx"})));
    assert_eq!(
        b.refused(listen, ask(json!({"language": "x".repeat(17)}))),
        "A language is a short code such as en or de."
    );
    assert_eq!(
        b.refused(listen, json!({"modelId": m.id})),
        "Send a recording to write down."
    );
    b.refused(listen, ask(json!({"recording": "bm8gc291bmQ="})));
    let chat = b.put("Tiny Llama", "language-model", b"weights");
    assert_eq!(
        b.refused(listen, ask(json!({"modelId": chat.id}))),
        "Tiny Llama isn't a speech to text model."
    );
}

#[test]
fn photos_are_matched_with_words() {
    let Some(b) = bench() else { return };
    let m = b.put("Eyes", "photo-search", &converted("tiny-clip.zip"));
    let look = "MediaService/MatchPhotos";
    let photos: Vec<String> = [(40u32, 30u32), (900, 700)]
        .map(|(w, h)| {
            let mut out = std::io::Cursor::new(Vec::new());
            let paint = |x: u32, y: u32| image::Rgb([(x / 4) as u8, (y / 4) as u8, 90]);
            let img = image::RgbImage::from_fn(w, h, paint);
            img.write_to(&mut out, image::ImageFormat::Png).unwrap();
            BASE64_STANDARD.encode(out.into_inner())
        })
        .to_vec();
    let ask =
        |photos: Value, texts: Value| json!({"modelId": m.id, "photos": photos, "texts": texts});
    let found = b.told(look, ask(json!(photos), json!([" a dog ", "a red car"])));
    let rows = found["photos"].as_array().unwrap();
    assert_eq!(rows.len(), 2, "{found}");
    for r in rows {
        let chance = r["chance"].as_array().unwrap();
        let sum: f64 = chance.iter().map(|v| v.as_f64().unwrap()).sum();
        assert!((sum - 1.0).abs() < 1e-3, "{found}");
    }
    let one = json!([photos[0]]);
    let least = "Send at least one photo and one text.";
    assert_eq!(b.refused(look, ask(json!([]), json!(["a"]))), least);
    assert_eq!(b.refused(look, ask(one.clone(), json!([]))), least);
    assert_eq!(
        b.refused(look, ask(one.clone(), json!([" "]))),
        "A text to match can't be empty."
    );
    b.refused(look, ask(one.clone(), json!(["x".repeat(301)])));
    b.refused(look, ask(one, json!(vec!["x"; 65])));
    b.refused(look, ask(json!(vec!["eA=="; 65]), json!(["x"])));
    let bad = b.refused(look, ask(json!([photos[0], "eA=="]), json!(["x"])));
    assert!(bad.starts_with("Photo 2 can't be read"), "{bad}");
}
