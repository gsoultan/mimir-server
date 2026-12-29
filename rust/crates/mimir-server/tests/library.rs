// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! Documents added, read, searched, asked and deleted, against a real
//! database, with the tiny models of the Go converter's tests. Needs
//! MIMIR_TEST_DATABASE_URL; without it each test passes untried.
//!
//! What the Go server says to the same calls is kept in
//! testdata/documents/go.json. To write it anew, start a Go server on the
//! same database and data folder and give its address in MIMIR_GO: the
//! calls are then made to it, and its own reader reads the documents.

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
use mimir_runtime::convert;
use mimir_server::background::Stop;
use mimir_server::documents::reader::{self, Reading};
use serde_json::{json, Map, Value};
use taught::{go, put, signed, sum};

const SERVICE: &str = "DocumentService";

/// The reader of added documents, on a thread of its own as the console
/// has it on one of its cores.
struct Reader {
    stop: mpsc::Sender<()>,
    thread: Option<JoinHandle<()>>,
}

impl Reader {
    fn start(url: &str) -> Reader {
        let (stop, stopped) = mpsc::channel();
        let url = url.to_owned();
        let thread = std::thread::spawn(move || {
            let shared = Shared {
                meter: METER.clone(),
                answers: ANSWERS.clone(),
                uploads: UPLOADS.clone(),
                documents: DOCUMENTS.clone(),
                ..Shared::new(Some(url), &test_data().display().to_string())
            };
            let core = Core::new(&shared);
            kinetio::Runtime::new().unwrap().block_on(async {
                let stop = Stop::new();
                let every = Duration::from_secs(30);
                let reading = kinetio::spawn(reader::run(Reading::new(&core), stop.clone(), every));
                while stopped.try_recv() == Err(mpsc::TryRecvError::Empty) {
                    kinetio::time::sleep(Duration::from_millis(10)).await;
                }
                stop.stop();
                reading.await.unwrap();
            });
        });
        Reader {
            stop,
            thread: Some(thread),
        }
    }
}

impl Drop for Reader {
    fn drop(&mut self) {
        let _ = self.stop.send(());
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

struct Bench {
    db: PgDb,
    url: String,
    /// The server asked: ours, or the Go server whose answers are kept.
    addr: SocketAddr,
    team: tables::Team,
    /// Someone who may do everything, signed in.
    who: String,
    _ours: Option<Running>,
}

/// Someone new on a server: ours, or the Go server at `go`.
fn bench(go: Option<SocketAddr>) -> Option<Bench> {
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
    let ours = go.is_none().then(|| server(url.clone()));
    Some(Bench {
        addr: go.unwrap_or_else(|| ours.as_ref().unwrap().addr),
        _ours: ours,
        db,
        url,
        team,
        who,
    })
}

/// A file of the Go converter's tests.
fn test_file(name: &str) -> Vec<u8> {
    let dir = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../../internal/convert/testdata/"
    );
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
        let method = format!("{SERVICE}/{method}");
        let who = signed(&self.who);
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

    /// The messages of an `Ask`, or its error.
    fn ask(&self, body: &Value) -> Vec<Value> {
        let sent = body.to_string();
        let mut framed = vec![0];
        framed.extend(u32::try_from(sent.len()).unwrap().to_be_bytes());
        framed.extend(sent.as_bytes());
        let mut headers = signed(&self.who).to_vec();
        headers.push(("content-type", "application/connect+json"));
        let path = format!("/mimir.v1.{SERVICE}/Ask");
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
    let says = |i: usize| if i % 2 == 0 { "user" } else { "assistant" };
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
    assert_eq!(read[0].as_array().unwrap().len(), files.len());
    out.insert("read".into(), read.swap_remove(0));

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
    let mp3 = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../../internal/runtime/testdata/tone.mp3"
    );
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

    // A re-ranker or a language model that is gone.
    rank.delete(&b.db).unwrap();
    lm.delete(&b.db).unwrap();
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
fn documents_answer_as_the_go_server_does() {
    let Some(b) = bench(go()) else { return };
    let _one = serial();
    if go().is_some() {
        let mut theirs = Value::Object(answers(&b));
        steady(&mut theirs);
        let lines: Vec<String> = theirs
            .as_object()
            .unwrap()
            .iter()
            .map(|(name, said)| format!("{}: {said}", json!(name)))
            .collect();
        return std::fs::write(KEPT, format!("{{\n{}\n}}\n", lines.join(",\n"))).unwrap();
    }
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
