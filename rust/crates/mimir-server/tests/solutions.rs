// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! SolutionService's reading, looking up, deleting and pinning against a real
//! database.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod common;
use common::*;

fn solution(team: &str, name: &str, at: &str, steps: serde_json::Value) -> tables::Solution {
    tables::Solution {
        id: id(),
        create_time: self::at(at),
        name: name.into(),
        team_id: Some(team.into()),
        about: String::new(),
        dataset_id: String::new(),
        steps,
        created_by: "a@example.com".into(),
        driver: String::new(),
        dsn: String::new(),
        connection_id: String::new(),
        source_query: String::new(),
    }
}

fn run_of(sol: &str, status: i32, at: &str, columns: &[&str]) -> tables::SolutionRun {
    tables::SolutionRun {
        id: id(),
        create_time: self::at(at),
        solution_id: sol.into(),
        source: "saved".into(),
        status,
        error: String::new(),
        rows: 3,
        done: 3,
        failed: 0,
        columns: columns.iter().map(|c| (*c).to_owned()).collect(),
        results: 3,
        keys: 0,
        result_bytes: 40,
        notes: serde_json::json!({}),
        created_by: "a@example.com".into(),
        start_time: Some(self::at(at)),
        end_time: (status >= 3).then(|| self::at(at)),
    }
}

struct Caller<'a> {
    a: SocketAddr,
    headers: [(&'a str, &'a str); 2],
}

impl Caller<'_> {
    fn ask(&self, method: &str, body: &str) -> (StatusCode, String) {
        call(
            self.a,
            &format!("SolutionService/{method}"),
            body,
            &self.headers,
        )
    }

    fn ok(&self, method: &str, body: &str) -> serde_json::Value {
        let (status, got) = self.ask(method, body);
        assert_eq!(status, StatusCode::OK, "{method}: {got}");
        serde_json::from_str(&got).unwrap()
    }
}

