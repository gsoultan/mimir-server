// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! `DocumentService` served here: collections made, listed, viewed and
//! changed, and documents, their passages, files and thumbnails viewed. Needs
//! MIMIR_TEST_DATABASE_URL; without it the test says so and passes.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod common;

use common::line::Line;
use common::*;
use serde_json::{json, Value};

fn model(db: &PgDb, team: &str, name: &str, arch: &str, minutes: i64) -> String {
    let mut m = tables::MlModel {
        piece: 0,
        shown: 0,
        id: id(),
        name: name.into(),
        description: String::new(),
        architecture: arch.into(),
        size_bytes: 10,
        sha256: "0".repeat(64),
        create_time: at("2026-03-02T00:00:00Z") - chrono::Duration::minutes(minutes),
        update_time: at("2026-03-02T00:00:00Z"),
        input_shape: vec![],
        labels: vec![],
        features: vec![],
        job_id: String::new(),
        accuracy: 0.0,
        team_id: Some(team.into()),
        worker_id: String::new(),
        columns: json!([]),
        instructions: String::new(),
        temperature: 0.7,
        max_tokens: 256,
        on_device: false,
        version_id: String::new(),
        base_model_id: String::new(),
        trial_version_id: String::new(),
        trial_share: 0,
        trial_shadow: false,
        trial_start: None,
        new_version_share: 0,
        renew_every_seconds: 0,
        renew_use: 0,
        renew_warned_for: None,
        cutoff_label: String::new(),
        cutoff_percent: 0,
        review_below: 0,
        retrain_on_alert: false,
    };
    m.insert(db).unwrap();
    m.id
}

fn document(db: &PgDb, team: &str, collection: &str, name: &str, kind: &str, at_: &str) -> String {
    let mut d = tables::Document {
        id: id(),
        create_time: at(at_),
        name: name.into(),
        team_id: Some(team.into()),
        collection_id: collection.into(),
        kind: kind.into(),
        bytes: 5,
        status: 3,
        error: String::new(),
        passages: 2,
        created_by: "someone@example.com".into(),
        end_time: Some(at(at_)),
    };
    d.insert(db).unwrap();
    d.id
}

fn post(addr: SocketAddr, method: &str, body: Value, who: &[(&str, &str)]) -> (u16, Value) {
    let (st, b) = call(addr, method, &body.to_string(), who);
    (st.as_u16(), serde_json::from_str(&b).unwrap_or(Value::Null))
}

