// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! SolutionService's reading, looking up, deleting and pinning against a real
//! database.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod common;
use base64::Engine as _;
use common::*;
use kinetio_http::Method;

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

/// A team of its own, and the cookie of someone who may do everything in it.
fn desk(url: &str, name: &str) -> (PgDb, tables::Team, String) {
    let db = PgDb::connect(url).unwrap();
    let home = team(&db, name);
    let admin = user(&db, &home.id, &format!("{}@example.com", id()), 3, "");
    let (_, cookie) = session(&db, &admin);
    (db, home, cookie)
}

/// Puts a file in the place of the one kept for a list of a solution.
fn keep_list(sol: &tables::Solution, file: &str, csv: &str) -> std::path::PathBuf {
    let dir = test_data().join("solutions").join(&sol.id);
    std::fs::create_dir_all(&dir).unwrap();
    let (path, new) = (dir.join(file), dir.join("new"));
    std::fs::write(&new, csv).unwrap();
    std::fs::rename(new, &path).unwrap();
    path
}

/// Writes `csv`, as long as what is there, into the file at `path` so that it
/// looks the same as before: only whoever reads it again finds out.
fn rewrite(path: &std::path::Path, csv: &str) {
    let before = std::fs::metadata(path).unwrap();
    assert_eq!(before.len(), csv.len() as u64);
    std::fs::write(path, csv).unwrap();
    let file = std::fs::File::options().write(true).open(path).unwrap();
    file.set_modified(before.modified().unwrap()).unwrap();
}

/// The columns a solution adds from a list of its own are there for the rows
/// an app sends, whichever way it asks.
#[test]
fn an_app_gets_the_columns_of_a_solutions_own_list() {
    let url = url_of_test();
    if url.is_empty() {
        return;
    }
    let _one_at_a_time = serial();
    let (db, home, cookie) = desk(&url, "Priced");
    let day = "2026-03-01T00:00:00Z";
    let steps = serde_json::json!({
        "lists": [{"name": "Prices"}],
        "joins": [{"list": "Prices", "column": "plan", "bring": ["price"]}],
        "combines": [{"name": "total", "math": "price * n"}],
    });
    let mut priced = solution(&home.id, "priced", day, steps);
    priced.insert(&db).unwrap();
    let list = "\u{feff}Plan, price\nGold,10\nsilver,5\nGOLD ,99\n";
    let file = keep_list(&priced, "list-prices.csv", list);
    let asks = serde_json::json!({"questions": [{"solution_id": priced.id, "label": "Cost"}]});
    let mut asks = solution(&home.id, "asks", day, asks);
    asks.insert(&db).unwrap();

    let rust = server(url);
    let headers = [("cookie", cookie.as_str()), ("user-agent", CHROME)];
    let me = Caller {
        a: rust.addr,
        headers,
    };
    let rows = [
        serde_json::json!({"plan": " gold ", "n": "3"}),
        serde_json::json!({"plan": "tin", "n": "2"}),
    ];
    let answer = |id: &str| {
        let rows = rows.iter().map(|r| serde_json::json!({"fields": r}));
        let rows: Vec<_> = rows.collect();
        let asked = serde_json::json!({"id": id, "rows": rows});
        me.ask("AnswerSolution", &asked.to_string())
    };
    let (status, body) = answer(&priced.id);
    assert_eq!(status, StatusCode::OK, "{body}");
    let got = json(&body);
    assert_eq!(got["main"], "total");
    let first = serde_json::json!({"price": "10", "total": "30"});
    assert_eq!(got["answers"][0]["values"], first, "{got}");
    assert_eq!(got["answers"][1]["values"]["price"], "", "{got}");

    // The standard API.
    let at = format!("/api/v2/solutions/{}/answers", priced.id);
    let sent = serde_json::json!({"rows": rows}).to_string();
    let got = http(rust.addr, Method::Post, &at, sent.as_bytes(), &headers);
    assert_eq!(got.status, 200, "{}", got.text());
    let got = json(got.text());
    let first = &got["data"][0];
    assert_eq!((&first["price"], &first["total"]), (&10.into(), &30.into()));

    // Asked by another solution, it says the same.
    let (status, body) = answer(&asks.id);
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(json(&body)["answers"][0]["values"]["Cost"], "30");

    // Without its file it says what to do about it.
    std::fs::remove_file(&file).unwrap();
    let (status, body) = answer(&priced.id);
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    assert_eq!(
        json(&body)["message"],
        "The list Prices can't be read: The file for Prices is gone. Upload it again"
    );
}

