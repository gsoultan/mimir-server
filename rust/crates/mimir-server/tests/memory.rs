// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! How much memory the server takes for a big table, a big query and an odd
//! answer of a web API. It is all one test, so that nothing else runs beside
//! what it measures.
#![cfg(target_os = "linux")]
#![allow(clippy::unwrap_used, clippy::panic)]

mod common;
mod stub;

use base64::Engine as _;
use common::*;
use mimir_server::memguard::Guard;
use serde_json::{json, Value};
use stub::Say;

/// What the system says of this process's memory, in megabytes.
fn held(what: &str) -> u64 {
    let all = std::fs::read_to_string("/proc/self/status").unwrap();
    let line = all.lines().find_map(|l| l.strip_prefix(what)).unwrap();
    let kb = line.trim().trim_end_matches(" kB");
    kb.parse::<u64>().unwrap() >> 10
}

/// Someone who may do everything, and a server.
struct Desk {
    db: PgDb,
    team: tables::Team,
    cookie: String,
    server: Running,
}

impl Desk {
    fn ask(&self, method: &str, body: &Value) -> (u16, Value) {
        let headers = [("cookie", self.cookie.as_str()), ("user-agent", CHROME)];
        let (status, body) = call(self.server.addr, method, &body.to_string(), &headers);
        (status.as_u16(), json(&body))
    }

    /// What a call answers that may take `most` megabytes. Now and then the
    /// allocator holds on to more than was asked of it, so one that took too
    /// much is asked twice more.
    fn asked(&self, most: u64, method: &str, body: &Value) -> (u16, Value) {
        let mut tries = Vec::new();
        loop {
            // 5 forgets the most it ever held.
            std::fs::write("/proc/self/clear_refs", "5").unwrap();
            let before = held("VmRSS:");
            let got = self.ask(method, body);
            let took = held("VmHWM:").saturating_sub(before);
            if took < most {
                return got;
            }
            tries.push(took);
            assert!(tries.len() < 3, "{method} took {tries:?} MB");
        }
    }

    fn ok(&self, most: u64, method: &str, body: &Value) -> Value {
        let (status, out) = self.asked(most, method, body);
        assert_eq!(status, 200, "{method}: {out}");
        out
    }

    /// Why a call is refused.
    fn no(&self, most: u64, method: &str, body: &Value) -> String {
        let (status, out) = self.asked(most, method, body);
        assert_ne!(status, 200, "{method}: {out}");
        out["message"].as_str().unwrap().to_owned()
    }

    fn saved(&self, name: &str, kind: &str, settings: &Value, secret: &str) -> Value {
        let new = json!({"name": name, "kind": kind, "settings": settings, "secret": secret});
        let (status, made) = self.ask("ConnectionService/CreateConnection", &new);
        assert_eq!(status, 200, "{made}");
        json!({"connectionId": made["connection"]["id"]})
    }

    /// A table whose file holds `csv`.
    fn table(&self, name: &str, target: &str, csv: &str) -> tables::Dataset {
        let mut d = dataset(&self.team.id, name, 1, "2026-02-01T00:00:00Z");
        d.target = target.into();
        d.columns = json!([]);
        d.insert(&self.db).unwrap();
        let dir = test_data().join("datasets");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join(format!("{}.csv", d.id)), csv).unwrap();
        d
    }
}

fn b64(b: &str) -> String {
    base64::engine::general_purpose::STANDARD.encode(b)
}