#[test]
fn solutions_are_read_looked_up_pinned_and_deleted() {
    let Ok(url) = std::env::var("MIMIR_TEST_DATABASE_URL") else {
        eprintln!("MIMIR_TEST_DATABASE_URL is not set; skipping");
        return;
    };
    let _one_at_a_time = serial();
    let db = PgDb::connect(&url).unwrap();
    let suffix = id();
    let mut home = tables::Team {
        id: id(),
        name: format!("Solutions {suffix}"),
        create_time: at("2026-01-01T00:00:00Z"),
    };
    home.insert(&db).unwrap();
    let mut away = tables::Team {
        id: id(),
        name: format!("Away {suffix}"),
        create_time: at("2026-01-01T00:00:00Z"),
    };
    away.insert(&db).unwrap();
    let admin = user(&db, &home.id, &format!("so-{suffix}@example.com"), 3, "");
    let viewer = user(&db, &home.id, &format!("sov-{suffix}@example.com"), 1, "");
    let stranger = user(&db, &away.id, &format!("sox-{suffix}@example.com"), 3, "");
    let (_, cookie) = session(&db, &admin);
    let (_, seen) = session(&db, &viewer);
    let (_, theirs) = session(&db, &stranger);
    let mut churn = dataset(&home.id, "churn", 1, "2026-02-01T00:00:00Z");
    churn.insert(&db).unwrap();

    // One from a dataset that asks another, with a schedule; one from an
    // upload with a kept list; one from a query, never run.
    let mut keyed = solution(
        &home.id,
        "keyed",
        "2026-03-01T00:00:00Z",
        serde_json::json!({"result": {"key": "id"}, "combines": [{"name": "double", "math": "age * 2"}]}),
    );
    keyed.about = "each customer".into();
    keyed.insert(&db).unwrap();
    let mut asks = solution(
        &home.id,
        "asks",
        "2026-03-02T00:00:00Z",
        serde_json::json!({
            "questions": [
                {"solution_id": keyed.id, "label": "again", "matches": {"b": "x", "a": "y"}},
                {"model_id": id(), "label": "gone", "only_when": [{"column": "age", "op": "over", "value": "20"}]},
            ],
            "result": {"shape": "ranked", "by": "age", "top": 2, "weekdays": [1, 2]},
            "schedule": {"every": "day", "at": "07:00"},
        }),
    );
    asks.dataset_id = churn.id.clone();
    asks.insert(&db).unwrap();
    let mut listed = solution(
        &home.id,
        "listed",
        "2026-03-03T00:00:00Z",
        serde_json::json!({
            "lists": [
                {"name": "Prices & Co"},
                {"name": "Plans", "dataset_id": id()},
                {"name": "Theirs", "solution_id": keyed.id},
            ],
            "joins": [{"list": "Prices & Co", "column": "plan", "bring": ["price"]}],
        }),
    );
    listed.insert(&db).unwrap();
    let mut queried = solution(
        &home.id,
        "queried",
        "2026-03-04T00:00:00Z",
        serde_json::json!({}),
    );
    queried.driver = "postgres".into();
    queried.source_query = "select 1".into();
    queried.dsn = SecretBox::new(&KEY)
        .seal(
            "postgres://u:p@db.example.com/shop",
            &format!("solutions.dsn:{}", queried.id),
        )
        .unwrap();
    queried.insert(&db).unwrap();
    let mut other = solution(
        &away.id,
        "other",
        "2026-03-05T00:00:00Z",
        serde_json::json!({}),
    );
    other.insert(&db).unwrap();

    let cols = ["id", "age", "double", "problem"];
    let mut old = run_of(&keyed.id, 3, "2026-03-01T01:00:00Z", &cols);
    old.insert(&db).unwrap();
    let mut done = run_of(&keyed.id, 3, "2026-03-01T02:00:00Z", &cols);
    done.keys = 2;
    done.notes = serde_json::json!({"groups": [{"name": "Group 1", "rows": 7, "averages": {"spend": 23.07, "age": 1e-7}}]});
    done.insert(&db).unwrap();
    let mut queued = run_of(&keyed.id, 1, "2026-03-01T03:00:00Z", &[]);
    queued.end_time = None;
    queued.start_time = None;
    queued.insert(&db).unwrap();
    let dir = test_data().join("solutions").join(&keyed.id);
    std::fs::create_dir_all(&dir).unwrap();
    let result = "id,age,double,problem\nc1,31,62,\nc2,45,90,\n\"c2\",50,100,\n";
    std::fs::write(dir.join(format!("{}.csv", done.id)), result).unwrap();
    std::fs::write(
        dir.join(format!("{}.keys", done.id)),
        "22\t\"c1\"\n32\t\"c2\"\n42\t\"c2\"\n",
    )
    .unwrap();
    let mut asked = run_of(
        &asks.id,
        3,
        "2026-03-02T01:00:00Z",
        &["Rank", "cust id", "age"],
    );
    asked.insert(&db).unwrap();
    let adir = test_data().join("solutions").join(&asks.id);
    std::fs::create_dir_all(&adir).unwrap();
    std::fs::write(
        adir.join(format!("{}.csv", asked.id)),
        "Rank,cust id,age\n1, k1 ,50\n2,k2,45\n",
    )
    .unwrap();
    let ldir = test_data().join("solutions").join(&listed.id);
    std::fs::create_dir_all(&ldir).unwrap();
    std::fs::write(
        ldir.join("list-prices___co.csv"),
        "\u{feff} plan , price\ngold,10\nsilver,5\n",
    )
    .unwrap();
    let mut api = tables::Setting {
        key: format!("solution_api_fields:{}", keyed.id),
        value: "{}".into(),
    };
    api.insert(&db).unwrap();

    let rust = server(url.clone());
    let me = Caller {
        a: rust.addr,
        headers: [("cookie", cookie.as_str()), ("user-agent", CHROME)],
    };
    let them = Caller {
        a: rust.addr,
        headers: [("cookie", theirs.as_str()), ("user-agent", CHROME)],
    };
    let looker = Caller {
        a: rust.addr,
        headers: [("cookie", seen.as_str()), ("user-agent", CHROME)],
    };

    // The team's, newest first, each with its newest run.
    let v = me.ok("ListSolutions", "{}");
    let names: Vec<&str> = v["solutions"]
        .as_array()
        .unwrap()
        .iter()
        .map(|s| s["name"].as_str().unwrap())
        .collect();
    assert_eq!(names, ["queried", "listed", "asks", "keyed"]);
    let s = &v["solutions"];
    assert_eq!(s[0]["source"], "query");
    assert_eq!(s[0]["sourceDetail"], "postgres");
    assert_eq!(s[0]["query"], "select 1");
    assert!(s[0].get("latest").is_none());
    assert_eq!(s[2]["source"], "dataset");
    assert_eq!(s[2]["sourceDetail"], "churn");
    assert_eq!(s[3]["source"], "upload");
    assert_eq!(s[3]["latest"]["id"], queued.id.as_str());
    assert_eq!(s[3]["latest"]["status"], "JOB_STATUS_QUEUED");
    assert!(s[3].get("result").is_none());
    let q = &s[2]["steps"]["questions"];
    assert_eq!(q[0]["answers"], "solution");
    assert_eq!(q[0]["modelName"], "keyed");
    assert_eq!(q[0]["matches"], serde_json::json!({"a": "y", "b": "x"}));
    assert!(q[1].get("modelName").is_none(), "{q}");
    assert_eq!(q[1]["onlyWhen"][0]["op"], "over");
    assert_eq!(
        s[2]["steps"]["result"],
        serde_json::json!({"shape": "ranked", "by": "age", "top": 2, "weekdays": [1, 2]})
    );
    assert_eq!(
        s[2]["steps"]["schedule"],
        serde_json::json!({"every": "day", "at": "07:00"})
    );
    assert_eq!(
        s[1]["steps"]["lists"],
        serde_json::json!([
            {"name": "Prices & Co", "rows": {}, "source": "upload", "sourceDetail": "an uploaded file",
             "columns": ["plan", "price"], "rowsCount": "2"},
            {"name": "Plans", "rows": {"datasetId": s[1]["steps"]["lists"][1]["rows"]["datasetId"]},
             "source": "dataset", "sourceDetail": "a deleted table"},
            {"name": "Theirs", "rows": {"solutionId": keyed.id}, "source": "solution", "sourceDetail": "keyed"},
        ])
    );
    assert_eq!(
        s[1]["steps"]["result"],
        serde_json::json!({"shape": "table"})
    );
    assert_eq!(
        them.ok("ListSolutions", "{}")["solutions"][0]["name"],
        "other"
    );

    // One, with its newest result's first rows; the notes as PostgreSQL
    // prints them.
    let v = me.ok("GetSolution", &format!(r#"{{"id":"{}"}}"#, keyed.id));
    assert_eq!(v["solution"]["about"], "each customer");
    assert_eq!(v["solution"]["result"]["id"], done.id.as_str());
    assert_eq!(
        v["solution"]["result"]["notes"],
        r#"{"groups": [{"name": "Group 1", "rows": 7, "averages": {"age": 0.0000001, "spend": 23.07}}]}"#
    );
    assert_eq!(
        v["sample"],
        serde_json::json!([{"values": ["c1", "31", "62", ""]}, {"values": ["c2", "45", "90", ""]}, {"values": ["c2", "50", "100", ""]}])
    );
    for (who, id) in [
        (&them, keyed.id.as_str()),
        (&me, other.id.as_str()),
        (&me, "nope"),
    ] {
        let (status, body) = who.ask("GetSolution", &format!(r#"{{"id":"{id}"}}"#));
        assert_eq!(status, StatusCode::NOT_FOUND, "{body}");
        assert!(body.contains("No such solution."), "{body}");
    }

    // Runs.
    let v = me.ok("ListSolutionRuns", &format!(r#"{{"id":"{}"}}"#, keyed.id));
    let ids: Vec<&str> = v["runs"]
        .as_array()
        .unwrap()
        .iter()
        .map(|r| r["id"].as_str().unwrap())
        .collect();
    assert_eq!(ids, [queued.id.as_str(), done.id.as_str(), old.id.as_str()]);
    let v = looker.ok("GetSolutionRun", &format!(r#"{{"id":"{}"}}"#, old.id));
    assert_eq!(v["run"]["columns"], serde_json::json!(cols));
    for (who, id) in [
        (&them, old.id.as_str()),
        (&me, keyed.id.as_str()),
        (&me, "x"),
    ] {
        let (status, body) = who.ask("GetSolutionRun", &format!(r#"{{"id":"{id}"}}"#));
        assert_eq!(status, StatusCode::NOT_FOUND, "{body}");
        assert!(body.contains("No such run."), "{body}");
    }

    // Looking up: through the keys file, then by the columns named like ids.
    let v = me.ok(
        "LookupSolution",
        &format!(r#"{{"id":"{}","keys":["c2"," c1 ","zz"]}}"#, keyed.id),
    );
    assert_eq!(v["found"][0]["key"], "c2");
    assert_eq!(v["found"][0]["rows"].as_array().unwrap().len(), 2);
    assert_eq!(v["found"][0]["rows"][1]["fields"]["double"], "100");
    assert_eq!(v["found"][1]["key"], "c1");
    assert_eq!(v["missing"], serde_json::json!(["zz"]));
    assert_eq!(v["run"]["id"], done.id.as_str());
    let v = me.ok(
        "LookupSolution",
        &format!(r#"{{"id":"{}","keys":["k1"]}}"#, asks.id),
    );
    assert_eq!(
        v["found"][0]["rows"][0]["fields"],
        serde_json::json!({"Rank": "1", "cust id": "k1", "age": "50"})
    );
    for (id, keys, code, message) in [
        (
            keyed.id.as_str(),
            "[]".to_owned(),
            StatusCode::BAD_REQUEST,
            "Give at least one id.",
        ),
        (
            keyed.id.as_str(),
            format!("[{}]", vec![r#""a""#; 1001].join(",")),
            StatusCode::BAD_REQUEST,
            "Look up to 1000 ids at once.",
        ),
        (
            listed.id.as_str(),
            r#"["a"]"#.to_owned(),
            StatusCode::BAD_REQUEST,
            "This solution has no results yet.",
        ),
    ] {
        let (status, body) = me.ask(
            "LookupSolution",
            &format!(r#"{{"id":"{id}","keys":{keys}}}"#),
        );
        assert_eq!(status, code, "{body}");
        assert!(body.contains(message), "{body}");
    }
    let mut plain = run_of(&listed.id, 3, "2026-03-03T01:00:00Z", &["name", "age"]);
    plain.insert(&db).unwrap();
    let (status, body) = me.ask(
        "LookupSolution",
        &format!(r#"{{"id":"{}","keys":["a"]}}"#, listed.id),
    );
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    assert!(
        body.contains("This result has no column of ids to look up."),
        "{body}"
    );

    // A newer result is the one looked up from then on.
    let mut newer = run_of(&keyed.id, 3, "2026-03-03T02:00:00Z", &cols);
    let result = "id,age,double,problem\nc3,7,14,\n";
    std::fs::write(dir.join(format!("{}.csv", newer.id)), result).unwrap();
    std::fs::write(dir.join(format!("{}.keys", newer.id)), "22\t\"c3\"\n").unwrap();
    newer.insert(&db).unwrap();
    let v = me.ok(
        "LookupSolution",
        &format!(r#"{{"id":"{}","keys":["c1","c3"]}}"#, keyed.id),
    );
    assert_eq!(v["found"][0]["rows"][0]["fields"]["double"], "14");
    assert_eq!(v["missing"], serde_json::json!(["c1"]));
    assert_eq!(v["run"]["id"], newer.id.as_str());

    // Pins: up to five, the gone ones dropped.
    let pin = |who: &Caller, kind: &str, r: &str| {
        who.ask(
            "PinSolution",
            &format!(r#"{{"pin":{{"kind":"{kind}","ref":"{r}"}}}}"#),
        )
    };
    assert_eq!(me.ok("ListSolutionPins", "{}"), serde_json::json!({}));
    for s in [&keyed, &asks, &listed, &queried] {
        assert_eq!(pin(&me, "own", &s.id).0, StatusCode::OK);
    }
    let (status, body) = pin(&me, "ask", "ignored");
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(body.ends_with(r#"{"kind":"ask"}]}"#), "{body}");
    let (status, body) = pin(&me, "own", &other.id);
    assert_eq!(status, StatusCode::NOT_FOUND, "{body}");
    let mut sixth = solution(
        &home.id,
        "sixth",
        "2026-03-06T00:00:00Z",
        serde_json::json!({}),
    );
    sixth.insert(&db).unwrap();
    let (status, body) = pin(&me, "own", &sixth.id);
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    assert!(
        body.contains("You can pin up to 5 solutions. Unpin one first."),
        "{body}"
    );
    let (status, body) = pin(&me, "visits", &id());
    assert_eq!(status, StatusCode::NOT_FOUND, "{body}");
    assert!(body.contains("No such visit plan."), "{body}");
    let (status, body) = pin(&me, "model", &keyed.id);
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    let (status, body) = me.ask("UnpinSolution", "{}");
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    assert!(body.contains("Say which solution to unpin."), "{body}");

    // Deleting: not while it runs; then its setting and its folder go, and
    // its pin with it.
    let delete = |who: &Caller, id: &str| who.ask("DeleteSolution", &format!(r#"{{"id":"{id}"}}"#));
    let mut running = run_of(&queried.id, 2, "2026-03-04T01:00:00Z", &[]);
    running.end_time = None;
    running.insert(&db).unwrap();
    let (status, body) = delete(&me, &queried.id);
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    assert!(body.contains("It's running. Stop it first."), "{body}");
    assert_eq!(delete(&looker, &keyed.id).0, StatusCode::FORBIDDEN);
    assert_eq!(delete(&them, &keyed.id).0, StatusCode::NOT_FOUND);
    let (status, body) = delete(&me, &keyed.id);
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(!dir.exists());
    assert!(tables::Setting::query()
        .filter(tables::Setting::KEY.eq(format!("solution_api_fields:{}", keyed.id)))
        .first(&db)
        .unwrap()
        .is_none());
    assert_eq!(delete(&me, &keyed.id).0, StatusCode::NOT_FOUND);
    let v = me.ok("ListSolutionPins", "{}");
    assert_eq!(v["pins"].as_array().unwrap().len(), 4, "{v}");
    assert_eq!(pin(&me, "own", &sixth.id).0, StatusCode::OK);
    let events: Vec<(String, String)> = tables::AuditEvent::query()
        .filter(tables::AuditEvent::TEAM_ID.eq(Some(home.id.clone())))
        .filter(tables::AuditEvent::ACTION.eq("solution.deleted".to_owned()))
        .all(&db)
        .unwrap()
        .into_iter()
        .map(|e| (e.target, e.detail))
        .collect();
    assert_eq!(events, [("keyed".to_owned(), String::new())]);
}

/// A disk may take its time.
#[cfg(unix)]
#[test]
fn others_are_answered_while_a_result_is_read() {
    use std::io::Write as _;

    let Ok(url) = std::env::var("MIMIR_TEST_DATABASE_URL") else {
        eprintln!("MIMIR_TEST_DATABASE_URL is not set; skipping");
        return;
    };
    let _one_at_a_time = serial();
    let db = PgDb::connect(&url).unwrap();
    let home = team(&db, "Slow disk");
    let admin = user(&db, &home.id, &format!("slow-{}@example.com", id()), 3, "");
    let (_, cookie) = session(&db, &admin);
    let day = "2026-03-01T00:00:00Z";
    let mut slow = solution(&home.id, "slow", day, serde_json::json!({}));
    slow.insert(&db).unwrap();
    let mut run = run_of(&slow.id, 3, day, &["id"]);
    run.insert(&db).unwrap();

    // Its result is a pipe: who reads it waits for what is written.
    let dir = test_data().join("solutions").join(&slow.id);
    std::fs::create_dir_all(&dir).unwrap();
    let pipe = dir.join(format!("{}.csv", run.id));
    let made = std::process::Command::new("mkfifo").arg(&pipe).status();
    assert!(made.unwrap().success());
    let (writer, pen) = mpsc::channel();
    // This waits for a reader, for good if none comes.
    std::thread::spawn(move || writer.send(std::fs::File::options().write(true).open(pipe)));

    let rust = server(url);
    let me = Caller {
        a: rust.addr,
        headers: [("cookie", cookie.as_str()), ("user-agent", CHROME)],
    };
    let get = format!(r#"{{"id":"{}"}}"#, slow.id);
    let (answer, other) = mpsc::channel();
    std::thread::scope(|s| {
        let asked = s.spawn(|| me.ok("GetSolution", &get));
        let pen = pen.recv_timeout(Duration::from_secs(8));
        std::fs::remove_dir_all(&dir).unwrap();
        let mut pen = pen.expect("nobody reads the result").unwrap();

        s.spawn(|| answer.send(me.ok("ListSolutions", "{}")));
        let other = other.recv_timeout(Duration::from_secs(8));
        // The reading ends however that went, and so does this test.
        pen.write_all(b"id\nc1\n").unwrap();
        drop(pen);
        let sample = &asked.join().unwrap()["sample"];
        assert_eq!(*sample, serde_json::json!([{"values": ["c1"]}]));
        let other = other.expect("nobody else was answered");
        assert_eq!(other["solutions"][0]["name"], "slow");
    });
}

/// A saved list whose query has come to give too much says where to change it.
#[test]
fn a_saved_query_that_gives_too_much_says_so() {
    let url = url_of_test();
    if url.is_empty() {
        return;
    }
    let _one_at_a_time = serial();
    let db = PgDb::connect(&url).unwrap();
    let home = team(&db, "Grown");
    let admin = user(&db, &home.id, &format!("{}@example.com", id()), 3, "");
    let (_, cookie) = session(&db, &admin);
    let steps = serde_json::json!({"combines": [{"name": "Twice", "math": "n * 2"}]});
    let mut grown = solution(&home.id, "grown", "2026-03-01T00:00:00Z", steps.clone());
    grown.driver = "postgres".into();
    grown.source_query =
        "select n, repeat('x', 8000) as note from generate_series(1, 9000) n".into();
    // The server's own database is refused, so another one is asked.
    let dsn = with_database(&url, "postgres");
    let place = format!("solutions.dsn:{}", grown.id);
    grown.dsn = SecretBox::new(&KEY).seal(&dsn, &place).unwrap();
    grown.insert(&db).unwrap();
    let rust = server(url);
    let me = Caller {
        a: rust.addr,
        headers: [("cookie", &cookie), ("user-agent", CHROME)],
    };
    let asked = serde_json::json!({"solutionId": grown.id, "steps": steps});
    let (status, body) = me.ask("TrySolution", &asked.to_string());
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    assert_eq!(
        json(&body)["message"],
        "The query gives more than 64 MB. Pick fewer rows or columns under Change."
    );
    grown.delete(&db).unwrap();
}