/// What an app asks reads only the lists that the steps name, and those only
/// once for as long as they stay the same.
#[test]
fn answers_read_the_lists_they_need_and_each_once() {
    let url = url_of_test();
    if url.is_empty() {
        return;
    }
    let _one_at_a_time = serial();
    let (db, home, cookie) = desk(&url, "Once");
    let steps = serde_json::json!({
        // Of the second there is no file.
        "lists": [{"name": "Prices"}, {"name": "Notes"}],
        "joins": [{"list": "Prices", "column": "plan", "bring": ["price"]}],
        "combines": [{"name": "total", "math": "price * n"}],
    });
    let mut priced = solution(&home.id, "priced", "2026-03-01T00:00:00Z", steps);
    priced.insert(&db).unwrap();
    let file = keep_list(&priced, "list-prices.csv", "plan,price\ngold,10\n");
    let rust = server(url);
    let me = Caller {
        a: rust.addr,
        headers: [("cookie", &cookie), ("user-agent", CHROME)],
    };
    let asked =
        serde_json::json!({"id": priced.id, "rows": [{"fields": {"plan": "gold", "n": "3"}}]});
    let total = || {
        let got = me.ok("AnswerSolution", &asked.to_string());
        got["answers"][0]["values"]["total"].clone()
    };
    assert_eq!(total(), "30");
    rewrite(&file, "plan,price\ngold,20\n");
    assert_eq!(total(), "30");
    keep_list(&priced, "list-prices.csv", "plan,price\ngold,50\n");
    assert_eq!(total(), "150");
}

/// The page of solutions is asked for every few seconds while one runs, so it
/// says how many rows a long list has only once that is known.
#[test]
fn a_page_of_solutions_reads_no_long_list() {
    let url = url_of_test();
    if url.is_empty() {
        return;
    }
    let _one_at_a_time = serial();
    let (db, home, cookie) = desk(&url, "Long");
    let steps = serde_json::json!({"lists": [{"name": "Prices"}]});
    let mut priced = solution(&home.id, "priced", "2026-03-01T00:00:00Z", steps);
    priced.insert(&db).unwrap();
    let rows = "gold,10\n".repeat(10_000);
    let file = keep_list(&priced, "list-prices.csv", &format!("plan,price\n{rows}"));
    let rust = server(url);
    let me = Caller {
        a: rust.addr,
        headers: [("cookie", &cookie), ("user-agent", CHROME)],
    };
    // The columns of the list and how many rows it has.
    let said = |sol: &serde_json::Value| {
        let list = &sol["steps"]["lists"][0];
        (list["columns"].clone(), list["rowsCount"].clone())
    };
    let on_page = || said(&me.ok("ListSolutions", "{}")["solutions"][0]);
    let get = serde_json::json!({"id": priced.id}).to_string();
    let alone = || said(&me.ok("GetSolution", &get)["solution"]);

    let columns = serde_json::json!(["plan", "price"]);
    assert_eq!(on_page(), (columns.clone(), serde_json::Value::Null));
    assert_eq!(alone(), (columns.clone(), "10000".into()));
    rewrite(&file, &format!("PLAN,PRICE\n{rows}"));
    assert_eq!(on_page(), (columns.clone(), "10000".into()));
    assert_eq!(alone(), (columns, "10000".into()));
}

/// Whoever builds a solution is told what others add to a list, for which
/// only the columns of their own lists are read.
#[test]
fn a_check_reads_no_rows_of_the_lists_of_others() {
    let url = url_of_test();
    if url.is_empty() {
        return;
    }
    let _one_at_a_time = serial();
    let (db, home, cookie) = desk(&url, "Checked");
    let steps = serde_json::json!({
        "lists": [{"name": "Prices"}],
        "joins": [{"list": "Prices", "column": "plan", "bring": ["price"]}],
        "combines": [{"name": "total", "math": "price * n"}],
    });
    let mut priced = solution(&home.id, "priced", "2026-03-01T00:00:00Z", steps);
    priced.insert(&db).unwrap();
    // It has more rows than are read of any list.
    let rows = "a,1\n".repeat(1_000_001);
    keep_list(&priced, "list-prices.csv", &format!("plan,price\n{rows}"));
    let rust = server(url);
    let me = Caller {
        a: rust.addr,
        headers: [("cookie", &cookie), ("user-agent", CHROME)],
    };
    let csv = base64::engine::general_purpose::STANDARD.encode("plan,n\na,2\n");
    let asked = serde_json::json!({"rows": {"csv": csv}, "solutionIds": [priced.id]});
    let got = me.ok("CheckSolution", &asked.to_string());
    let fit = &got["fits"][0];
    assert_eq!(fit["found"], serde_json::json!(["plan", "n"]), "{fit}");
    assert_eq!(fit["adds"], serde_json::json!(["price"]), "{fit}");
}