#[test]
fn collections_and_documents_answer() {
    let Ok(url) = std::env::var("MIMIR_TEST_DATABASE_URL") else {
        eprintln!("MIMIR_TEST_DATABASE_URL is not set; skipping");
        return;
    };
    let _one_at_a_time = serial();
    let db = PgDb::connect(&url).unwrap();
    let suffix = id();
    let mut team = tables::Team {
        id: id(),
        name: format!("Documents {suffix}"),
        create_time: at("2026-01-01T00:00:00Z"),
    };
    team.insert(&db).unwrap();
    let mut other = tables::Team {
        id: id(),
        name: format!("Others {suffix}"),
        create_time: at("2026-01-01T00:00:00Z"),
    };
    other.insert(&db).unwrap();
    let admin = user(&db, &team.id, &format!("admin-{suffix}@example.com"), 3, "");
    let viewer = user(
        &db,
        &team.id,
        &format!("viewer-{suffix}@example.com"),
        1,
        "",
    );
    let (_, cookie) = session(&db, &admin);
    let (_, viewer_cookie) = session(&db, &viewer);
    let a = [("cookie", cookie.as_str()), ("user-agent", CHROME)];
    let v = [("cookie", viewer_cookie.as_str()), ("user-agent", CHROME)];

    let lm = model(&db, &team.id, "Doc LM", "language-model", 0);
    let emb = model(&db, &team.id, "Doc Embed", "text-embedding", 1);
    let speech = model(&db, &team.id, "Doc Speech", "speech-to-text", 2);
    let photo = model(&db, &team.id, "Doc Photo", "photo-search", 3);
    let rerank = model(&db, &team.id, "Doc Rerank", "reranker", 4);
    let table = model(&db, &team.id, "Doc Table", "table-forest", 5);
    model(&db, &team.id, "Twin", "language-model", 6);
    model(&db, &team.id, "Twin", "language-model", 7);
    let theirs = model(&db, &other.id, "Their LM", "language-model", 0);
    // The viewer may use the embedding model and the language model.
    for m in [&emb, &lm] {
        tables::UserModel {
            user_id: viewer.id.clone(),
            model_id: m.clone(),
        }
        .insert(&db)
        .unwrap();
    }
    let srv = server(url.clone());
    let create = |body: Value| post(srv.addr, "DocumentService/CreateCollection", body, &a);

    // Making collections, and each refusal.
    let (st, help) = create(json!({"name": "  Help Desk ", "embeddingModelId": lm}));
    assert_eq!(st, 200, "{help}");
    let help = &help["collection"];
    assert_eq!(help["name"], "Help Desk");
    assert_eq!(help["apiName"], "help-desk");
    assert_eq!(help["languageModelName"], "Doc LM");
    assert_eq!(help["kind"], "documents");
    assert_eq!(help["createdBy"], admin.email.as_str());
    let (st, support) = create(json!({"name": "Support", "embeddingModelId": "doc-embed",
        "languageModelId": "doc-lm", "speechModelId": speech, "rerankModelId": rerank,
        "instructions": "  Be brief. "}));
    assert_eq!(st, 200, "{support}");
    let support = &support["collection"];
    assert_eq!(support["embeddingModelName"], "Doc Embed");
    assert_eq!(support["speechModelName"], "Doc Speech");
    assert_eq!(support["rerankModelName"], "Doc Rerank");
    assert_eq!(support["instructions"], "Be brief.");
    let (st, pics) =
        create(json!({"name": "Pictures", "kind": "photos", "embeddingModelId": photo}));
    assert_eq!(st, 200, "{pics}");
    let pics = &pics["collection"];
    for (body, code, message) in [
        (json!({"name": " ", "embeddingModelId": lm}), 400, "Give the collection a name of up to 100 characters.".to_owned()),
        (json!({"name": "X", "embeddingModelId": emb}), 400, "Choose a language model to write the answers; Doc Embed only finds the passages.".to_owned()),
        (json!({"name": "X", "embeddingModelId": "twin"}), 400, "Several models are called twin; send the model's id instead.".to_owned()),
        (json!({"name": "X", "embeddingModelId": table}), 400, "Doc Table isn't an embedding model or a language model.".to_owned()),
        (json!({"name": "X", "embeddingModelId": theirs}), 404, format!("No model with id \"{theirs}\".")),
        (json!({"name": "X", "embeddingModelId": "nope"}), 404, "There's no model called nope that this key may use for this; it must be an embedding model or a language model.".to_owned()),
        (json!({"name": "X", "embeddingModelId": emb, "languageModelId": emb}), 400, "Doc Embed isn't a language model: ask it with Predict.".to_owned()),
        (json!({"name": "X", "embeddingModelId": emb, "languageModelId": "nosuch"}), 404, "There's no language model called nosuch that this key may use.".to_owned()),
        (json!({"name": "X", "embeddingModelId": lm, "speechModelId": lm}), 400, "Doc LM isn't a speech to text model.".to_owned()),
        (json!({"name": "X", "embeddingModelId": lm, "rerankModelId": lm}), 400, "Doc LM isn't a search re-ranker.".to_owned()),
        (json!({"name": "X", "embeddingModelId": lm, "instructions": "i".repeat(8001)}), 400, "Instructions can be at most 8000 characters.".to_owned()),
        (json!({"name": "X", "kind": "photos", "embeddingModelId": photo, "languageModelId": lm}), 400, "A photo collection is found by words; it has no model that answers, writes down recordings or re-ranks, and no instructions.".to_owned()),
        (json!({"name": "X", "kind": "photos", "embeddingModelId": lm}), 400, "Doc LM isn't a photo search model.".to_owned()),
        (json!({"name": "X", "kind": "videos", "embeddingModelId": lm}), 400, "A collection holds documents or photos.".to_owned()),
    ] {
        let (st, b) = create(body.clone());
        assert_eq!((st, b["message"].as_str().unwrap_or("")), (code, message.as_str()), "{body}");
    }
    let (st, _) = post(
        srv.addr,
        "DocumentService/CreateCollection",
        json!({"name": "X", "embeddingModelId": lm}),
        &v,
    );
    assert_eq!(st, 403);

    // Documents and passages, as the Go server's reader leaves them.
    let support_id = support["id"].as_str().unwrap().to_owned();
    let pics_id = pics["id"].as_str().unwrap().to_owned();
    let notes = document(
        &db,
        &team.id,
        &support_id,
        "notes.txt",
        "text",
        "2026-03-03T00:00:00Z",
    );
    let faq = document(
        &db,
        &team.id,
        &support_id,
        "faq.md",
        "markdown",
        "2026-03-04T00:00:00Z",
    );
    let shot = document(
        &db,
        &team.id,
        &pics_id,
        "Red-Dress.PNG",
        "photo",
        "2026-03-05T00:00:00Z",
    );
    for (n, text) in [(2, "Second part."), (1, "First part.")] {
        tables::Passage {
            id: id(),
            create_time: at("2026-03-03T00:00:00Z"),
            document_id: notes.clone(),
            collection_id: support_id.clone(),
            number: n,
            text: text.into(),
            vector: Some(vec![0; 8]),
            search: Default::default(),
            start_seconds: 1.5,
            end_seconds: 3.25,
        }
        .insert(&db)
        .unwrap();
    }
    let dir = test_data().join("documents").join(&support_id);
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join(&notes), "Opening hours.").unwrap();
    let photos_dir = test_data().join("documents").join(&pics_id);
    std::fs::create_dir_all(&photos_dir).unwrap();
    std::fs::write(photos_dir.join(&shot), "png").unwrap();
    std::fs::write(photos_dir.join(format!("{shot}.jpg")), "thumb").unwrap();

    // Listing: totals, by name, and only what the caller may see.
    let (st, list) = post(srv.addr, "DocumentService/ListCollections", json!({}), &a);
    assert_eq!(st, 200);
    let names: Vec<&str> = list["collections"]
        .as_array()
        .unwrap()
        .iter()
        .map(|c| c["name"].as_str().unwrap())
        .collect();
    assert_eq!(names, ["Help Desk", "Pictures", "Support"]);
    let s = &list["collections"][2];
    assert_eq!(
        (
            s["documents"].as_i64(),
            s["passages"].as_str(),
            s["bytes"].as_str()
        ),
        (Some(2), Some("4"), Some("10"))
    );
    let (_, list) = post(srv.addr, "DocumentService/ListCollections", json!({}), &v);
    let names: Vec<&str> = list["collections"]
        .as_array()
        .unwrap()
        .iter()
        .map(|c| c["name"].as_str().unwrap())
        .collect();
    assert_eq!(names, ["Help Desk", "Support"]);
    assert_eq!(
        list["collections"][1]["speechModelName"],
        Value::Null,
        "the viewer can't see the speech model"
    );

    // Viewing a collection: its documents, newest first.
    let (st, got) = post(
        srv.addr,
        "DocumentService/GetCollection",
        json!({"id": support_id}),
        &a,
    );
    assert_eq!(st, 200);
    let docs: Vec<&str> = got["documents"]
        .as_array()
        .unwrap()
        .iter()
        .map(|d| d["name"].as_str().unwrap())
        .collect();
    assert_eq!(docs, ["faq.md", "notes.txt"]);
    assert_eq!(got["documents"][0]["status"], "JOB_STATUS_SUCCEEDED");
    for (id_, who) in [
        (pics_id.as_str(), &v),
        ("nope", &a),
        ("01900000-0000-7000-8000-00000000ffff", &a),
    ] {
        let (st, b) = post(
            srv.addr,
            "DocumentService/GetCollection",
            json!({"id": id_}),
            who,
        );
        assert_eq!(
            (st, b["message"].as_str()),
            (404, Some("No such collection."))
        );
    }

    // Changing one.
    let update = |body: Value| post(srv.addr, "DocumentService/UpdateCollection", body, &a);
    let (st, b) = update(
        json!({"id": support_id, "name": "Support Desk", "speechModelId": "", "rerankModelId": ""}),
    );
    assert_eq!(st, 200, "{b}");
    assert_eq!(b["collection"]["speechModelId"], Value::Null);
    assert_eq!(b["collection"]["rerankModelId"], Value::Null);
    assert_eq!(
        b["collection"]["instructions"],
        Value::Null,
        "instructions left out are cleared"
    );
    let (st, b) = update(json!({"id": support_id, "name": "Support Desk", "rerankModelId": lm}));
    assert_eq!(
        (st, b["message"].as_str()),
        (400, Some("Doc LM isn't a search re-ranker."))
    );
    let (st, b) = update(json!({"id": pics_id, "name": "Photos", "languageModelId": lm}));
    assert_eq!((st, b["message"].as_str()), (400, Some("A photo collection is found by words; it has no model that answers or writes down recordings, and no instructions.")));
    let (st, b) = update(json!({"id": pics_id, "name": "Photos", "rerankModelId": rerank}));
    assert_eq!((st, b["message"].as_str()), (400, Some("A photo collection is found by words; it has no model that answers, writes down recordings or re-ranks, and no instructions.")));
    let (st, b) = update(json!({"id": pics_id, "name": "Photos"}));
    assert_eq!(
        (st, b["collection"]["name"].as_str()),
        (200, Some("Photos"))
    );
    let (st, _) = post(
        srv.addr,
        "DocumentService/UpdateCollection",
        json!({"id": support_id, "name": "x"}),
        &v,
    );
    assert_eq!(st, 403);

    // A document, with and without its passages in order.
    let (st, d) = post(
        srv.addr,
        "DocumentService/GetDocument",
        json!({"id": notes}),
        &a,
    );
    assert_eq!(st, 200);
    assert_eq!(d["document"]["name"], "notes.txt");
    assert_eq!(d["passages"], Value::Null);
    let (_, d) = post(
        srv.addr,
        "DocumentService/GetDocument",
        json!({"id": notes, "passages": true}),
        &v,
    );
    let texts: Vec<&str> = d["passages"]
        .as_array()
        .unwrap()
        .iter()
        .map(|p| p["text"].as_str().unwrap())
        .collect();
    assert_eq!(texts, ["First part.", "Second part."]);
    assert_eq!(d["passages"][0]["documentName"], "notes.txt");
    assert_eq!(d["passages"][0]["endSeconds"], 3.25);
    let (st, b) = post(
        srv.addr,
        "DocumentService/GetDocument",
        json!({"id": shot}),
        &v,
    );
    assert_eq!(
        (st, b["message"].as_str()),
        (404, Some("No such document."))
    );

    // Its file, and a file gone.
    let (st, f) = post(
        srv.addr,
        "DocumentService/GetDocumentFile",
        json!({"id": notes}),
        &a,
    );
    assert_eq!(st, 200);
    assert_eq!(f["contentType"], "text/plain; charset=utf-8");
    assert_eq!(f["data"], "T3BlbmluZyBob3Vycy4=");
    let (_, f) = post(
        srv.addr,
        "DocumentService/GetDocumentFile",
        json!({"id": shot}),
        &a,
    );
    assert_eq!(f["contentType"], "image/png");
    let (st, b) = post(
        srv.addr,
        "DocumentService/GetDocumentFile",
        json!({"id": faq}),
        &a,
    );
    assert_eq!(
        (st, b["message"].as_str()),
        (404, Some("The document's file is gone."))
    );

    // Thumbnails: those that have one, once each, and none of others'.
    let ask =
        json!({"documentIds": [shot, shot, notes, "nope", "01900000-0000-7000-8000-00000000ffff"]});
    let (st, t) = post(srv.addr, "DocumentService/GetThumbnails", ask.clone(), &a);
    assert_eq!(st, 200);
    assert_eq!(
        t["thumbnails"],
        json!([{"documentId": shot, "jpg": "dGh1bWI="}])
    );
    let (_, t) = post(srv.addr, "DocumentService/GetThumbnails", ask, &v);
    assert_eq!(t, json!({}));
    let many: Vec<&str> = std::iter::repeat_n(shot.as_str(), 101).collect();
    let (st, b) = post(
        srv.addr,
        "DocumentService/GetThumbnails",
        json!({"documentIds": many}),
        &a,
    );
    assert_eq!(
        (st, b["message"].as_str()),
        (400, Some("Ask for at most 100 thumbnails at once."))
    );

    // The audit log has the changes.
    let events = tables::AuditEvent::query()
        .filter(tables::AuditEvent::TEAM_ID.eq(Some(team.id.clone())))
        .all(&db)
        .unwrap();
    let mut actions: Vec<(String, String)> =
        events.into_iter().map(|e| (e.action, e.target)).collect();
    actions.sort();
    assert_eq!(
        actions,
        [
            ("collection.create".to_owned(), "Help Desk".to_owned()),
            ("collection.create".to_owned(), "Pictures".to_owned()),
            ("collection.create".to_owned(), "Support".to_owned()),
            ("collection.update".to_owned(), "Photos".to_owned()),
            ("collection.update".to_owned(), "Support Desk".to_owned()),
        ]
    );
    let _ = std::fs::remove_dir_all(dir);
    let _ = std::fs::remove_dir_all(photos_dir);
}

