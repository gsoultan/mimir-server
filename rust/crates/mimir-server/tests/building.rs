// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! Solutions built, run in the background and asked by apps, against a real
//! database and a model the Go server taught. Needs MIMIR_TEST_DATABASE_URL;
//! without it each test passes untried.
#![allow(clippy::unwrap_used, clippy::panic)]

mod common;

use base64::Engine as _;
use common::taught::{csv_of, taught, Taught};
use common::*;
use kinetio_http::Method;
use mimir_server::background::start::{Loops, FINISH};
use mimir_server::solutions::{queue, runner, schedule, store};
use serde_json::{json as j, Value};

/// A team with someone who may do everything, a server, and its runner of
/// solutions.
struct House {
    db: PgDb,
    team: tables::Team,
    cookie: String,
    server: Running,
    loops: Option<Loops>,
}

impl Drop for House {
    fn drop(&mut self) {
        if let Some(loops) = self.loops.take() {
            loops.finish(FINISH);
        }
    }
}

/// Runs of tests before this one that were cut short.
fn clear(db: &PgDb) {
    tables::SolutionRun::query()
        .filter(tables::SolutionRun::STATUS.le(2))
        .delete(db)
        .unwrap();
}

fn house(name: &str, running: bool) -> Option<House> {
    let url = url_of_test();
    if url.is_empty() {
        return None;
    }
    let db = PgDb::connect(&url).unwrap();
    clear(&db);
    let team = team(&db, name);
    let who = user(&db, &team.id, &format!("b{}@example.com", id()), 3, "");
    let (_, cookie) = session(&db, &who);
    let mut loops = Loops::default();
    if running {
        loops
            .own("solutions", &shared(url.clone()), runner::serve)
            .unwrap();
    }
    Some(House {
        db,
        team,
        cookie,
        server: server(url),
        loops: Some(loops),
    })
}

impl House {
    fn ask(&self, method: &str, body: &Value) -> (u16, Value) {
        let headers = [("cookie", self.cookie.as_str()), ("user-agent", CHROME)];
        let method = format!("SolutionService/{method}");
        let (status, body) = call(self.server.addr, &method, &body.to_string(), &headers);
        (status.as_u16(), json(&body))
    }

    /// What a call that works answers.
    fn ok(&self, method: &str, body: &Value) -> Value {
        let (status, out) = self.ask(method, body);
        assert_eq!(status, 200, "{method}: {out}");
        out
    }

    /// Why a call is refused: its code and message.
    fn no(&self, method: &str, body: &Value) -> (String, String) {
        let (status, out) = self.ask(method, body);
        assert_ne!(status, 200, "{method}: {out}");
        let text = |k: &str| out[k].as_str().unwrap().to_owned();
        (text("code"), text("message"))
    }

    fn http(&self, method: Method, path: &str, body: &[u8], kind: &str) -> Got {
        let headers = [
            ("cookie", self.cookie.as_str()),
            ("user-agent", CHROME),
            ("content-type", kind),
        ];
        http(self.server.addr, method, path, body, &headers)
    }

    fn get(&self, path: &str) -> Got {
        self.http(Method::Get, path, b"", "")
    }