/// A saved connection to a PostgreSQL database; returns its id.
fn connection(db: &PgDb, team: &str, name: &str) -> String {
    let id = id();
    let sealed = SecretBox::new(&KEY).seal("pw", &format!("connections.secret:{id}"));
    let settings =
        serde_json::json!({"host": "db.example.com", "database": "shop", "user": "reader"});
    let mut saved = tables::Connection {
        id: id.clone(),
        create_time: at("2026-01-02T00:00:00Z"),
        name: name.into(),
        team_id: Some(team.into()),
        kind: "postgres".into(),
        settings,
        secret: sealed.unwrap(),
        check_time: None,
        check_ok: false,
        check_message: String::new(),
        created_by: String::new(),
    };
    saved.insert(db).unwrap();
    id
}

fn forecast(team: &str, name: &str) -> tables::VisitForecast {
    tables::VisitForecast {
        id: id(),
        create_time: at("2026-03-01T00:00:00Z"),
        name: name.into(),
        team_id: Some(team.into()),
        driver: String::new(),
        dsn: String::new(),
        orders_query: String::new(),
        visits_query: String::new(),
        findings: serde_json::json!({}),
        chance_job_id: String::new(),
        amount_job_id: String::new(),
        chance_model_id: String::new(),
        amount_model_id: String::new(),
        error: String::new(),
        created_by: String::new(),
        taught_at: None,
        teaches: 0,
        repeat_seconds: 0,
        next_run: None,
        history_months: 0,
        proof: serde_json::json!({}),
        connection_id: String::new(),
        promos_query: String::new(),
        days_off_query: String::new(),
        question: String::new(),
        recent_days: 0,
        longer_days: 0,
        average_days: 0,
        ahead_days: 0,
        spec: serde_json::json!({}),
    }
}

/// Whatever a solution reads and asks has its name, on the page of all of them
/// too, unless it is gone or another team's.
#[test]
fn what_a_solution_uses_is_shown_by_its_name() {
    let url = url_of_test();
    if url.is_empty() {
        return;
    }
    let _one_at_a_time = serial();
    let (db, home, cookie) = desk(&url, "Named");
    let away = team(&db, "Elsewhere");
    let day = "2026-03-01T00:00:00Z";
    let shop = connection(&db, &home.id, "Shop");
    let mut churn = dataset(&home.id, "churn", 1, day);
    churn.insert(&db).unwrap();
    let none = serde_json::json!({});
    let mut plain = solution(&home.id, "plain", day, none.clone());
    plain.insert(&db).unwrap();
    let mut other = solution(&away.id, "other", day, none);
    other.insert(&db).unwrap();
    let (mut orders, mut others) = (forecast(&home.id, "orders"), forecast(&away.id, "others"));
    orders.insert(&db).unwrap();
    others.insert(&db).unwrap();
    let (mut forest, mut far) = (
        model(&home.id, "forest", "", ""),
        model(&away.id, "far", "", ""),
    );
    forest.insert(&db).unwrap();
    far.insert(&db).unwrap();
    let steps = serde_json::json!({
        "lists": [
            {"name": "A", "connection_id": shop, "query": "select 1"},
            {"name": "B", "connection_id": id(), "query": "select 1"},
            {"name": "C", "dataset_id": churn.id},
            {"name": "D", "solution_id": plain.id},
            {"name": "E", "solution_id": other.id},
        ],
        "questions": [
            {"label": "a", "forecast_id": orders.id},
            {"label": "b", "forecast_id": others.id},
            {"label": "c", "model_id": forest.id},
            {"label": "d", "model_id": far.id},
            {"label": "e", "solution_id": plain.id},
            {"label": "f", "solution_id": other.id},
        ],
    });
    let mut uses = solution(&home.id, "uses", "2026-03-02T00:00:00Z", steps);
    (uses.driver, uses.connection_id) = ("postgres".into(), shop);
    uses.insert(&db).unwrap();

    let rust = server(url);
    let me = Caller {
        a: rust.addr,
        headers: [("cookie", &cookie), ("user-agent", CHROME)],
    };
    let get = serde_json::json!({"id": uses.id}).to_string();
    let page = me.ok("ListSolutions", "{}")["solutions"][0].take();
    for sol in [page, me.ok("GetSolution", &get)["solution"].take()] {
        assert_eq!(
            (&sol["name"], &sol["sourceDetail"]),
            (&"uses".into(), &"Shop".into())
        );
        let words = |of: &serde_json::Value, word: &str| of[word].as_str().unwrap_or("").to_owned();
        let lists = sol["steps"]["lists"].as_array().unwrap();
        let lists: Vec<_> = lists.iter().map(|l| words(l, "sourceDetail")).collect();
        assert_eq!(lists, ["Shop", "", "churn", "plain", "a deleted solution"]);
        let asked = sol["steps"]["questions"].as_array().unwrap();
        let asked = asked
            .iter()
            .map(|q| [words(q, "answers"), words(q, "modelName")]);
        let want = [
            ["forecast", "orders"],
            ["forecast", ""],
            ["label", "forest"],
            ["", ""],
            ["solution", "plain"],
            ["solution", ""],
        ];
        assert_eq!(asked.collect::<Vec<_>>(), want);
    }
}

