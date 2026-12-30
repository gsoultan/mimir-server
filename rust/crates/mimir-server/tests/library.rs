// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! Documents added, read, searched, asked and deleted, against a real
//! database, with the tiny models of the Go converter's tests. Needs
//! MIMIR_TEST_DATABASE_URL; without it each test passes untried.
//!
//! What version 0.7, the last one written in Go, said to the same calls is
//! kept in testdata/documents/go.json.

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
#[cfg(target_os = "linux")]
use kinetio::future::{select, Either};
use mimir_runtime::convert;
use mimir_server::background::start::{Loops, FINISH};
#[cfg(target_os = "linux")]
use mimir_server::background::Stop;
use mimir_server::documents::reader;
use serde_json::{json, Map, Value};
use taught::{put, signed, sum};

const SERVICE: &str = "DocumentService";

/// Longer than the server keeps the row of a model it answers with.
const ROWS_KEPT: Duration = Duration::from_millis(2500);

/// The reader of added documents, as a server on its own starts it.
struct Reader(Option<Loops>);

impl Reader {
    fn start(url: &str) -> Reader {
        let mut loops = Loops::default();
        let shared = shared(url.to_owned());
        loops.own("documents", &shared, reader::serve).unwrap();
        Reader(Some(loops))
    }
}

impl Drop for Reader {
    fn drop(&mut self) {
        if let Some(loops) = self.0.take() {
            loops.finish(FINISH);
        }
    }
}

struct Bench {
    db: PgDb,
    url: String,
    addr: SocketAddr,
    team: tables::Team,
    /// Someone who may do everything, signed in.
    who: String,
    _server: Running,
}