#[test]
fn big_tables_and_queries_take_little_memory() {
    let url = url_of_test();
    if url.is_empty() {
        return;
    }
    let _guard = Guard::new(1 << 30, "tests").rules();
    let db = PgDb::connect(&url).unwrap();
    let team = team(&db, "Memory");
    let admin = user(&db, &team.id, &format!("{}@example.com", id()), 3, "");
    let cookie = session(&db, &admin).1;
    let server = server(url.clone());
    let desk = Desk {
        db,
        team,
        cookie,
        server,
    };
    // What a call takes beside a table: its request, batches of rows, and what
    // the client and the server set up for it.
    const FEW: u64 = 60;
    let reviews = |n: usize| {
        let review = |i: usize| {
            let (stars, left) = (i % 5, if i.is_multiple_of(3) { "yes" } else { "no" });
            format!("{stars},order {i} came late but in one piece,{left}\n")
        };
        let rows: String = (0..n).map(review).collect();
        let csv = b64(&format!("stars,review,left\n{rows}"));
        json!({"name": "Reviews", "kind": "DATASET_KIND_TABLE", "csv": csv, "target": "left"})
    };
    // What a server makes once, for its first table, isn't counted.
    desk.ok(u64::MAX, "DatasetService/CreateDataset", &reviews(50));

    // A column of short reviews makes a thousand numbers of each row: 120 MB
    // of these, which only learning from them needs.
    let made = desk.ok(FEW, "DatasetService/CreateDataset", &reviews(30_000));
    assert_eq!(made["dataset"]["rows"], "30000", "{made}");
    let same = json!({"datasetId": made["dataset"]["id"]});
    let checked = desk.ok(FEW, "DatasetService/CheckDataset", &same);
    assert_eq!(checked["check"]["rows"], made["check"]["rows"]);

    // Half a megabyte of commas is half a million columns, which are 200 MB
    // looked at one by one.
    let commas = format!("a,b\n1,2\n{}\n3,4\n", ",".repeat(1 << 19));
    let upload =
        |csv: &str| json!({"name": "Commas", "kind": "DATASET_KIND_TABLE", "csv": b64(csv)});
    let head = commas.trim_start_matches("a,b\n1,2\n");
    for csv in [head, &commas] {
        desk.no(FEW, "DatasetService/CreateDataset", &upload(csv));
        desk.asked(FEW, "DatasetService/ProfileData", &json!({"csv": b64(csv)}));
    }
    // The same line in a table there is.
    let odd = json!({"id": desk.table("odd", "b", &commas).id});
    let page = desk.ok(FEW, "DatasetService/ListDatasetRows", &odd);
    assert_eq!(page["rows"][0], json!({"values": ["1", "2"]}), "{page}");
    desk.ok(FEW, "DatasetService/GetDataset", &odd);
    desk.asked(FEW, "DatasetService/ProfileDataset", &odd);

    // A wide table is looked over a few columns at a time: it has 300,000
    // different values, and each one kept takes many times its text.
    const WIDE: usize = 256;
    let mut csv: String = (0..WIDE).map(|c| format!("c{c},")).collect();
    csv.push_str("left\n");
    for i in 0..1200 {
        let cells = (i * WIDE..).take(WIDE).map(|n| format!("{n},"));
        csv.extend(cells);
        csv.push_str(if i % 3 == 0 { "yes\n" } else { "no\n" });
    }
    let wide = json!({"id": desk.table("wide", "left", &csv).id});
    let profile = desk.ok(14, "DatasetService/ProfileDataset", &wide)["profile"].take();
    assert_eq!(profile["columns"].as_array().unwrap().len(), WIDE + 1);

    // Trying a query shows five rows of it, and holds no more.
    let dsn = with_database(&url, "postgres");
    let stock = desk.saved("Stock", "postgres", &json!({"raw": true}), &dsn);
    let cells = ["n"; 20].join(", ");
    let many = format!("select {cells} from generate_series(1, 100000) n");
    let tried = json!({"connection": stock, "query": many});
    let tried = desk.ok(FEW, "DatasetService/TestQuery", &tried);
    assert_eq!(tried["rows"], "100000");
    assert_eq!(tried["sample"].as_array().unwrap().len(), 5);

    // One that gives more than a table may have is stopped there, and one to
    // score at a sixteenth of the server's memory.
    let much = "select n as sales, repeat('x', 8000) as note from generate_series(1, 20000) n";
    let too_big = "The query gives more than 64 MB. Pick fewer rows or columns.";
    let most = 64 + FEW;
    let forest = model(&desk.team.id, "forest", "", "");
    forest.clone().insert(&desk.db).unwrap();
    let scored = json!({"modelId": forest.id, "connection": stock, "query": much});
    assert_eq!(
        desk.no(most, "ScoringService/CreateScoring", &scored),
        too_big
    );
    let steps = json!({"combines": [{"name": "Twice", "math": "sales * 2"}]});
    let solved = json!({"rows": {"connection": stock, "query": much}, "steps": steps});
    assert_eq!(
        desk.no(most, "SolutionService/TrySolution", &solved),
        too_big
    );
    let mut listed = json!({"rows": {"csv": b64("sales\n1\n")}, "steps": steps});
    listed["steps"]["lists"] =
        json!([{"name": "Notes", "rows": {"connection": stock, "query": much}}]);
    let why = desk.no(most, "SolutionService/TrySolution", &listed);
    assert_eq!(
        why,
        "The query for Notes gives more than 64 MB. Pick fewer rows or columns."
    );

    // An object in an object in an object: each level's name would begin with
    // all of those above it, 180 MB of them here.
    let deep = |levels: usize, name: usize| {
        let open = format!("{{\"{}\":", "n".repeat(name)).repeat(levels);
        format!("[{{\"id\":1,\"more\":{open}1{}}}]", "}".repeat(levels))
    };
    let at = stub::serve(move |got| {
        let body = match got.path.as_str() {
            "/v1/deep" => deep(600, 1000),
            _ => format!("{}{}", "[".repeat(100_000), "]".repeat(100_000)),
        };
        Say::ok(body).header("content-type", "application/json")
    });
    let settings = json!({"address": format!("http://{at}/v1"), "auth": "key", "keyIn": "header", "keyName": "X-Key"});
    let api = desk.saved("API", "webapi", &settings, "tok");
    let asked = |path: &str| json!({"connection": api, "query": path});
    let tried = desk.ok(FEW, "DatasetService/TestQuery", &asked("deep"));
    assert_eq!(
        (&tried["rows"], &tried["columns"][0]),
        (&json!("1"), &json!("id"))
    );
    let why = desk.no(FEW, "DatasetService/TestQuery", &asked("deeper"));
    assert!(why.contains("max depth"), "{why}");
    forest.delete(&desk.db).unwrap();
}