/// A collection of documents that this model finds things in.
fn collection(db: &PgDb, team: &str, name: &str, model: &str) -> String {
    let mut c = tables::Collection {
        id: id(),
        create_time: at("2026-03-02T00:00:00Z"),
        name: name.into(),
        team_id: Some(team.into()),
        embedding_model_id: model.into(),
        language_model_id: String::new(),
        instructions: String::new(),
        created_by: String::new(),
        kind: "documents".into(),
        speech_model_id: String::new(),
        rerank_model_id: String::new(),
    };
    c.insert(db).unwrap();
    c.id
}

/// The page of the collections says how much each holds. The database adds
/// that up, so it takes a line for each, however many documents there are, and
/// of the models only what they are called.
#[test]
fn collections_say_how_much_they_hold_without_reading_it() {
    let url = url_of_test();
    if url.is_empty() {
        eprintln!("MIMIR_TEST_DATABASE_URL is not set; skipping");
        return;
    }
    let _one_at_a_time = serial();
    let db = PgDb::connect(&url).unwrap();
    let (team, other) = (Passing::new(&db, "Holds"), Passing::new(&db, "Others"));
    let admin = user(&db, &team.id, &format!("holds-{}@example.com", id()), 3, "");
    let (_, cookie) = session(&db, &admin);
    let a = [("cookie", cookie.as_str()), ("user-agent", CHROME)];
    let finder = |team: &str| {
        let m = model(&db, team, "Finder", "text-embedding", 0);
        let row = tables::MlModel::query().filter(tables::MlModel::ID.eq(m.clone()));
        let unread = tables::MlModel::COLUMNS.set(unreadable());
        row.update(&db, vec![unread]).unwrap();
        m
    };
    let (ours, theirs) = (finder(&team.id), finder(&other.id));
    // More bytes than a number of four bytes holds, and a word on what went
    // wrong with each.
    let fill = |team: &str, model: &str, name: &str, many: i64| {
        let c = collection(&db, team, name, model);
        let one = |n: i64| tables::Document {
            id: id(),
            create_time: at("2026-03-03T00:00:00Z"),
            name: format!("{n}.txt"),
            team_id: Some(team.into()),
            collection_id: c.clone(),
            kind: "text".into(),
            bytes: 100_000_000 + n,
            status: 4,
            error: "It couldn't be read. ".repeat(100),
            passages: n % 7,
            created_by: String::new(),
            end_time: None,
        };
        let mut all: Vec<_> = (0..many).map(one).collect();
        tables::Document::insert_many(&mut all, &db).unwrap();
        c
    };
    let full = fill(&team.id, &ours, "Full", 300);
    let few = fill(&team.id, &ours, "Few", 2);
    let empty = collection(&db, &team.id, "Empty", &ours);
    fill(&other.id, &theirs, "Theirs", 5);

    let line = Line::to(&url);
    let srv = server(line.url());
    let list = || post(srv.addr, "DocumentService/ListCollections", json!({}), &a);
    list();
    line.came();
    let (st, told) = list();
    let came = line.came();
    assert_eq!(st, 200, "{told}");
    let holds = |c: &Value| {
        let long = |name: &str| c[name].as_str().unwrap_or("0").parse::<i64>().unwrap();
        let documents = c["documents"].as_i64().unwrap_or(0);
        (documents, long("passages"), long("bytes"))
    };
    let told = told["collections"].as_array().unwrap();
    let got: Vec<_> = told
        .iter()
        .map(|c| (c["id"].as_str().unwrap(), holds(c)))
        .collect();
    let passages: i64 = (0..300).map(|n| n % 7).sum();
    let want = [
        (empty.as_str(), (0, 0, 0)),
        (few.as_str(), (2, 1, 200_000_001)),
        (full.as_str(), (300, passages, 30_000_044_850)),
    ];
    assert_eq!(got, want);
    assert!(came.bytes < 20 << 10, "{came:?}");
    // The page of each says the same.
    for c in told {
        let one = json!({"id": c["id"]});
        let (st, got) = post(srv.addr, "DocumentService/GetCollection", one, &a);
        assert_eq!(st, 200, "{got}");
        assert_eq!(&got["collection"], c);
    }
}