/// Someone new on a server.
fn bench() -> Option<Bench> {
    let url = url_of_test();
    if url.is_empty() {
        return None;
    }
    let db = PgDb::connect(&url).unwrap();
    let team = team(&db, "Readers");
    let mut u = user(&db, &team.id, &format!("read-{}@example.com", id()), 3, "");
    u.name = "Reader".into();
    u.update(&db).unwrap();
    let (_, who) = session(&db, &u);
    let running = server(url.clone());
    Some(Bench {
        addr: running.addr,
        _server: running,
        db,
        url,
        team,
        who,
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

/// The tiny language model, made to read `context` tokens rather than 64,
/// so a question fits with its sources.
fn llama(context: u32) -> Vec<u8> {
    let mut b = test_file("tiny-llama.gguf");
    let key = b"llama.context_length";
    let at = b.windows(key.len()).position(|w| w == key).unwrap() + key.len();
    assert_eq!(b[at..at + 4], 4_u32.to_le_bytes(), "not a uint32");
    b[at + 4..at + 8].copy_from_slice(&context.to_le_bytes());
    converted(b)
}

/// A photo of one color, as a PNG.
fn photo(rgb: [u8; 3], width: u32, height: u32) -> Vec<u8> {
    let mut out = std::io::Cursor::new(Vec::new());
    image::RgbImage::from_pixel(width, height, image::Rgb(rgb))
        .write_to(&mut out, image::ImageFormat::Png)
        .unwrap();
    out.into_inner()
}

/// A wavering tone as a WAV file.
fn tone(seconds: f64, rate: u32) -> Vec<u8> {
    let n = (seconds * f64::from(rate)) as u32;
    let mut out = Vec::new();
    out.extend(b"RIFF");
    out.extend((36 + n * 2).to_le_bytes());
    out.extend(b"WAVEfmt ");
    out.extend(16_u32.to_le_bytes());
    out.extend(1_u16.to_le_bytes());
    out.extend(1_u16.to_le_bytes());
    out.extend(rate.to_le_bytes());
    out.extend((rate * 2).to_le_bytes());
    out.extend(2_u16.to_le_bytes());
    out.extend(16_u16.to_le_bytes());
    out.extend(b"data");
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
    fn model(&self, name: &str, kind: &str, weights: &[u8]) -> tables::MlModel {
        let mut m = tables::MlModel {
            architecture: kind.into(),
            size_bytes: i64::try_from(weights.len()).unwrap(),
            sha256: sum(weights),
            input_shape: Vec::new(),
            labels: Vec::new(),
            features: Vec::new(),
            columns: json!([]),
            ..model(&self.team.id, name, "", "")
        };
        put(&m.id, weights);
        m.insert(&self.db).unwrap();
        m
    }

    fn call(&self, method: &str, body: &Value) -> (u16, Value) {
        self.call_as(&self.who, method, body)
    }

    /// A call by whoever's cookie it is.
    fn call_as(&self, who: &str, method: &str, body: &Value) -> (u16, Value) {
        let method = format!("{SERVICE}/{method}");
        let who = signed(who);
        let (status, said) = call(self.addr, &method, &body.to_string(), &who);
        let said = serde_json::from_str(&said).unwrap_or(Value::String(said));
        (status.as_u16(), said)
    }

    fn told(&self, method: &str, body: Value) -> Value {
        let (status, said) = self.call(method, &body);
        assert_eq!(status, 200, "{method} {body}: {said}");
        said
    }

    fn refused(&self, method: &str, body: Value) -> String {
        let (status, said) = self.call(method, &body);
        assert_ne!(status, 200, "{method} {body}: {said}");
        said["message"].as_str().unwrap().to_owned()
    }

    fn collection(&self, body: Value) -> String {
        let made = self.told("CreateCollection", body);
        made["collection"]["id"].as_str().unwrap().to_owned()
    }

    /// A collection of one model.
    #[cfg(target_os = "linux")]
    fn shop(&self) -> String {
        let m = self.model("Tiny Llama", "language-model", &llama(4096));
        self.collection(json!({"name": "Shop", "embeddingModelId": m.id}))
    }

    fn add(&self, collection: &str, name: &str, data: &[u8]) -> String {
        let data = BASE64_STANDARD.encode(data);
        let body = json!({"collectionId": collection, "name": name, "data": data});
        let added = self.told("AddDocument", body);
        added["document"]["id"].as_str().unwrap().to_owned()
    }

    /// The document with its passages, once it is read or couldn't be.
    fn read(&self, id: &str) -> Value {
        let began = std::time::Instant::now();
        loop {
            let got = self.told("GetDocument", json!({"id": id, "passages": true}));
            let status = got["document"]["status"].as_str().unwrap();
            if ["JOB_STATUS_SUCCEEDED", "JOB_STATUS_FAILED"].contains(&status) {
                return got;
            }
            assert!(began.elapsed() < Duration::from_secs(60), "still {status}");
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    /// The embeddings kept of a collection's passages, by document and
    /// number: for each its scale, then its small numbers.
    fn vectors(&self, collection: &str) -> Vec<(f32, Vec<i8>)> {
        let mut found = tables::Passage::query()
            .filter(tables::Passage::COLLECTION_ID.eq(collection.to_owned()))
            .all(&self.db)
            .unwrap();
        found.sort_by(|a, b| (&a.document_id, a.number).cmp(&(&b.document_id, b.number)));
        let read = |p: tables::Passage| {
            let bytes = p.vector.unwrap();
            let (scale, small) = bytes.split_first_chunk::<4>().unwrap();
            let small = small.iter().map(|b| b.cast_signed()).collect();
            (f32::from_le_bytes(*scale), small)
        };
        found.into_iter().map(read).collect()
    }

    fn ask(&self, body: &Value) -> Vec<Value> {
        self.stream(&format!("{SERVICE}/Ask"), body)
    }

    /// The messages of a stream, or its error.
    fn stream(&self, method: &str, body: &Value) -> Vec<Value> {
        let sent = body.to_string();
        let mut framed = vec![0];
        framed.extend(u32::try_from(sent.len()).unwrap().to_be_bytes());
        framed.extend(sent.as_bytes());
        let mut headers = signed(&self.who).to_vec();
        headers.push(("content-type", "application/connect+json"));
        let path = format!("/mimir.v1.{method}");
        let post = kinetio_http::Method::Post;
        let got = http(self.addr, post, &path, &framed, &headers);
        assert_eq!(got.status, 200, "{}", String::from_utf8_lossy(&got.body));
        let mut all = Vec::new();
        let mut rest = &got.body[..];
        while let Some((head, more)) = rest.split_at_checked(5) {
            let size = u32::from_be_bytes([head[1], head[2], head[3], head[4]]) as usize;
            let v: Value = serde_json::from_slice(&more[..size]).unwrap();
            rest = &more[size..];
            if head[0] & 2 == 0 {
                all.push(v);
            } else if !v["error"].is_null() {
                all.push(v["error"].clone());
            }
        }
        all
    }

    /// What an `Ask` came to: its sources and its last message, which counts
    /// the tokens it read and wrote. Its text is left out: the tiny model
    /// was never taught, and its likeliest tokens are so close that the
    /// last digits of a sum choose between them.
    fn answer(&self, body: &Value) -> Value {
        let all = self.ask(body);
        let sources = all.iter().map(|m| &m["sources"]).find(|s| !s.is_null());
        assert!(all.iter().skip(1).all(|m| m["sources"].is_null()));
        let wrote = all.iter().any(|m| m["text"].is_string());
        json!({"sources": sources, "wrote": wrote, "last": all.last()})
    }
}

const GUIDE: &str = "# Shipping

Parcels leave the warehouse every weekday before noon. Orders made on a weekend leave on Monday.

Express parcels arrive the next day in most cities.

# Pets

Our shop mascot is a zebra called Stripes, who greets visitors at the door every morning.

# Returns

Items can be returned within thirty days with the receipt. Damaged items are refunded in full.
";

const HOURS: &str = "<html><body><h1>Opening hours</h1><p>The shop opens at nine and closes at six.</p><script>var x</script></body></html>";

/// A long text: a paragraph about each of many things, no two alike.
fn handbook() -> String {
    let things = [
        "lamps",
        "kettles",
        "carpets",
        "bicycles",
        "radios",
        "mirrors",
        "candles",
        "ladders",
        "clocks",
        "umbrellas",
        "blankets",
        "garden chairs",
    ];
    let ways = [
        "are checked by hand before they are packed, and a note says who did it",
        "may be exchanged once; the second time we ask for the reason in writing",
        "come with a warranty of two years, or three for members of the club",
        "are repaired in our workshop on Tuesdays, while you wait if it is quiet",
        "cost less in January, when we make room for what the spring brings",
    ];
    let mut out = String::from("The shop's handbook\n\n");
    for (i, thing) in things.iter().enumerate() {
        for (j, way) in ways.iter().enumerate() {
            out += &format!(
                "Rule {}. {thing} {way}. Shelf {} holds them. ",
                i * 5 + j + 1,
                (i * 7 + j * 3) % 40
            );
        }
        out += "\n\n";
    }
    out
}

/// Questions that match by meaning, by words, by stems, by neither and in
/// the ways a search can be written.
const QUESTIONS: [&str; 16] = [
    "Who is the zebra?",
    "returning damaged things",
    "When does the shop open?",
    "opening hours",
    "warranty for bicycles",
    "How much do lamps cost in January?",
    "\"thirty days\" receipt",
    "parcels -express",
    "kettles or carpets",
    "repaired in the workshop on Tuesdays",
    "xylophone",
    "the and of",
    "RULE 27",
    "Café au lait, s'il vous plaît?",
    "????",
    "shop's visitors; doors, mornings & mascots!",
];

fn chat(texts: &[&str]) -> Value {
    let says = |i: usize| {
        if i.is_multiple_of(2) {
            "user"
        } else {
            "assistant"
        }
    };
    let one = |(i, text): (usize, &&str)| json!({"role": says(i), "content": text});
    texts.iter().enumerate().map(one).collect()
}

/// The calls whose answers are compared, by name.
fn answers(b: &Bench) -> Map<String, Value> {
    let mut out = Map::new();
    let embed = b.model("Embedder", "text-embedding", &test_file("tiny-embed.mim"));
    let rank = b.model("Ranker", "reranker", &test_file("tiny-rerank.mim"));
    let lm = b.model("Tiny Llama", "language-model", &llama(4096));
    let short = b.model("Short Llama", "language-model", &llama(1100));
    let whisper = converted(test_file("tiny-whisper.zip"));
    let speech = b.model("Whisper", "speech-to-text", &whisper);
    let clip = converted(test_file("tiny-clip.zip"));
    let clip = b.model("Clip", "photo-search", &clip);

    let made = [
        json!({"name": "Shop help", "embeddingModelId": embed.id, "languageModelId": lm.id,
            "instructions": "Answer shoppers kindly."}),
        json!({"name": "Ranked", "embeddingModelId": embed.id, "languageModelId": lm.id,
            "rerankModelId": rank.id}),
        json!({"name": "One model", "embeddingModelId": lm.id}),
        json!({"name": "Short", "embeddingModelId": embed.id, "languageModelId": short.id}),
    ];
    let shops: Vec<String> = made.into_iter().map(|c| b.collection(c)).collect();
    let handbook = handbook();
    let long = format!("{} of a very long name.txt", "x".repeat(120));
    let files: [(&str, &[u8]); 7] = [
        ("guide.md", GUIDE.as_bytes()),
        ("C:\\web\\hours.html", HOURS.as_bytes()),
        ("handbook.txt", handbook.as_bytes()),
        ("scan.pdf", b"%PDF-1.4 not really"),
        ("letter.docx", b"PK not really"),
        ("blank.txt", b" \n\n "),
        (&long, b"Nothing much is written here."),
    ];
    let mut read = Vec::new();
    for c in &shops {
        let ids: Vec<String> = files.iter().map(|(n, data)| b.add(c, n, data)).collect();
        read.push(ids.iter().map(|id| b.read(id)).collect::<Value>());
    }
    // The passages are the same in each collection.
    out.insert("read".into(), read[0].clone());

    let stored = [0, 2].map(|c: usize| b.vectors(&shops[c]));
    out.insert("vectors".into(), json!(stored));

    let asked = |c: usize, limit: i32| {
        let search = |q: &&str| {
            let body = json!({"collectionId": shops[c], "query": q, "limit": limit});
            let found = b.told("Search", body)["passages"].take();
            without_text(found, &out["read"])
        };
        let all: Value = QUESTIONS.iter().map(search).collect();
        (format!("search {c} {limit}"), all)
    };
    let limits = [(0, 0), (0, 20), (1, 0), (1, 20), (2, 3), (2, 20)];
    let found = limits.map(|(c, limit)| asked(c, limit));
    out.extend(found);

    let mut answers = Vec::new();
    for (c, sources, texts) in [
        (0, 0, chat(&["When does the shop open?"])),
        (
            0,
            10,
            chat(&["Tell me about lamps", "Lamps?", "and kettles?"]),
        ),
        (
            0,
            2,
            chat(&[
                "Hi",
                "Hello",
                "a",
                "b",
                "c",
                "d",
                "e",
                "f",
                "g",
                "h",
                "Who is the zebra, and what does the zebra do every morning at the door?",
            ]),
        ),
        (
            1,
            3,
            chat(&["What about warranties for clocks and radios, and for how long do they last?"]),
        ),
        (2, 1, chat(&["Can I return a damaged item?"])),
        (3, 0, chat(&["Which things are repaired in the workshop?"])),
        (3, 2, chat(&["Which things are repaired in the workshop?"])),
        (3, 1, chat(&["zebra ".repeat(400).as_str()])),
        (0, 0, json!([{"role": "assistant", "content": "hi"}])),
        (0, 0, json!([])),
        (
            0,
            0,
            json!([{"role": "system", "content": "x"}, {"role": "user", "content": "hi"}]),
        ),
        (
            0,
            0,
            json!([{"role": "tool", "content": "x"}, {"role": "user", "content": "hi"}]),
        ),
        (0, 11, chat(&["Hi"])),
        (0, -1, chat(&["Hi"])),
    ] {
        let body = json!({"collectionId": shops[c], "messages": texts, "sources": sources,
            "temperature": 0, "maxTokens": 12});
        let mut answer = b.answer(&body);
        answer["sources"] = without_text(answer["sources"].take(), &out["read"]);
        answers.push(answer);
    }
    for body in [
        json!({"collectionId": shops[0], "messages": chat(&["Hi"]), "maxTokens": 5000}),
        json!({"collectionId": shops[0], "messages": chat(&["Hi"]), "temperature": 3}),
        json!({"collectionId": id(), "messages": chat(&["Hi"])}),
        json!({"collectionId": "", "messages": chat(&["Hi"])}),
    ] {
        answers.push(b.answer(&body));
    }
    out.insert("ask".into(), answers.into());

    // Recordings, once there is a model that writes them down.
    let call = tone(3.0, 44100);
    let mut spoken = vec![json!(b.refused(
        "AddDocument",
        json!({"collectionId": shops[0], "name": "call.wav", "data": "eA=="})
    ))];
    b.told(
        "UpdateCollection",
        json!({"id": shops[0], "name": "Shop help", "speechModelId": speech.id}),
    );
    let mp3 = concat!(env!("CARGO_MANIFEST_DIR"), "/../../testdata/tone.mp3");
    let mp3 = std::fs::read(mp3).unwrap();
    for (name, data) in [
        ("call.wav", &call[..]),
        ("memo.mp3", &mp3),
        ("broken.wav", b"RIFF"),
    ] {
        spoken.push(b.read(&b.add(&shops[0], name, data)));
    }
    out.insert("spoken".into(), spoken.into());

    out.insert("photos".into(), photos(b, &clip.id));
    let refusals = [
        ("Search", json!({"collectionId": shops[0], "query": " "})),
        (
            "Search",
            json!({"collectionId": shops[0], "query": "x".repeat(70_000)}),
        ),
        (
            "Search",
            json!({"collectionId": shops[0], "query": "x", "limit": 21}),
        ),
        (
            "Search",
            json!({"collectionId": shops[0], "query": "x", "limit": -1}),
        ),
        ("Search", json!({"collectionId": id(), "query": "x"})),
        (
            "SortPhotos",
            json!({"collectionId": shops[0], "labels": ["a", "b"]}),
        ),
        (
            "AddDocument",
            json!({"collectionId": shops[0], "name": "photo.png", "data": "eA=="}),
        ),
        (
            "AddDocument",
            json!({"collectionId": shops[0], "name": "tool.exe", "data": "eA=="}),
        ),
        (
            "AddDocument",
            json!({"collectionId": shops[0], "name": "empty.txt"}),
        ),
        (
            "AddDocument",
            json!({"collectionId": shops[0], "name": " ", "data": "eA=="}),
        ),
        (
            "AddDocument",
            json!({"collectionId": id(), "name": "a.txt", "data": "eA=="}),
        ),
        ("DeleteDocument", json!({"id": id()})),
        ("DeleteCollection", json!({"id": id()})),
    ];
    let refused = refusals.map(|(method, body)| b.call(method, &body));
    out.insert("refused".into(), json!(refused));

    out.insert("others".into(), others(b, &embed.id, &shops[..3], &read[1]));

    // A re-ranker or a language model that is gone.
    rank.delete(&b.db).unwrap();
    lm.delete(&b.db).unwrap();
    std::thread::sleep(ROWS_KEPT);
    let gone = [
        b.call(
            "Search",
            &json!({"collectionId": shops[1], "query": "zebra"}),
        ),
        (
            0,
            b.answer(&json!({"collectionId": shops[1], "messages": chat(&["Hi"])})),
        ),
        b.call(
            "Search",
            &json!({"collectionId": shops[2], "query": "zebra"}),
        ),
    ];
    out.insert("gone".into(), json!(gone));
    // The third went with the model it was made with.
    let delete = |c: &String| b.call("DeleteCollection", &json!({ "id": c }));
    let deleted: Vec<_> = shops.iter().map(delete).collect();
    out.insert("deleted".into(), json!(deleted));
    // Two things written down at once come in any order.
    let mut audits = audits(&b.db, &b.team.id);
    audits.sort();
    out.insert("audits".into(), json!(audits));
    out
}

/// What someone who may use only the embedding model may do with the
/// collections, someone who may use all models but change nothing, and
/// someone of another team.
fn others(b: &Bench, model: &str, shops: &[String], read: &Value) -> Value {
    let new = |team: &str, role: i32| {
        let mut u = user(
            &b.db,
            team,
            &format!("other-{}@example.com", id()),
            role,
            "",
        );
        u.all_models = true;
        u.update(&b.db).unwrap();
        (session(&b.db, &u).1, u)
    };
    let (some, mut u) = new(&b.team.id, 1);
    u.all_models = false;
    u.update(&b.db).unwrap();
    let mut may = tables::UserModel {
        user_id: u.id.clone(),
        model_id: model.into(),
    };
    may.insert(&b.db).unwrap();
    let (viewer, _) = new(&b.team.id, 1);
    let (stranger, _) = new(&team(&b.db, "Strangers").id, 3);
    let document = read[0]["document"]["id"].as_str().unwrap();
    let mut out = Vec::new();
    for who in [&some, &viewer, &stranger] {
        for c in shops {
            for (method, body) in [
                (
                    "Search",
                    json!({"collectionId": c, "query": "zebra", "limit": 1}),
                ),
                (
                    "AddDocument",
                    json!({"collectionId": c, "name": "a.txt", "data": ""}),
                ),
                (
                    "SortPhotos",
                    json!({"collectionId": c, "labels": ["a", "b"]}),
                ),
            ] {
                let (status, mut said) = b.call_as(who, method, &body);
                // Its words are checked with the other searches.
                for p in said["passages"].as_array_mut().into_iter().flatten() {
                    p.as_object_mut().unwrap().remove("text");
                }
                out.push(json!([status, said]));
            }
        }
        out.push(json!(b.call_as(
            who,
            "DeleteDocument",
            &json!({ "id": document })
        )));
    }
    for who in [&some, &stranger] {
        out.push(json!(b.call_as(
            who,
            "DeleteCollection",
            &json!({"id": shops[0]})
        )));
    }
    out.into()
}

/// Passages found, whose texts are those of the documents as they were
/// read, without them.
fn without_text(mut found: Value, read: &Value) -> Value {
    let read = read.as_array().unwrap().iter();
    let read: Vec<&Value> = read
        .filter_map(|d| d["passages"].as_array())
        .flatten()
        .collect();
    for p in found.as_array_mut().into_iter().flatten() {
        let same =
            |r: &&&Value| r["documentName"] == p["documentName"] && r["number"] == p["number"];
        let text = read.iter().find(same).unwrap()["text"].clone();
        assert_eq!(p.as_object_mut().unwrap().remove("text"), Some(text));
    }
    found
}

/// What is said of a photo collection.
fn photos(b: &Bench, model: &str) -> Value {
    let c = b.collection(json!({"name": "Photos", "kind": "photos", "embeddingModelId": model}));
    let search = |q: &str, limit: i32| {
        b.call(
            "Search",
            &json!({"collectionId": c, "query": q, "limit": limit}),
        )
    };
    let sort =
        |labels: &[&str]| b.call("SortPhotos", &json!({"collectionId": c, "labels": labels}));
    let empty = [search("a dress", 5), sort(&["a", "b"])];
    let mut ids = Vec::new();
    for (name, data) in [
        ("red-dress.png", photo([200, 30, 30], 640, 480)),
        ("blue_shirt.png", photo([30, 30, 200], 40, 60)),
        ("Green  Hat.final.PNG", photo([20, 180, 40], 300, 900)),
        ("white.png", photo([255, 255, 255], 224, 224)),
        ("broken.png", b"not a photo".to_vec()),
    ] {
        ids.push(b.add(&c, name, &data));
    }
    let read: Vec<Value> = ids.iter().map(|id| b.read(id)).collect();
    let found = [
        search("a red dress", 60),
        search("hat", 2),
        search(" a green field ", 0),
        search("a", 61),
        search(&"long ".repeat(80), 5),
        sort(&["a dress", " a shirt "]),
        sort(&["a red thing", "a blue thing", "a green thing", "snow"]),
        sort(&["one"]),
        sort(&["a", ""]),
        sort(&["a", &"long ".repeat(80)]),
        sort(&vec!["a"; 65]),
    ];
    let asked = b.answer(&json!({"collectionId": c, "messages": chat(&["red?"])}));
    let text = b.refused(
        "AddDocument",
        json!({"collectionId": c, "name": "notes.txt", "data": "eA=="}),
    );
    json!({"empty": empty, "read": read, "found": found, "asked": asked, "text": text})
}

/// The answers without what differs from one run to the next.
fn steady(v: &mut Value) {
    match v {
        Value::Array(all) => all.iter_mut().for_each(steady),
        Value::Object(o) => {
            for differs in [
                "id",
                "documentId",
                "collectionId",
                "createTime",
                "endTime",
                "createdBy",
                "durationMicros",
                "details",
            ] {
                o.remove(differs);
            }
            o.values_mut().for_each(steady);
        }
        // The id of something that isn't there, in what is said of it.
        Value::String(s) => {
            if let Some((before, rest)) = s.split_once("with id \"") {
                *s = format!("{before}with id {}", rest.split_once('"').unwrap().1);
            }
        }
        _ => {}
    }
}

/// How far apart two numbers from models may be: their sums are made in
/// another order here than in Go.
const NEAR: f64 = 2e-4;

/// How far apart the scores of an answer may be. The places of passages
/// found with the embedding model come out the same to the last digit. The
/// language model's embeddings of the handbook's passages are so alike that
/// two may change places, which moves each by no more than this.
fn near(name: &str) -> f64 {
    match name {
        "search 0 0" | "search 0 20" => 1e-9,
        "search 2 3" | "search 2 20" => 1.0 / 61.0 - 1.0 / 62.0,
        _ => NEAR,
    }
}

fn score(v: &Value) -> f64 {
    v["score"].as_f64().unwrap_or(0.0)
}

/// Checks passages found are those Go found, in its order. Those of one
/// score come in any order, and of the last score any may be left out.
fn same_passages(ours: &[Value], theirs: &[Value], at: &str, apart: f64) {
    assert_eq!(ours.len(), theirs.len(), "{at}: {ours:#?} {theirs:#?}");
    let name = |v: &Value| (v["documentName"].to_string(), v["number"].as_i64());
    let last = theirs.last().map_or(0.0, score);
    for (i, (o, t)) in ours.iter().zip(theirs).enumerate() {
        let close = |a: f64, b: f64| (a - b).abs() <= apart;
        assert!(close(score(o), score(t)), "{at}, {i}: {o} is not {t}");
        let alike = |v: &&Value| close(score(v), score(o));
        let held = theirs.iter().filter(alike).any(|t| name(t) == name(o));
        assert!(
            held || close(score(o), last),
            "{at}, {i}: {o} is not in {theirs:#?}"
        );
    }
}

/// Checks embeddings kept are Go's, but for the last step of a number.
fn same_vectors(ours: &Value, theirs: &Value) {
    let read = |v: &Value| serde_json::from_value::<[Vec<(f64, Vec<i8>)>; 2]>(v.clone()).unwrap();
    for (ours, theirs) in read(ours).iter().zip(&read(theirs)) {
        assert_eq!(ours.len(), theirs.len());
        for (o, t) in ours.iter().zip(theirs) {
            assert!((o.0 / t.0 - 1.0).abs() < 1e-3, "{o:?} is not {t:?}");
            assert_eq!(o.1.len(), t.1.len());
            let close = o.1.iter().zip(&t.1).all(|(o, t)| o.abs_diff(*t) <= 1);
            assert!(close, "{o:?} is not {t:?}");
        }
    }
}

/// Checks our answer is Go's, but for numbers up to `apart` from its.
fn same(ours: &Value, theirs: &Value, at: &str, apart: f64) {
    match (ours, theirs) {
        (Value::Array(o), Value::Array(t)) => {
            let scored = |v: &Vec<Value>| v.first().is_some_and(|p| p["score"].is_number());
            if scored(o) && scored(t) {
                return same_passages(o, t, at, apart);
            }
            assert_eq!(o.len(), t.len(), "{at}: {ours} is not {theirs}");
            for (i, (o, t)) in o.iter().zip(t).enumerate() {
                same(o, t, &format!("{at}, {i}"), apart);
            }
        }
        (Value::Object(o), Value::Object(t)) => {
            let keys = |m: &Map<String, Value>| m.keys().cloned().collect::<Vec<_>>();
            assert_eq!(keys(o), keys(t), "{at}: {ours} is not {theirs}");
            for (k, v) in o {
                same(v, &t[k], &format!("{at}, {k}"), apart);
            }
        }
        (Value::Number(o), Value::Number(t)) => {
            let (o, t) = (o.as_f64().unwrap(), t.as_f64().unwrap());
            assert!((o - t).abs() <= apart, "{at}: {o} is not {t}");
        }
        _ => assert_eq!(ours, theirs, "{at}"),
    }
}

const KEPT: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/testdata/documents/go.json");

#[test]
fn documents_answer_as_version_0_7_did() {
    let Some(b) = bench() else { return };
    let _one = serial();
    let _reader = Reader::start(&b.url);
    let mut ours = Value::Object(answers(&b));
    steady(&mut ours);
    let theirs: Value = serde_json::from_slice(&std::fs::read(KEPT).unwrap()).unwrap();
    for (name, theirs) in theirs.as_object().unwrap() {
        if name == "vectors" {
            same_vectors(&ours[name], theirs);
        } else {
            same(&ours[name], theirs, name, near(name));
        }
    }
}

fn status(b: &Bench, id: &str) -> String {
    let got = b.told("GetDocument", json!({ "id": id }));
    got["document"]["status"].as_str().unwrap().to_owned()
}

#[test]
fn documents_wait_for_a_reader_and_survive_its_stops() {
    let Some(b) = bench() else { return };
    let _one = serial();
    let embed = b.model("Embedder", "text-embedding", &test_file("tiny-embed.mim"));
    let lm = b.model("Tiny Llama", "language-model", &llama(4096));
    let speech = converted(test_file("tiny-whisper.zip"));
    let speech = b.model("Whisper", "speech-to-text", &speech);
    let c = b.collection(json!({"name": "Shop", "embeddingModelId": embed.id,
        "languageModelId": lm.id, "speechModelId": speech.id}));
    let search = |q: &str| {
        let body = json!({"collectionId": c, "query": q, "limit": 20});
        b.told("Search", body)["passages"].clone()
    };
    assert!(search("zebra").is_null());

    // Nobody reads yet. One reads as being read, as a server that was
    // stopped in the middle of it leaves it, with passages of a try whose
    // end couldn't be written down.
    let waits = b.add(&c, "hours.html", HOURS.as_bytes());
    let left = b.add(&c, "guide.md", GUIDE.as_bytes());
    std::thread::sleep(Duration::from_millis(100));
    assert_eq!(status(&b, &waits), "JOB_STATUS_QUEUED");
    let mut row = tables::Document::query()
        .filter(tables::Document::ID.eq(left.clone()))
        .all(&b.db)
        .unwrap()
        .remove(0);
    row.status = 2;
    row.update(&b.db).unwrap();
    let mut half = tables::Passage {
        id: id(),
        create_time: Utc::now(),
        document_id: left.clone(),
        collection_id: c.clone(),
        number: 1,
        text: "half of it".into(),
        vector: None,
        search: Default::default(),
        start_seconds: 0.0,
        end_seconds: 0.0,
    };
    half.insert(&b.db).unwrap();
    let refused = b.refused("DeleteDocument", json!({ "id": left }));
    assert_eq!(
        refused,
        "The document is being read; delete it when that's done."
    );
    let reader = Reader::start(&b.url);
    for id in [&waits, &left] {
        assert_eq!(b.read(id)["document"]["status"], "JOB_STATUS_SUCCEEDED");
    }
    let whole = b.read(&left);
    assert_eq!(whole["document"]["passages"], "3");
    assert_eq!(whole["passages"].as_array().unwrap().len(), 3);
    // What was read is found though the collection was searched before.
    assert_eq!(search("zebra")[0]["documentName"], "guide.md");

    // One cut short is read by the next reader.
    let long = b.add(&c, "call.wav", &tone(25.0, 16000));
    let began = std::time::Instant::now();
    while status(&b, &long) == "JOB_STATUS_QUEUED" {
        assert!(began.elapsed() < Duration::from_secs(10));
    }
    drop(reader);
    assert!(began.elapsed() < Duration::from_secs(10), "slow to stop");
    if status(&b, &long) == "JOB_STATUS_RUNNING" {
        std::thread::sleep(Duration::from_millis(200));
        assert_eq!(status(&b, &long), "JOB_STATUS_RUNNING");
    }
    let _reader = Reader::start(&b.url);
    let heard = b.read(&long);
    assert_eq!(heard["document"]["status"], "JOB_STATUS_SUCCEEDED");
    assert!(heard["passages"][0]["endSeconds"].as_f64().unwrap() > 0.0);
}

/// A pipe in place of a document's file: whoever reads it waits for the
/// other end, as long as a test wants.
#[cfg(target_os = "linux")]
struct Pipe(std::path::PathBuf);

#[cfg(target_os = "linux")]
impl Pipe {
    fn instead_of(collection: &str, document: &str) -> Pipe {
        let folder = test_data().join("documents").join(collection);
        let file = folder.join(document);
        std::fs::remove_file(&file).unwrap();
        let made = std::process::Command::new("mkfifo").arg(&file).status();
        assert!(made.unwrap().success());
        Pipe(file)
    }

    /// The other end, once someone reads. They wait until it is dropped.
    async fn other_end(&self) -> std::fs::File {
        use std::os::unix::fs::OpenOptionsExt;
        let mut open = std::fs::OpenOptions::new();
        // O_NONBLOCK: an error rather than a wait while nobody reads.
        open.write(true).custom_flags(0o4000);
        for _ in 0..12_000 {
            if let Ok(end) = open.open(&self.0) {
                return end;
            }
            kinetio::time::sleep(Duration::from_millis(5)).await;
        }
        panic!("nobody reads it");
    }

    /// Reads documents until this one is being read, and is gone then, as a
    /// server is that is killed.
    fn read_by_a_server_that_goes_down(&self, url: &str) {
        let shared = shared(url.to_owned());
        kinetio::Runtime::new().unwrap().block_on(async {
            let reading = reader::Reading::new(&Core::new(&shared));
            let reading = std::pin::pin!(reader::run(reading, Stop::new(), FINISH));
            let read = std::pin::pin!(self.other_end());
            assert!(matches!(select(read, reading).await, Either::Left(_)));
        });
    }

    /// What is noted of the tries to read it.
    fn tries(&self) -> Option<String> {
        std::fs::read_to_string(self.0.with_extension("tries")).ok()
    }
}

#[cfg(target_os = "linux")]
impl Drop for Pipe {
    /// Should a test fail, the readers of the next ones don't wait here.
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

#[cfg(target_os = "linux")]
#[test]
fn a_document_that_servers_go_down_with_is_left_out() {
    let Some(b) = bench() else { return };
    let _one = serial();
    let c = b.shop();
    let heavy = b.add(&c, "heavy.txt", b"Too much for this server.");
    // Times are kept to the millisecond; this one is to come second.
    std::thread::sleep(Duration::from_millis(2));
    let guide = b.add(&c, "guide.md", GUIDE.as_bytes());
    let pipe = Pipe::instead_of(&c, &heavy);
    for tries in ["1", "2"] {
        pipe.read_by_a_server_that_goes_down(&b.url);
        assert_eq!(status(&b, &heavy), "JOB_STATUS_RUNNING");
        assert_eq!(pipe.tries().as_deref(), Some(tries));
        assert_eq!(status(&b, &guide), "JOB_STATUS_QUEUED");
    }

    // The next one gets on with the others.
    let _reader = Reader::start(&b.url);
    assert_eq!(b.read(&guide)["document"]["status"], "JOB_STATUS_SUCCEEDED");
    let left = b.read(&heavy);
    assert_eq!(left["document"]["status"], "JOB_STATUS_FAILED");
    let why = "The server stopped twice while reading it. Make it smaller or save it in another format, then add it again.";
    assert_eq!(left["document"]["error"], why);
    let told = ("document.failed", "heavy.txt", why);
    let told = |a: &(String, String, String)| (&*a.0, &*a.1, &*a.2) == told;
    assert_eq!(
        audits(&b.db, &b.team.id).iter().filter(|a| told(a)).count(),
        1
    );
    assert_eq!(pipe.tries(), None);
    b.told("DeleteDocument", json!({ "id": heavy }));
}

#[cfg(target_os = "linux")]
#[test]
fn stopping_the_server_is_not_held_against_a_document() {
    let Some(b) = bench() else { return };
    let _one = serial();
    let c = b.shop();
    let hours = b.add(&c, "hours.html", HOURS.as_bytes());
    let pipe = Pipe::instead_of(&c, &hours);
    // A server went down with it once, so it is at its last chance.
    pipe.read_by_a_server_that_goes_down(&b.url);
    for tries in ["2", "1", "1"] {
        let reader = Reader::start(&b.url);
        let end = kinetio::block_on(pipe.other_end());
        assert_eq!(pipe.tries().as_deref(), Some(tries));
        let began = std::time::Instant::now();
        drop(reader);
        assert!(began.elapsed() < Duration::from_secs(10), "slow to stop");
        assert_eq!(status(&b, &hours), "JOB_STATUS_RUNNING");
        assert_eq!(pipe.tries(), None);
        drop(end);
    }
    std::fs::remove_file(&pipe.0).unwrap();
    std::fs::write(&pipe.0, HOURS).unwrap();
    let reader = Reader::start(&b.url);
    assert_eq!(b.read(&hours)["document"]["status"], "JOB_STATUS_SUCCEEDED");
    // Its tries are forgotten just after, for certain once the reader ended.
    drop(reader);
    let folder = pipe.0.parent().unwrap();
    assert_eq!(std::fs::read_dir(folder).unwrap().count(), 1);
}

/// What the database couldn't say while a document was read isn't held
/// against the document.
#[cfg(target_os = "linux")]
#[test]
fn a_document_is_read_once_the_database_answers() {
    let Some(b) = bench() else { return };
    let _one = serial();
    let c = b.shop();
    let model = tables::Collection::find(&b.db, c.clone()).unwrap().unwrap();
    let mut model = tables::MlModel::find(&b.db, model.embedding_model_id)
        .unwrap()
        .unwrap();
    let hours = b.add(&c, "hours.html", HOURS.as_bytes());
    let columns = std::mem::replace(&mut model.columns, unreadable());
    model.update(&b.db).unwrap();
    let try_for = |time| {
        let shared = shared(b.url.clone());
        kinetio::Runtime::new().unwrap().block_on(async {
            let reading = reader::Reading::new(&Core::new(&shared));
            let reading = reader::run(reading, Stop::new(), Duration::from_millis(20));
            let _ = kinetio::time::timeout(time, reading).await;
        });
    };
    try_for(Duration::from_millis(500));
    let waits = status(&b, &hours);
    model.columns = columns;
    model.update(&b.db).unwrap();
    assert!(
        ["JOB_STATUS_QUEUED", "JOB_STATUS_RUNNING"].contains(&waits.as_str()),
        "{waits}"
    );
    let _reader = Reader::start(&b.url);
    assert_eq!(b.read(&hours)["document"]["status"], "JOB_STATUS_SUCCEEDED");
}

#[test]
fn what_is_deleted_leaves_nothing_behind() {
    let Some(b) = bench() else { return };
    let _one = serial();
    let reader = Reader::start(&b.url);
    let clip = converted(test_file("tiny-clip.zip"));
    let clip = b.model("Clip", "photo-search", &clip);
    let c = b.collection(json!({"name": "Photos", "kind": "photos", "embeddingModelId": clip.id}));
    let red = b.add(&c, "red.png", &photo([200, 30, 30], 640, 480));
    let blue = b.add(&c, "blue.png", &photo([30, 30, 200], 40, 60));
    for id in [&red, &blue] {
        b.read(id);
    }
    // It keeps a note beside a photo until just after it was read.
    drop(reader);
    let search = || {
        let found = b.told("Search", json!({"collectionId": c, "query": "a dress"}));
        found["passages"].as_array().map_or(0, Vec::len)
    };
    let thumbnails = || {
        let shown = b.told("GetThumbnails", json!({"documentIds": [red, blue]}));
        shown["thumbnails"].as_array().map_or(0, Vec::len)
    };
    let folder = test_data().join("documents").join(&c);
    let files = || std::fs::read_dir(&folder).map_or(0, Iterator::count);
    assert_eq!((search(), thumbnails(), files()), (2, 2, 4));
    // What a server that went down noted of its tries to read it goes too.
    std::fs::write(folder.join(format!("{red}.tries")), "1").unwrap();
    b.told("DeleteDocument", json!({ "id": red }));
    assert_eq!((search(), thumbnails(), files()), (1, 1, 2));
    let rows = || {
        tables::Passage::query()
            .filter(tables::Passage::COLLECTION_ID.eq(c.clone()))
            .all(&b.db)
            .unwrap()
            .len()
    };
    assert_eq!(rows(), 1);
    b.told("DeleteCollection", json!({ "id": c }));
    assert_eq!((rows(), files(), folder.exists()), (0, 0, false));
    b.refused("Search", json!({"collectionId": c, "query": "a dress"}));
}

#[test]
fn an_answer_comes_in_pieces_and_is_what_the_model_says_of_the_sources() {
    let Some(b) = bench() else { return };
    let _one = serial();
    let _reader = Reader::start(&b.url);
    let embed = b.model("Embedder", "text-embedding", &test_file("tiny-embed.mim"));
    let lm = b.model("Tiny Llama", "language-model", &llama(4096));
    let c = b.collection(json!({"name": "Shop", "embeddingModelId": embed.id,
        "languageModelId": lm.id, "instructions": "Be kind."}));
    b.read(&b.add(&c, "guide.md", GUIDE.as_bytes()));
    let question = "Who is the zebra that greets the visitors at the door in the morning?";
    let ask = json!({"collectionId": c, "messages": chat(&[question]), "sources": 2,
        "temperature": 0, "maxTokens": 24});
    let all = b.ask(&ask);
    assert!(all.len() > 3, "{all:?}");
    let sources = all[0]["sources"].as_array().unwrap();
    assert_eq!(sources.len(), 2);

    // The same question to the model itself, told what documents are
    // answered from.
    let mut told = String::from("Be kind.\n\nAnswer the question from the numbered sources below. Cite the sources you use, as [1], [2] and so on, right after what they support. If the sources don't hold the answer, say you couldn't find it in the documents; don't make up an answer.\n\nSources:");
    for (i, p) in sources.iter().enumerate() {
        let text = p["text"].as_str().unwrap();
        told += &format!("\n\n[{}] From guide.md:\n{text}", i + 1);
    }
    let direct = json!({"modelId": lm.id, "messages": chat(&[question]), "instructions": told,
        "temperature": 0, "maxTokens": 24});
    let itself = b.stream("PredictService/Chat", &direct);
    let text =
        |all: &[Value]| -> String { all.iter().filter_map(|m| m["text"].as_str()).collect() };
    assert_eq!(text(&all), text(&itself));
    let (ours, last) = (all.last().unwrap(), itself.last().unwrap());
    assert_eq!(ours["promptTokens"], last["promptTokens"]);
    assert_eq!(ours["generatedTokens"], last["generatedTokens"]);
}

#[test]
fn apps_that_speak_the_openai_api_ask_a_collection_by_its_name() {
    let Some(b) = bench() else { return };
    let _one = serial();
    let _reader = Reader::start(&b.url);
    let m = b.model("Tiny Llama", "language-model", &llama(4096));
    let shop = b.collection(json!({"name": "Shop help", "embeddingModelId": m.id}));
    let guide = b.add(&shop, "guide.txt", handbook().as_bytes());
    b.read(&guide);
    let access = json!({"role": "ROLE_VIEWER", "modelIds": [m.id]});
    let body = json!({"name": "app", "access": access}).to_string();
    let method = "ApiKeyService/CreateApiKey";
    let (status, made) = call(b.addr, method, &body, &signed(&b.who));
    assert_eq!(status.as_u16(), 200, "{made}");
    let auth = format!("Bearer {}", field(&made, "secret"));
    let send = |method, path: &str, body: &str| {
        let headers = [("authorization", auth.as_str())];
        let got = http(b.addr, method, path, body.as_bytes(), &headers);
        assert_eq!(got.status, 200, "{path}: {}", got.text());
        json(got.text())
    };
    let list = send(kinetio_http::Method::Get, "/v1/models", "");
    let ids: Vec<&Value> = list["data"]
        .as_array()
        .unwrap()
        .iter()
        .map(|m| &m["id"])
        .collect();
    assert_eq!(ids, [&json!("tiny-llama"), &json!("shop-help")], "{list}");
    let ask = json!({"model": "shop-help", "max_tokens": 4,
        "messages": [{"role": "user", "content": "Can I return a damaged item?"}]});
    let post = kinetio_http::Method::Post;
    let said = send(post, "/v1/chat/completions", &ask.to_string());
    assert_eq!(said["model"], "shop-help", "{said}");
    assert_eq!(said["choices"].as_array().unwrap().len(), 1, "{said}");

    // An AI assistant finds passages there, and has answers written from
    // them.
    let tool = |name: &str, with: Value| {
        let ask = json!({"jsonrpc": "2.0", "id": 1, "method": "tools/call",
            "params": {"name": name, "arguments": with}});
        let said = send(post, "/mcp", &ask.to_string());
        assert_eq!(said["result"]["isError"], Value::Null, "{said}");
        said["result"]["structuredContent"].clone()
    };
    let list = tool("list_models", json!({}));
    assert!(list.to_string().contains("Shop help"), "{list}");
    let question = "Can I return a damaged item?";
    let found = tool(
        "search_documents",
        json!({"collection": "Shop help", "query": question, "limit": 2}),
    );
    assert!(found.to_string().contains("guide.txt"), "{found}");
    let said = tool(
        "ask_documents",
        json!({"collection": shop, "question": question}),
    );
    assert!(said["answer"].is_string(), "{said}");
    assert!(said.to_string().contains("guide.txt"), "{said}");
}