/// A run adds the rows of one list and the columns of another, as they are
/// when it begins, and isn't held up by one that no step uses.
#[test]
fn a_run_reads_the_lists_its_steps_use() {
    use mimir_server::background::start::{Loops, FINISH};
    use mimir_server::solutions::runner;

    let url = url_of_test();
    if url.is_empty() {
        return;
    }
    let _one_at_a_time = serial();
    let (db, _home, cookie) = desk(&url, "Runs");
    // What other tests left waiting would run first.
    let left = tables::SolutionRun::query().filter(tables::SolutionRun::STATUS.le(2));
    left.delete(&db).unwrap();
    let mut loops = Loops::default();
    let shared = shared(url.clone());
    loops.own("solutions", &shared, runner::serve).unwrap();
    let rust = server(url);
    let me = Caller {
        a: rust.addr,
        headers: [("cookie", &cookie), ("user-agent", CHROME)],
    };
    let csv = |csv: &str| {
        let csv = base64::engine::general_purpose::STANDARD.encode(csv);
        serde_json::json!({"csv": csv})
    };
    let steps = |lists: serde_json::Value| {
        serde_json::json!({
            "lists": lists,
            "joins": [{"list": "Prices", "column": "plan", "bring": ["price"]}],
            "adds": [{"list": "More"}],
            "combines": [{"name": "total", "math": "price * n"}],
        })
    };
    // The rows of its result once it has run.
    let ran = |sol: &serde_json::Value| {
        let get = serde_json::json!({"id": sol["id"]}).to_string();
        for _ in 0..1000 {
            let mut got = me.ok("GetSolution", &get);
            match got["solution"]["latest"]["status"].as_str() {
                Some("JOB_STATUS_SUCCEEDED") => return got["sample"].take(),
                Some("JOB_STATUS_FAILED") => panic!("{got}"),
                _ => std::thread::sleep(Duration::from_millis(10)),
            }
        }
        panic!("it never ran");
    };
    let new = serde_json::json!({
        "name": "Orders",
        "rows": csv("plan,n\ngold,3\n"),
        "steps": steps(serde_json::json!([
            {"name": "Prices", "rows": csv("Plan,price\nGOLD,10\nsilver,5\n")},
            {"name": "More", "rows": csv("N,plan\n2,silver\n")},
            {"name": "Notes", "rows": csv("note\nx\n")},
        ])),
    });
    let made = me.ok("CreateSolution", &new.to_string())["solution"].take();
    // How many of each, what one costs and what they cost together.
    let want = |gold: [&str; 3], silver: [&str; 3]| {
        let row = |plan: &str, [n, price, total]: [&str; 3]| serde_json::json!({"values": [plan, n, price, total, ""]});
        serde_json::json!([row("gold", gold), row("silver", silver)])
    };
    assert_eq!(ran(&made), want(["3", "10", "30"], ["2", "5", "10"]));

    let folder = test_data()
        .join("solutions")
        .join(made["id"].as_str().unwrap());
    std::fs::remove_file(folder.join("list-notes.csv")).unwrap();
    let mut run = serde_json::json!({"id": made["id"]});
    me.ok("RunSolution", &run.to_string());
    assert_eq!(ran(&made), want(["3", "10", "30"], ["2", "5", "10"]));
    run["file"] = csv("plan,n\ngold,4\n")["csv"].take();
    me.ok("StartSolutionRun", &run.to_string());
    assert_eq!(ran(&made), want(["4", "10", "40"], ["2", "5", "10"]));

    // A list sent anew is read anew, for answers too.
    let changed = serde_json::json!({
        "id": made["id"],
        "name": "Orders",
        "steps": steps(serde_json::json!([
            {"name": "Prices", "rows": csv("Plan,price\nGOLD,20\nsilver,7\n")},
            {"name": "More"},
        ])),
    });
    me.ok("UpdateSolution", &changed.to_string());
    assert_eq!(ran(&made), want(["3", "20", "60"], ["2", "7", "14"]));
    let asked =
        serde_json::json!({"id": made["id"], "rows": [{"fields": {"plan": "Silver", "n": "1"}}]});
    let got = me.ok("AnswerSolution", &asked.to_string());
    assert_eq!(got["answers"][0]["values"]["total"], "7", "{got}");
    loops.finish(FINISH);
}