/// A model that is asked for by name is looked for among names, and only the
/// one that has it is read.
#[test]
fn a_model_is_found_by_name_without_reading_the_others() {
    let url = url_of_test();
    if url.is_empty() {
        eprintln!("MIMIR_TEST_DATABASE_URL is not set; skipping");
        return;
    }
    let _one_at_a_time = serial();
    let db = PgDb::connect(&url).unwrap();
    let team = Passing::new(&db, "Named");
    let admin = user(&db, &team.id, &format!("named-{}@example.com", id()), 3, "");
    let (_, cookie) = session(&db, &admin);
    let a = [("cookie", cookie.as_str()), ("user-agent", CHROME)];
    let finder = model(&db, &team.id, "Doc Embed", "text-embedding", 0);
    let writer = model(&db, &team.id, "Doc LM", "language-model", 1);
    let wide = model(&db, &team.id, "Wide", "table-forest", 2);
    tables::MlModel::query()
        .filter(tables::MlModel::ID.eq(wide))
        .update(&db, vec![tables::MlModel::COLUMNS.set(unreadable())])
        .unwrap();

    let srv = server(url);
    let ask = |method: &str, body: Value| {
        let (st, b) = post(srv.addr, &format!("DocumentService/{method}"), body, &a);
        assert_eq!(st, 200, "{b}");
        b["collection"].clone()
    };
    let by_name =
        json!({"name": "Help", "embeddingModelId": "doc-embed", "languageModelId": "doc-lm"});
    let made = ask("CreateCollection", by_name);
    let same = json!({"id": made["id"], "name": "Help", "languageModelId": "doc-lm"});
    for c in [&made, &ask("UpdateCollection", same)] {
        assert_eq!(c["embeddingModelId"], finder.as_str());
        assert_eq!(c["embeddingModelName"], "Doc Embed");
        assert_eq!(c["languageModelId"], writer.as_str());
        assert_eq!(c["languageModelName"], "Doc LM");
    }
}