    /// The solution once its newest run ended.
    fn wait(&self, id: &str) -> Value {
        for _ in 0..1000 {
            let got = self.ok("GetSolution", &j!({"id": id}));
            let status = got["solution"]["latest"]["status"].as_str().unwrap_or("");
            if !["", "JOB_STATUS_QUEUED", "JOB_STATUS_RUNNING"].contains(&status) {
                return got;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        panic!("solution {id} never finished");
    }
}

fn b64(b: &str) -> String {
    base64::engine::general_purpose::STANDARD.encode(b)
}

fn strs(v: &Value) -> Vec<&str> {
    let all = v.as_array().map_or(&[][..], Vec::as_slice);
    all.iter().map(|s| s.as_str().unwrap()).collect()
}

/// A customers list the model reads two columns of by other names: how
/// many seats the third has can't be read. The label Go gave each, too.
fn customers(m: &Taught) -> (Vec<String>, Vec<Vec<String>>, Vec<&'static str>) {
    let mut header = vec!["customer".to_owned()];
    header.extend(m.header.iter().map(|h| match h.as_str() {
        "monthly_spend" => "spend".to_owned(),
        "plan" => "tier".to_owned(),
        h => h.to_owned(),
    }));
    let rows = m.asked.iter().enumerate().map(|(i, (cells, _))| {
        let mut row = vec![format!("C{i}")];
        row.extend(cells.iter().cloned());
        row
    });
    let mut rows: Vec<Vec<String>> = rows.collect();
    let seats = header.iter().position(|h| h == "seats").unwrap();
    rows[2][seats] = "many".into();
    let labels = m
        .asked
        .iter()
        .map(|(_, out)| if out[1] > out[0] { "yes" } else { "no" });
    (header, rows, labels.collect())
}

fn steps(model: &str) -> Value {
    j!({
        "questions": [{
            "modelId": model, "label": "Renewal",
            "matches": {"monthly_spend": "spend", "plan": "tier"},
        }],
        "combines": [
            {"name": "Sure", "math": "[Renewal confidence] * 100"},
            {"name": "Do next", "otherwise": "Skip", "rules": [
                {"label": "Call", "column": "Renewal", "op": "equal", "value": "no"},
                {"label": "Look", "column": "late_payments_12m", "op": "over", "value": "-1"},
            ]},
        ],
    })
}

/// The lines of a CSV without quotes.
fn lines(b: &Got) -> Vec<Vec<String>> {
    let cells = |l: &str| l.split(',').map(str::to_owned).collect();
    b.text().lines().map(cells).collect()
}

#[test]
fn a_solution_is_tried_kept_run_and_asked() {
    let _one = serial();
    let Some(h) = house("Builders", true) else {
        return;
    };
    let m = taught(&h.db, &h.team.id, "Renewals", "table-linear");
    let model = m.model.id.as_str();
    let (header, rows, labels) = customers(&m);
    let csv = csv_of(&header, &rows);
    let list = j!({"csv": b64(&csv)});
    let steps = steps(model);

    let tried = h.ok("TrySolution", &j!({"rows": list, "steps": steps}));
    let mut want: Vec<&str> = header.iter().map(String::as_str).collect();
    let wide = want.len();
    want.extend([
        "Renewal",
        "Renewal confidence",
        "Sure",
        "Do next",
        "problem",
    ]);
    assert_eq!(strs(&tried["columns"]), want);
    assert_eq!(strs(&tried["resultColumns"]), want);
    assert_eq!((&tried["added"], &tried["read"]), (&j!(5), &j!(20)));
    let answered = tried["rows"].as_array().unwrap();
    assert_eq!(answered.len(), 20);
    assert_eq!(tried["result"].as_array().unwrap().len(), 20);
    for (i, row) in answered.iter().enumerate() {
        let row = strs(&row["values"]);
        let next = if labels[i] == "no" { "Call" } else { "Look" };
        if i == 2 {
            // A row a question can't read says why, and the rules still run.
            assert_eq!((row[wide], row[wide + 2]), ("", ""));
            assert_eq!(row[wide + 3], "Look");
            assert!(row[wide + 4].starts_with("Renewal: "), "{row:?}");
        } else {
            let said = (row[wide], row[wide + 3], row[wide + 4]);
            assert_eq!(said, (labels[i], next, ""), "{i}");
        }
    }

    // Math over a column that isn't there, a result that ranks by one, and
    // steps without a question.
    let mut bad = steps.clone();
    bad["combines"] = j!([{"name": "X", "math": "nope * 2"}]);
    let (code, why) = h.no("TrySolution", &j!({"rows": list, "steps": bad}));
    assert_eq!(code, "invalid_argument");
    assert!(why.contains("nope"), "{why}");
    let mut bad = steps.clone();
    let sums = (0..501).map(|i| j!({"name": format!("Sum {i}"), "math": "1"}));
    bad["combines"] = sums.collect();
    let (code, why) = h.no("TrySolution", &j!({"rows": list, "steps": bad}));
    assert_eq!(code, "invalid_argument");
    assert_eq!(why, "A solution can have up to 500 combined answers.");
    let mut bad = steps.clone();
    bad["result"] = j!({"shape": "ranked", "by": "nope"});
    let (code, why) = h.no("TrySolution", &j!({"rows": list, "steps": bad}));
    assert_eq!(code, "invalid_argument");
    assert!(why.contains("nope") && why.ends_with('.'), "{why}");
    let empty = j!({"name": "Empty", "rows": list, "steps": {}});
    let (_, why) = h.no("CreateSolution", &empty);
    assert_eq!(
        why,
        "Add a question, or a step that puts the columns together."
    );

    // Kept with customer as its id and a few columns, it runs over every
    // row.
    let mut made = steps.clone();
    let result = j!({"key": "customer", "main": "Do next", "keep": ["spend", "Sure"]});
    made["result"] = result;
    let new = j!({"name": " Renewals ", "about": "a customer", "rows": list, "steps": made});
    let sol = &h.ok("CreateSolution", &new)["solution"];
    let id = sol["id"].as_str().unwrap();
    assert_eq!(sol["latest"]["source"], "saved");
    let got = h.wait(id);
    let sol = &got["solution"];
    let run = &sol["result"];
    let kept = ["customer", "spend", "Sure", "Do next"];
    assert_eq!(sol["latest"]["status"], "JOB_STATUS_SUCCEEDED", "{got}");
    assert_eq!(strs(&run["columns"]), kept);
    let counts = ["rows", "results", "keys", "failed"].map(|k| run[k].to_string());
    assert_eq!(counts, ["24", "24", "24", "1"].map(|n| format!("\"{n}\"")));
    assert_eq!(sol["steps"]["questions"][0]["modelName"], "Renewals");
    let at = format!("/api/solutions/{id}");
    let res = lines(&h.get(&format!("{at}/results")));
    assert_eq!(
        (res.len(), res[0].as_slice()),
        (25, &kept.map(str::to_owned)[..])
    );
    for (i, row) in res.iter().skip(1).enumerate().filter(|(i, _)| *i != 2) {
        let next = if labels[i] == "no" { "Call" } else { "Look" };
        assert_eq!(
            (row[0].as_str(), row[3].as_str()),
            (format!("C{i}").as_str(), next)
        );
    }
    let all = lines(&h.get(&format!("{at}/results?rows=all")));
    assert_eq!(all[0], want);
    let one = h.get(&format!("{at}/results/C5"));
    assert_eq!((one.status, &json(one.text())["key"]), (200, &j!("C5")));
    assert_eq!(h.get(&format!("{at}/results/C99")).status, 404);

    // An app sends rows and gets every answer back, the main one named.
    let mut fields: serde_json::Map<String, Value> = header
        .iter()
        .zip(&rows[0])
        .map(|(h, c)| (h.clone(), j!(c)))
        .collect();
    let out = h.ok(
        "AnswerSolution",
        &j!({"id": id, "rows": [{"fields": fields}]}),
    );
    let a = &out["answers"][0];
    assert_eq!(
        (&out["main"], &a["values"]["Renewal"]),
        (&j!("Do next"), &j!(labels[0]))
    );
    assert!(a["problem"].as_str().unwrap_or("").is_empty(), "{a}");
    let (_, why) = h.no("AnswerSolution", &j!({"id": id}));
    assert_eq!(why, "Send at least one row.");
    let cells = (0..1002).map(|i| (format!("c{i}"), j!("x")));
    let cells: serde_json::Map<String, Value> = cells.collect();
    let (code, why) = h.no(
        "AnswerSolution",
        &j!({"id": id, "rows": [{"fields": cells}]}),
    );
    assert_eq!(code, "invalid_argument");
    assert_eq!(
        why,
        "These rows have more than 1001 different columns. Send only the ones the solution needs."
    );
    // The standard API takes them as they are, numbers too.
    fields.insert("nps".into(), j!(12));
    let sent = j!({"rows": [fields, {"seats": "many"}]}).to_string();
    let at2 = format!("/api/v2/solutions/{id}");
    let got = h.http(
        Method::Post,
        &format!("{at2}/answers"),
        sent.as_bytes(),
        "application/json",
    );
    let out = json(got.text());
    assert_eq!((got.status, &out["meta"]["rows"]), (200, &j!(2)), "{out}");
    // Its values are all yes or no, so the API calls it a boolean.
    assert_eq!(out["data"][0]["renewal"], labels[0] == "yes");
    assert!(out["data"][0]["renewalConfidence"].is_number());
    assert_eq!(out["data"][0]["problem"], Value::Null);
    let why = out["data"][1]["problem"].as_str().unwrap();
    assert!(why.starts_with("Renewal: "), "{why}");
    let got = h.http(
        Method::Post,
        &format!("{at2}/answers"),
        b"[]",
        "application/json",
    );
    assert_eq!(
        (got.status, &json(got.text())["error"]["code"]),
        (400, &j!("invalid_argument"))
    );

    // A whole new list, as an Excel file, a CSV and in a form: each runs
    // beside the saved rows, and the newest result is the last one's.
    let book = h.get(&format!("{at}/results?rows=all&format=xlsx")).body;
    let some = csv_of(&header, &rows[..2]);
    let form = format!(
        "--sep\r\nContent-Disposition: form-data; name=\"file\"; filename=\"a.csv\"\r\n\r\n{some}\r\n--sep--\r\n"
    );
    let runs = format!("{at}/runs");
    for (body, kind, count) in [
        (book.as_slice(), "application/octet-stream", "24"),
        (some.as_bytes(), "text/csv", "2"),
        (form.as_bytes(), "multipart/form-data; boundary=sep", "2"),
    ] {
        let sent = h.http(Method::Post, &runs, body, kind);
        assert_eq!(sent.status, 202, "{}", sent.text());
        let run = json(sent.text());
        assert_eq!(run["source"], "upload");
        let run = run["id"].as_str().unwrap().to_owned();
        h.wait(id);
        let done = json(h.get(&format!("{runs}/{run}")).text());
        assert_eq!(
            (&done["status"], &done["rows"]),
            (&j!("JOB_STATUS_SUCCEEDED"), &j!(count)),
            "{done}"
        );
        let res = lines(&h.get(&format!("{runs}/{run}/results")));
        assert_eq!((res[1][0].as_str(), res[2][0].as_str()), ("C0", "C1"));
        // The list itself isn't kept.
        let kept = tables::SolutionRun::find(&h.db, run).unwrap().unwrap();
        assert!(!store::input_path(&test_data().display().to_string(), &kept).exists());
    }
    assert_eq!(h.get(&format!("{at}/results/C1")).status, 200);
    assert_eq!(h.get(&format!("{at}/results/C5")).status, 404);
    // A list without what the questions read is refused at once.
    for (body, kind, why) in [
        ("customer,spend\nF,3\n", "text/csv", ""),
        (
            "",
            "text/csv",
            "Send the list: a CSV file with a header row, or an Excel workbook.",
        ),
        (
            "--sep--",
            "multipart/form-data; boundary=sep",
            "Send the list in a form field called file.",
        ),
    ] {
        let sent = h.http(Method::Post, &runs, body.as_bytes(), kind);
        assert_eq!(sent.status, 400, "{}", sent.text());
        assert!(
            why.is_empty() || json(sent.text())["message"] == why,
            "{}",
            sent.text()
        );
    }
    let again = h.ok("StartSolutionRun", &j!({"id": id, "file": b64(&some)}));
    assert_eq!(again["run"]["source"], "upload");
    h.wait(id);

    // Another solution asks this one, under a list whose tier has another
    // name; it can't be asked back.
    let other = csv.replacen(",tier,", ",level,", 1);
    let asks = j!({"questions": [
        {"solutionId": id, "label": "Check", "matches": {"tier": "level"}},
    ]});
    let list2 = j!({"csv": b64(&other)});
    let tried = h.ok("TrySolution", &j!({"rows": list2, "steps": asks}));
    let columns = strs(&tried["columns"]);
    assert_eq!(columns[wide], "Check");
    assert!(columns.contains(&"Check Sure") && columns.contains(&"Check Renewal"));
    let first = strs(&tried["rows"][0]["values"]);
    assert_eq!(first[wide], if labels[0] == "no" { "Call" } else { "Look" });
    let boxes = h.ok(
        "CreateSolution",
        &j!({"name": "Checks", "rows": list2, "steps": asks}),
    );
    let boxes = boxes["solution"]["id"].as_str().unwrap();
    let mut round = steps.clone();
    let back = j!({"solutionId": boxes, "label": "Loop"});
    round["questions"].as_array_mut().unwrap().push(back);
    let (_, why) = h.no(
        "UpdateSolution",
        &j!({"id": id, "name": "Renewals", "steps": round}),
    );
    assert!(why.contains("can't ask itself"), "{why}");
    h.wait(boxes);

    // Changed, run again, and stopped when nothing runs.
    let changed = j!({"id": id, "name": "Changed", "steps": {"questions": steps["questions"]}});
    let sol = h.ok("UpdateSolution", &changed);
    assert_eq!(sol["solution"]["name"], "Changed");
    let sol = h.wait(id);
    let columns = strs(&sol["solution"]["result"]["columns"]);
    assert_eq!(columns.len(), wide + 3, "{columns:?}");
    h.ok("RunSolution", &j!({"id": id}));
    h.wait(id);
    let (code, why) = h.no("CancelSolution", &j!({"id": id}));
    assert_eq!(
        (code.as_str(), why.as_str()),
        ("failed_precondition", "It isn't running.")
    );

    let log = audits(&h.db, &h.team.id);
    for (what, name, detail) in [
        (
            "solution.created",
            "Renewals",
            "1 questions on an uploaded file",
        ),
        (
            "solution.finished",
            "Renewals",
            "24 rows, 1 with a question not answered",
        ),
        ("solution.run", "Renewals", "a list an app sent"),
        ("solution.changed", "Changed", ""),
        ("solution.run", "Changed", "its saved rows"),
    ] {
        let one = (what.to_owned(), name.to_owned(), detail.to_owned());
        assert!(log.contains(&one), "{one:?} {log:?}");
    }
}

#[test]
fn keep_steps_leave_out_what_an_app_still_gets_answered() {
    let _one = serial();
    let Some(h) = house("Keepers", true) else {
        return;
    };
    let m = taught(&h.db, &h.team.id, "Renewals", "table-linear");
    let (mut header, rows, labels) = customers(&m);
    header[0] = "customer_id".into();
    let mut steps = steps(&m.model.id);
    let keep = j!({"kind": "keep", "when": [
        {"column": "Do next", "op": "equal", "value": "Call"},
    ]});
    steps["combines"].as_array_mut().unwrap().push(keep);
    let list = j!({"csv": b64(&csv_of(&header, &rows))});
    let new = j!({"name": "Calls", "rows": list, "steps": steps});
    let id = h.ok("CreateSolution", &new)["solution"]["id"]
        .as_str()
        .unwrap()
        .to_owned();
    let got = h.wait(&id);
    let calls = labels
        .iter()
        .enumerate()
        .filter(|(i, l)| *i != 2 && **l == "no");
    let calls: Vec<usize> = calls.map(|(i, _)| i).collect();
    let run = &got["solution"]["result"];
    assert_eq!(
        (&run["rows"], &run["results"]),
        (&j!("24"), &j!(calls.len().to_string()))
    );
    // With no id column picked, one still looks results up.
    let at = |i: usize| h.get(&format!("/api/solutions/{id}/results/C{i}")).status;
    let left = (0..rows.len()).find(|i| !calls.contains(i)).unwrap();
    assert_eq!((at(calls[0]), at(left)), (200, 404));
    let fields: serde_json::Map<String, Value> = header
        .iter()
        .zip(&rows[left])
        .map(|(h, c)| (h.clone(), j!(c)))
        .collect();
    let out = h.ok(
        "AnswerSolution",
        &j!({"id": id, "rows": [{"fields": fields}]}),
    );
    let a = &out["answers"][0];
    assert_eq!(a["values"]["Do next"], "Look");
    let why = a["problem"].as_str().unwrap();
    assert!(why.contains("leave this row out") || left == 2, "{why}");
}

#[test]
fn one_id_on_several_rows_is_asked_about_and_runs_go_after_each_other() {
    let _one = serial();
    let Some(h) = house("Followers", true) else {
        return;
    };
    let list = j!({"csv": b64("shop,sales\nA,1\nB,2\nA,5\n")});
    let steps = j!({
        "combines": [{"name": "Twice", "math": "sales * 2"}],
        "result": {"shape": "ranked", "by": "Twice", "key": "shop", "top": 2},
    });
    let first = j!({"name": "First", "rows": list, "steps": steps});
    let first = h.ok("CreateSolution", &first)["solution"]["id"]
        .as_str()
        .unwrap()
        .to_owned();
    h.wait(&first);
    let res = h.get(&format!("/api/solutions/{first}/results"));
    let rows = lines(&res);
    assert_eq!(rows.len(), 3, "{}", res.text());
    assert!(rows[1].contains(&"10".to_owned()) && rows[2].contains(&"4".to_owned()));
    // Both of A's rows are asked about: math reads more than its id.
    let run = h.ok("GetSolution", &j!({"id": first}));
    assert_eq!(run["solution"]["result"]["rows"], "3");

    // One that runs after the first, and one after that.
    let after = |name: &str, id: &str| {
        let mut steps = steps.clone();
        steps["schedule"] = j!({"after": id});
        let new = j!({"name": name, "rows": list, "steps": steps});
        let id = h.ok("CreateSolution", &new)["solution"]["id"]
            .as_str()
            .unwrap()
            .to_owned();
        h.wait(&id);
        id
    };
    let second = after("Second", &first);
    let third = after("Third", &second);
    let runs = |id: &str| {
        let all = h.ok("ListSolutionRuns", &j!({"id": id}));
        let all = all["runs"].as_array().unwrap().clone();
        let done = all.iter().filter(|r| r["status"] == "JOB_STATUS_SUCCEEDED");
        (all.len(), done.count())
    };
    let had = runs(&third);
    h.ok("RunSolution", &j!({"id": first}));
    for _ in 0..1000 {
        if runs(&third).1 > had.1 {
            break;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    assert_eq!(runs(&third).1, had.1 + 1);
    // Round and round isn't allowed.
    let mut round = steps.clone();
    round["schedule"] = j!({"after": third});
    let (_, why) = h.no(
        "UpdateSolution",
        &j!({"id": first, "name": "First", "steps": round}),
    );
    assert!(why.contains("after each other forever"), "{why}");
    for (schedule, want) in [
        (
            j!({"every": "minute"}),
            "Run it every hour, day, week, month, quarter, half year or year.",
        ),
        (
            j!({"every": "quarter", "month": 4}),
            "Pick a month of the period, or the last one.",
        ),
        (
            j!({"every": "month", "day": 32}),
            "Pick a day of the month from 1 to 31, or the last day.",
        ),
        (
            j!({"every": "day", "at": "25:00"}),
            "Give the time as HH:MM, such as 06:00.",
        ),
        (
            j!({"every": "day", "timeZone": "Mars/Base"}),
            "\"Mars/Base\" isn't a time zone.",
        ),
    ] {
        let mut bad = steps.clone();
        bad["schedule"] = schedule;
        let (_, why) = h.no(
            "UpdateSolution",
            &j!({"id": first, "name": "First", "steps": bad}),
        );
        assert_eq!(why, want);
    }

    // What a schedule says is due is queued once.
    let mut daily = steps.clone();
    daily["schedule"] = j!({"every": "day", "at": "06:00", "timeZone": "Asia/Jakarta"});
    h.ok(
        "UpdateSolution",
        &j!({"id": first, "name": "First", "steps": daily}),
    );
    h.wait(&first);
    let had = runs(&first).0;
    let data = test_data().display().to_string();
    let look = || {
        kinetio::Runtime::new().unwrap().block_on(async {
            let pg = Database::new(Some(url_of_test())).get().await.unwrap();
            let tomorrow = Utc::now() + chrono::Duration::days(1);
            schedule::run_due(&pg, &data, tomorrow).await.unwrap();
        });
        SOLUTIONS.kick();
    };
    look();
    assert_eq!(runs(&first).0, had + 1);
    h.wait(&first);
}

#[test]
fn a_run_is_stopped_while_it_waits() {
    let _one = serial();
    // No runner: what is queued stays queued.
    let Some(h) = house("Waiters", false) else {
        return;
    };
    let list = "shop,sales\nA,1\n";
    let steps = j!({"combines": [{"name": "Twice", "math": "sales * 2"}]});
    let new = j!({"name": "Waits", "rows": {"csv": b64(list)}, "steps": steps});
    let id = h.ok("CreateSolution", &new)["solution"]["id"]
        .as_str()
        .unwrap()
        .to_owned();
    let (code, why) = h.no("RunSolution", &j!({"id": id}));
    assert_eq!(
        (code.as_str(), why.as_str()),
        ("failed_precondition", "It's already waiting to run.")
    );
    let send = || h.ask("StartSolutionRun", &j!({"id": id, "file": b64(list)}));
    for _ in 0..9 {
        assert_eq!(send().0, 200);
    }
    let (_, why) = send();
    assert_eq!(
        why["message"],
        "Ten runs are already waiting; send more once some are done."
    );
    let stopped = h.ok("CancelSolution", &j!({"id": id}));
    assert_eq!(
        stopped["solution"]["latest"]["status"],
        "JOB_STATUS_CANCELLED"
    );
    let (_, why) = h.no("CancelSolution", &j!({"id": id}));
    assert_eq!(why, "It isn't running.");
    // One left running by a server that stopped waits again.
    h.ok("RunSolution", &j!({"id": id}));
    kinetio::Runtime::new().unwrap().block_on(async {
        let pg = Database::new(Some(url_of_test())).get().await.unwrap();
        let run = queue::claim(&pg).await.unwrap().unwrap();
        assert_eq!((run.solution_id.as_str(), run.status), (id.as_str(), 2));
        assert!(queue::claim(&pg).await.unwrap().is_none());
        assert!(queue::reset(&pg).await.unwrap() >= 1);
        assert_eq!(queue::claim(&pg).await.unwrap().unwrap().id, run.id);
    });
    let (code, why) = h.no(
        "UpdateSolution",
        &j!({"id": id, "name": "Waits", "steps": steps}),
    );
    assert_eq!(code, "failed_precondition");
    assert_eq!(why, "It's running. Stop it first, or wait until it's done.");
    clear(&h.db);
}

/// The server went down three times while it did this run, and would again.
#[test]
fn a_run_the_server_keeps_going_down_with_fails() {
    let _one = serial();
    let Some(mut h) = house("Down", false) else {
        return;
    };
    let steps = j!({"combines": [{"name": "Twice", "math": "sales * 2"}]});
    let rows = j!({"csv": b64("shop,sales\nA,1\n")});
    let new = j!({"name": "Heavy", "rows": rows, "steps": steps});
    let text = |v: &Value| v.as_str().unwrap().to_owned();
    let id = text(&h.ok("CreateSolution", &new)["solution"]["id"]);
    let latest = |h: &House| h.wait(&id)["solution"]["latest"].clone();
    let runs = h.ok("ListSolutionRuns", &j!({"id": id}));
    let run = text(&runs["runs"][0]["id"]);
    let data = test_data().display().to_string();
    let tries = store::dir(&data, &id).join(format!("{run}.tries"));
    std::fs::create_dir_all(store::dir(&data, &id)).unwrap();
    std::fs::write(&tries, "3").unwrap();
    let started = shared(url_of_test());
    let loops = h.loops.as_mut().unwrap();
    loops.own("solutions", &started, runner::serve).unwrap();
    let last = latest(&h);
    assert_eq!(last["status"], "JOB_STATUS_FAILED", "{last}");
    let why = last["error"].as_str().unwrap();
    let says = "The server stopped three times during this, so it wasn't tried again.";
    assert!(why.starts_with(says), "{why}");
    assert!(!tries.exists());
    // A run of its own is tried as often as any.
    h.ok("RunSolution", &j!({"id": id}));
    assert_eq!(latest(&h)["status"], "JOB_STATUS_SUCCEEDED");
}

/// What a run reads stays as it is until it is done: a change that is refused
/// meanwhile puts neither its rows nor its lists in their place.
#[test]
fn a_change_refused_while_it_runs_changes_no_file() {
    let _one = serial();
    let Some(h) = house("Priced", false) else {
        return;
    };
    let worth = |sold: &str, price: &str| {
        let csv = |header: &str, row: &str| j!({"csv": b64(&format!("{header}\n{row}\n"))});
        j!({
            "name": "Worth",
            "rows": csv("shop,sales", sold),
            "steps": {
                "lists": [{"name": "Prices", "rows": csv("shop,price", price)}],
                "joins": [{"list": "Prices", "column": "shop", "bring": ["price"]}],
                "combines": [{"name": "Worth", "math": "sales * price"}],
            },
        })
    };
    let made = h.ok("CreateSolution", &worth("A,1", "A,3"));
    let id = made["solution"]["id"].as_str().unwrap();
    let data = test_data().display().to_string();
    let files = || {
        let all = [
            store::rows_path(&data, id),
            store::list_path(&data, id, "Prices"),
        ];
        all.map(|at| std::fs::read_to_string(at).unwrap())
    };
    let had = files();
    kinetio::Runtime::new().unwrap().block_on(async {
        let pg = Database::new(Some(url_of_test())).get().await.unwrap();
        let run = queue::claim(&pg).await.unwrap().unwrap();
        assert_eq!(run.solution_id, id);
    });
    let mut change = worth("B,2", "B,4");
    change["id"] = j!(id);
    let (_, why) = h.no("UpdateSolution", &change);
    assert_eq!(why, "It's running. Stop it first, or wait until it's done.");
    assert_eq!(files(), had);
    clear(&h.db);
    h.ok("UpdateSolution", &change);
    assert_eq!(files(), ["shop,sales\nB,2\n", "shop,price\nB,4\n"]);
    clear(&h.db);
}