/// The page of a document shows its text. What a search compares passages by
/// takes more than that, and stays in the database.
#[test]
fn passages_are_shown_without_what_a_search_compares() {
    let url = url_of_test();
    if url.is_empty() {
        eprintln!("MIMIR_TEST_DATABASE_URL is not set; skipping");
        return;
    }
    let _one_at_a_time = serial();
    let db = PgDb::connect(&url).unwrap();
    let team = Passing::new(&db, "Passages");
    let admin = user(
        &db,
        &team.id,
        &format!("passages-{}@example.com", id()),
        3,
        "",
    );
    let (_, cookie) = session(&db, &admin);
    let a = [("cookie", cookie.as_str()), ("user-agent", CHROME)];
    let finder = model(&db, &team.id, "Finder", "text-embedding", 0);
    let c = collection(&db, &team.id, "Long", &finder);
    let d = document(
        &db,
        &team.id,
        &c,
        "long.txt",
        "text",
        "2026-03-03T00:00:00Z",
    );
    // 1,536 numbers each.
    let part = |number: i32| tables::Passage {
        id: id(),
        create_time: at("2026-03-03T00:00:00Z"),
        document_id: d.clone(),
        collection_id: c.clone(),
        number,
        text: format!("Part {number}."),
        vector: Some(vec![7; 6 << 10]),
        search: Default::default(),
        start_seconds: f64::from(number) + 0.25,
        end_seconds: f64::from(number) + 0.75,
    };
    let mut parts: Vec<_> = (1..=40).rev().map(part).collect();
    tables::Passage::insert_many(&mut parts, &db).unwrap();

    let line = Line::to(&url);
    let srv = server(line.url());
    let show = || {
        let body = json!({"id": d, "passages": true});
        post(srv.addr, "DocumentService/GetDocument", body, &a)
    };
    show();
    line.came();
    let (st, got) = show();
    let came = line.came();
    assert_eq!(st, 200, "{got}");
    let want: Vec<Value> = parts
        .iter()
        .rev()
        .map(|p| {
            json!({"id": p.id, "documentId": d, "documentName": "long.txt", "number": p.number,
                "text": p.text, "startSeconds": p.start_seconds, "endSeconds": p.end_seconds})
        })
        .collect();
    assert_eq!(got["passages"], json!(want));
    assert!(came.bytes < 20 << 10, "{came:?}");
}
