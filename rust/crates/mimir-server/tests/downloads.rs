// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! The plain HTTP calls that read results, against a real database.
#![allow(clippy::unwrap_used, clippy::panic, clippy::indexing_slicing)]

mod common;
use common::leaving::ask;
use common::*;
use kinetio_http::Method;
use serde_json::json as js;

struct Home {
    server: Running,
    db: PgDb,
    team: tables::Team,
    /// Sessions of an admin, a viewer and someone in another team.
    admin: String,
    viewer: String,
    stranger: String,
}

fn home(name: &str) -> Option<Home> {
    let Ok(url) = std::env::var("MIMIR_TEST_DATABASE_URL") else {
        eprintln!("MIMIR_TEST_DATABASE_URL is not set; skipping");
        return None;
    };
    let db = PgDb::connect(&url).unwrap();
    let mine = team(&db, name);
    let other = team(&db, "Elsewhere");
    let sign_in = |team: &str, role: i32| {
        let u = user(&db, team, &format!("{}@example.com", id()), role, "");
        session(&db, &u).1
    };
    let admin = sign_in(&mine.id, 3);
    let viewer = sign_in(&mine.id, 1);
    let stranger = sign_in(&other.id, 3);
    Some(Home {
        server: server(url),
        db,
        team: mine,
        admin,
        viewer,
        stranger,
    })
}

impl Home {
    fn ask(&self, method: Method, path: &str, cookie: &str, more: &[(&str, &str)]) -> Got {
        let mut headers = vec![("cookie", cookie), ("user-agent", CHROME)];
        headers.extend_from_slice(more);
        http(self.server.addr, method, path, b"", &headers)
    }

    fn get(&self, path: &str) -> Got {
        self.ask(Method::Get, path, &self.viewer, &[])
    }
}

fn scoring(team: &str, model: &str, name: &str) -> tables::Scoring {
    tables::Scoring {
        id: id(),
        create_time: at("2026-03-01T00:00:00Z"),
        name: name.into(),
        team_id: Some(team.into()),
        model_id: model.into(),
        dataset_id: String::new(),
        driver: String::new(),
        dsn: String::new(),
        source_query: String::new(),
        status: 3,
        error: String::new(),
        rows: 2,
        done: 2,
        failed: 0,
        columns: vec![],
        result_bytes: 30,
        version_id: String::new(),
        created_by: "a@example.com".into(),
        start_time: None,
        end_time: None,
        repeat_seconds: 0,
        next_run: None,
        runs: 1,
        connection_id: String::new(),
    }
}

#[test]
fn a_scoring_s_results_download_whole_or_in_part() {
    let _one = serial();
    let Some(h) = home("Scored") else { return };
    let mut m = model(&h.team.id, "m", "", "");
    m.insert(&h.db).unwrap();
    let mut sc = scoring(&h.team.id, &m.id, "Q1. rows & more");
    sc.insert(&h.db).unwrap();
    let path = format!("/api/scorings/{}/results", sc.id);

    let got = h.ask(Method::Get, &path, &h.admin, &[]);
    assert_eq!(got.status, 404);
    assert_eq!(
        got.text(),
        "{\"code\":\"not_found\",\"message\":\"This scoring has no results yet.\"}\n"
    );
    let file = scorings::store::result_path(&test_data().display().to_string(), &sc.id);
    std::fs::create_dir_all(file.parent().unwrap()).unwrap();
    // More than one piece of it.
    let text: String = (0..60_000).map(|i| format!("{i},yes\n")).collect();
    let text = format!("age,predicted\n{text}");
    std::fs::write(&file, &text).unwrap();

    let got = h.ask(Method::Get, &path, &h.admin, &[]);
    assert_eq!(got.status, 200);
    assert!(got.body == text.as_bytes());
    // A browser shows how much is left.
    let size = text.len().to_string();
    assert_eq!(got.header("content-length"), size);
    assert_eq!(got.header("content-type"), "text/csv; charset=utf-8");
    assert_eq!(
        got.header("content-disposition"),
        "attachment; filename=\"Q1--rows--more.csv\""
    );
    assert_eq!(got.header("cache-control"), "no-store");
    // The headers every answer has.
    assert_eq!(got.header("x-content-type-options"), "nosniff");
    let changed = got.header("last-modified").to_owned();

    let part = h.ask(Method::Get, &path, &h.admin, &[("range", "bytes=4-12")]);
    assert_eq!((part.status, part.text()), (206, "predicted"));
    assert_eq!(part.header("content-length"), "9");
    assert_eq!(
        part.header("content-range"),
        format!("bytes 4-12/{}", text.len())
    );
    let past = h.ask(Method::Get, &path, &h.admin, &[("range", "bytes=9999999-")]);
    assert_eq!((past.status, past.body.len()), (416, 0));
    let same = h.ask(
        Method::Get,
        &path,
        &h.admin,
        &[("if-modified-since", &changed)],
    );
    assert_eq!((same.status, same.body.len()), (304, 0));
    let head = h.ask(Method::Head, &path, &h.admin, &[]);
    assert_eq!((head.status, head.body.len()), (200, 0));
    assert_eq!(head.header("content-length"), size);

    // Reading results takes the right to change models.
    assert_eq!(h.get(&path).status, 403);
    // Another team's reads as missing, and no one signed in gets nothing.
    assert_eq!(h.ask(Method::Get, &path, &h.stranger, &[]).status, 404);
    let out = h.ask(Method::Get, &path, "", &[]);
    assert_eq!(out.status, 401);
    assert_eq!(
        out.text(),
        "{\"code\":\"unauthenticated\",\"message\":\"Sign in to continue.\"}\n"
    );
    // A page of another site can't use the session.
    let cross = h.ask(
        Method::Get,
        &path,
        &h.admin,
        &[("origin", "https://elsewhere.example")],
    );
    assert_eq!(cross.status, 403);
    std::fs::remove_file(&file).unwrap();
}

fn solution(h: &Home, name: &str, steps: serde_json::Value) -> tables::Solution {
    let mut sol = tables::Solution {
        id: id(),
        create_time: at("2026-03-01T00:00:00Z"),
        name: name.into(),
        team_id: Some(h.team.id.clone()),
        about: String::new(),
        dataset_id: String::new(),
        steps,
        created_by: "a@example.com".into(),
        driver: String::new(),
        dsn: String::new(),
        connection_id: String::new(),
        source_query: String::new(),
    };
    sol.insert(&h.db).unwrap();
    sol
}

fn run(h: &Home, sol: &str, status: i32, columns: &[&str]) -> tables::SolutionRun {
    let mut run = tables::SolutionRun {
        id: id(),
        create_time: at("2026-03-02T00:00:00Z"),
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
        notes: js!({}),
        created_by: "a@example.com".into(),
        start_time: Some(at("2026-03-02T00:00:00Z")),
        end_time: (status == 3).then(|| at("2026-03-02T01:00:00.25Z")),
    };
    run.insert(&h.db).unwrap();
    run
}

#[test]
fn a_solution_s_results_read_as_files_and_as_json() {
    let _one = serial();
    let Some(h) = home("Solved") else { return };
    let sol = solution(
        &h,
        "Best <shops>",
        js!({"questions": [{"label": "Next"}], "result": {"shape": "ranked", "key": "shop_id", "main": "Next"}}),
    );
    let base = format!("/api/solutions/{}", sol.id);
    let v2 = format!("/api/v2/solutions/{}", sol.id);
    let columns = ["Rank", "shop_id", "Next", "is open"];
    let queued = run(&h, &sol.id, 1, &columns);
    assert_eq!(
        h.get(&format!("{base}/results")).text(),
        "{\"code\":\"not_found\",\"message\":\"This solution has no results yet.\"}\n"
    );
    let none = h.get(&format!("{v2}/results"));
    assert_eq!(none.status, 412);
    assert_eq!(
        none.text(),
        "{\"error\":{\"code\":\"failed_precondition\",\"message\":\"This solution has no results yet. Run it once.\",\"status\":412}}\n"
    );
    let done = run(&h, &sol.id, 3, &columns);
    let data = test_data().display().to_string();
    let file = solutions::store::result_path(&data, &done);
    assert_eq!(
        h.get(&format!("{base}/results")).text(),
        "{\"code\":\"not_found\",\"message\":\"These results were removed; run it again.\"}\n"
    );
    std::fs::create_dir_all(file.parent().unwrap()).unwrap();
    let csv =
        "Rank,shop_id,Next,is open\n1,007,12.50,1\n2,\"a/b \"\"c\"\"\", 3 ,0\n3,007,<none>,\n";
    std::fs::write(&file, csv).unwrap();
    std::fs::write(
        solutions::store::all_path(&data, &done),
        "shop_id,Next\n1,2\n",
    )
    .unwrap();

    let got = h.get(&format!("{base}/results"));
    assert_eq!((got.status, got.text()), (200, csv));
    assert_eq!(
        got.header("content-disposition"),
        "attachment; filename=\"Best-shops.csv\""
    );
    let got = h.get(&format!("{base}/runs/{}/results?format=JSON", done.id));
    assert_eq!(
        got.text(),
        concat!(
            "[\n{\"Rank\":1,\"shop_id\":\"007\",\"Next\":12.50,\"is open\":1}\n",
            ",\n{\"Rank\":2,\"shop_id\":\"a/b \\\"c\\\"\",\"Next\":3,\"is open\":0}\n",
            ",\n{\"Rank\":3,\"shop_id\":\"007\",\"Next\":\"\\u003cnone\\u003e\",\"is open\":\"\"}\n]\n"
        )
    );
    let got = h.get(&format!("{base}/results?rows=all&format=json"));
    assert_eq!(got.text(), "[\n{\"shop_id\":1,\"Next\":2}\n]\n");
    assert_eq!(
        got.header("content-disposition"),
        "attachment; filename=\"Best-shops-all-answers.json\""
    );
    let book = h.get(&format!("{base}/results?format=xlsx"));
    assert_eq!(book.status, 200);
    let back = solutions::excel::workbook_csv(&book.body, 1 << 20).unwrap();
    assert_eq!(
        String::from_utf8(back).unwrap(),
        "Rank,shop_id,Next,is open\n1,007,12.5,1\n2,\"a/b \"\"c\"\"\",3,0\n3,007,<none>,\n"
    );
    let bad = h.get(&format!("{base}/results?format=doc"));
    assert_eq!(
        (bad.status, bad.text()),
        (
            400,
            "{\"code\":\"invalid_argument\",\"message\":\"Ask for csv, json, xlsx or pdf.\"}\n"
        )
    );
    let report = h.get(&format!("{base}/results?format=PDF"));
    assert_eq!(report.status, 200);
    assert_eq!(report.header("content-type"), "application/pdf");
    assert_eq!(
        report.header("content-disposition"),
        "attachment; filename=\"Best-shops.pdf\""
    );
    let pages = mimir_docs::pdf::pages(&report.body, 1 << 20).unwrap_or_default();
    let words: Vec<&str> = pages.iter().flat_map(|p| p.split_whitespace()).collect();
    assert_eq!(
        words.join(" "),
        concat!(
            "Best <shops> Ranked list. 3 rows read, 3 in the result. ",
            "Made 2 Mar 2026 01:00 UTC. Rank shop_id Next is open ",
            "1 007 12.50 1 2 a/b \"c\" 3 0 3 007 <none>"
        )
    );
    let report = h.get(&format!("{base}/results?rows=all&format=pdf"));
    let pages = mimir_docs::pdf::pages(&report.body, 1 << 20).unwrap_or_default();
    assert!(pages.concat().contains("Every row with all its answers."));

    // One id's rows.
    let got = h.get(&format!("{base}/results/007"));
    assert_eq!(
        got.text(),
        format!(
            "{{\"finished\":\"2026-03-02T01:00:00.250Z\",\"key\":\"007\",\"rows\":[{{\"Rank\":1,\"shop_id\":\"007\",\"Next\":12.50,\"is open\":1}},{{\"Rank\":3,\"shop_id\":\"007\",\"Next\":\"\\u003cnone\\u003e\",\"is open\":\"\"}}],\"run\":\"{}\"}}\n",
            done.id
        )
    );
    let got = h.get(&format!("{base}/results/a%2Fb%20%22c%22"));
    assert!(got.text().contains("\"Rank\":2"), "{}", got.text());
    let none = h.get(&format!("{base}/results/x%22"));
    assert_eq!(
        (none.status, none.text()),
        (
            404,
            "{\"code\":\"not_found\",\"message\":\"\\\"x\\\\\\\"\\\" isn't in the latest result.\"}\n"
        )
    );

    // How far a run is.
    let got = h.get(&format!("{base}/runs/{}", queued.id));
    let said = json(got.text());
    assert_eq!(said["id"], queued.id.as_str());
    assert_eq!(said["status"], "JOB_STATUS_QUEUED");
    let early = h.get(&format!("{base}/runs/{}/results", queued.id));
    assert_eq!(early.status, 412);
    // Another solution's run isn't this one's.
    let other = solution(&h, "other", js!({"result": {}}));
    let wrong = h.get(&format!("/api/solutions/{}/runs/{}", other.id, done.id));
    assert_eq!(
        (wrong.status, wrong.text()),
        (
            404,
            "{\"code\":\"not_found\",\"message\":\"No such run.\"}\n"
        )
    );
    assert_eq!(
        h.ask(Method::Get, &format!("{base}/results"), &h.stranger, &[])
            .status,
        404
    );

    // The standard API: typed values under camelCase keys.
    let fields = "[{\"key\":\"rank\",\"label\":\"Rank\",\"from\":\"result\",\"type\":\"integer\"},{\"key\":\"shopId\",\"label\":\"shop_id\",\"from\":\"list\",\"type\":\"text\"},{\"key\":\"next\",\"label\":\"Next\",\"from\":\"question\",\"question\":\"Next\",\"type\":\"text\",\"main\":true},{\"key\":\"isOpen\",\"label\":\"is open\",\"from\":\"list\",\"type\":\"integer\"}]";
    let meta = format!("\"runId\":\"{}\",\"solutionId\":\"{}\"}}", done.id, sol.id);
    let got = h.get(&format!("{v2}/results"));
    assert_eq!(
        got.text(),
        format!(
            "{{\"fields\":{fields},\"meta\":{{\"finishedAt\":\"2026-03-02T01:00:00Z\",{meta},\"data\":[\n{}\n,\n{}\n,\n{}\n]}}\n",
            "{\"rank\":1,\"shopId\":\"007\",\"next\":\"12.50\",\"isOpen\":1}",
            "{\"rank\":2,\"shopId\":\"a/b \\\"c\\\"\",\"next\":\"3\",\"isOpen\":0}",
            "{\"rank\":3,\"shopId\":\"007\",\"next\":\"\\u003cnone\\u003e\",\"isOpen\":null}",
        )
    );
    assert_eq!(
        json(h.get(&format!("{v2}/runs/{}/results", done.id)).text())["data"][2]["rank"],
        3
    );
    let settings = json(h.get(&format!("{v2}/fields")).text());
    assert_eq!(
        settings["data"][3],
        js!({"column": "is open", "key": "isOpen", "defaultKey": "isOpen", "label": "is open", "from": "list",
            "type": "integer", "detectedType": "integer", "on": true, "values": ["1", "0"],
            "suggestion": {"kind": "type", "type": "boolean", "reason": "only_0_1"}})
    );
    // Setting them needs the right to change the solution.
    let set = |cookie: &str, body: &str| {
        http(
            h.server.addr,
            Method::Put,
            &format!("{v2}/fields"),
            body.as_bytes(),
            &[("cookie", cookie), ("user-agent", CHROME)],
        )
    };
    let body = "{\"fields\":[{\"column\":\"is open\",\"key\":\"open\",\"type\":\"boolean\"},{\"column\":\"Rank\",\"on\":false}]}";
    assert_eq!(set(&h.viewer, body).status, 403);
    assert_eq!(
        json(set(&h.admin, "{\"fields\":[{}]}").text())["error"]["message"],
        "Each field needs the column it is for."
    );
    let got = set(&h.admin, body);
    assert_eq!(got.status, 200, "{}", got.text());
    let said = json(got.text());
    assert_eq!(said["data"][3]["key"], "open");
    assert!(said["data"][3]["suggestion"].is_null());
    let got = h.get(&format!("{v2}/results/007"));
    let said = json(got.text());
    assert_eq!(
        said["data"],
        js!([{"shopId": "007", "next": "12.50", "open": true}, {"shopId": "007", "next": "<none>", "open": null}])
    );
    assert_eq!(said["meta"]["key"], "007");
    let none = h.get(&format!("{v2}/results/nope"));
    assert_eq!(json(none.text())["error"]["status"], 404);
    std::fs::remove_dir_all(file.parent().unwrap()).unwrap();
}

#[test]
fn a_plan_s_visits_download_for_everyone_or_one() {
    let _one = serial();
    let Some(h) = home("Planned") else { return };
    let mut plan = tables::VisitPlan {
        id: id(),
        create_time: at("2026-03-01T00:00:00Z"),
        name: "March".into(),
        team_id: Some(h.team.id.clone()),
        model_id: String::new(),
        dataset_id: String::new(),
        driver: String::new(),
        dsn: String::new(),
        customers_query: String::new(),
        salespeople_query: String::new(),
        settings: js!({"days": 2, "forecast_id": id()}),
        status: 3,
        error: String::new(),
        stage: String::new(),
        done: 2,
        total: 2,
        start_date: "2026-03-02".into(),
        end_date: "2026-03-03".into(),
        customers: 3,
        left_out: 0,
        unassigned: 0,
        unplaced: 0,
        failed: 0,
        salespeople: 2,
        visits: 3,
        km: 12.5,
        covered: 0.75,
        need_look: 1,
        warnings: vec![],
        areas: js!([]),
        created_by: "vo@example.com".into(),
        start_time: None,
        end_time: None,
        repeat_seconds: 0,
        schedule: js!({}),
        next_run: None,
        runs: 0,
        connection_id: String::new(),
        days_off: js!([]),
        work_days: 2,
    };
    plan.insert(&h.db).unwrap();
    let path = format!("/api/visit-plans/{}/visits.csv", plan.id);
    assert_eq!(
        h.get(&path).text(),
        "{\"code\":\"not_found\",\"message\":\"This plan hasn't been made yet.\"}\n"
    );
    plan.runs = 1;
    plan.update(&h.db).unwrap();
    // More of them than are read at once, written in the order of names.
    for i in (0..45).rev() {
        let mut p = tables::VisitPlanSalesperson {
            id: id(),
            create_time: at("2026-03-01T00:00:00Z"),
            plan_id: plan.id.clone(),
            salesperson_id: format!("S{i:02}"),
            name: format!("Name {i:02}"),
            area: "North, east".into(),
            search_text: String::new(),
            customers: 2,
            visits: 1,
            km: 6.25,
            covered: 1.0,
            likely_left: 1,
            problem: String::new(),
            need_look: false,
            detail: js!({"days": [{"day": 1, "date": "2026-03-02", "visits": [
                {"id": "C1", "name": "Shop 1", "lat": -6.11, "lon": 106.81, "priority": 0.25, "value": 1001.0,
                 "must": true, "reason": "an old reason", "arrive": 500, "leave": 1205, "km": 3.5,
                 "trend": 34.0, "likely_day": 2, "suggest": ["Tea", "Milk"]},
                {"id": "C2", "lat": 0.0, "lon": 1e-7, "priority": 0.5}]}]}),
            work_days: 2,
            days_off: js!([]),
        };
        p.insert(&h.db).unwrap();
    }
    let got = h.get(&path);
    assert_eq!(got.status, 200, "{}", got.text());
    let lines: Vec<&str> = got.text().lines().collect();
    assert_eq!(lines.len(), 1 + 45 * 2);
    assert_eq!(
        lines[0],
        "salesperson_id,salesperson,area,date,day,order,customer_id,customer,latitude,longitude,arrive,leave,km_from_previous,chance,must_visit,order_value,expected_sales,reason,trend_pct,likely_day,suggest_products,suggest_promos,why_offer"
    );
    assert_eq!(
        lines[1],
        "S00,Name 00,\"North, east\",2026-03-02,1,1,C1,Shop 1,-6.11,106.81,08:20,20:05,3.5,0.2500,yes,1001,250,an old reason,34,2,Tea; Milk,,"
    );
    assert_eq!(
        lines[90],
        "S44,Name 44,\"North, east\",2026-03-02,1,2,C2,,0,0.0000001,00:00,00:00,0,0.5000,no,0,0,,0,,,,"
    );
    let one = h.get(&format!("{path}?salesperson_id=S07"));
    assert_eq!(one.text().lines().count(), 3);
    assert_eq!(
        one.header("content-disposition"),
        "attachment; filename=\"March-S07.csv\""
    );
    let none = h.get(&format!("{path}?salesperson_id=zz"));
    assert_eq!(
        none.text(),
        "{\"code\":\"not_found\",\"message\":\"That salesperson isn't in this plan.\"}\n"
    );
    assert_eq!(h.ask(Method::Get, &path, &h.stranger, &[]).status, 404);

    // Made again while someone downloads it, a plan has other salespeople. The
    // file then breaks off, rather than look whole without them.
    let front = app::front(&Core::serving(&shared(url_of_test())));
    let load = |midway: &dyn Fn()| {
        let runtime = kinetio::Runtime::new().unwrap();
        let to = (Method::Get, path.as_str());
        runtime.block_on(ask(&front, &h.admin, to, b"", midway))
    };
    let all = load(&|| ());
    assert!(all.whole && all.body == got.body);
    let part = load(&|| {
        let theirs = tables::VisitPlanSalesperson::PLAN_ID.eq(plan.id.clone());
        let theirs = tables::VisitPlanSalesperson::query().filter(theirs);
        assert_eq!(theirs.delete(&h.db).unwrap(), 45);
    });
    let came = part.body.len();
    assert!(!part.whole, "{came} of {} bytes look whole", all.body.len());
    assert!(came > 0 && all.body.starts_with(&part.body));
}

#[test]
fn a_model_file_is_uploaded_and_waits_for_its_owner() {
    let _one = serial();
    let Some(h) = home("Uploads") else { return };
    let u = user(&h.db, &h.team.id, &format!("{}@example.com", id()), 3, "");
    let (_, cookie) = session(&h.db, &u);
    let owner = format!("user {}", u.id);
    let send = |cookie: &str, body: &[u8]| {
        http(
            h.server.addr,
            Method::Post,
            "/api/uploads",
            body,
            &[("cookie", cookie), ("user-agent", CHROME)],
        )
    };
    assert_eq!(send(&h.viewer, b"weights").status, 403);
    assert_eq!(
        send(&cookie, b"").text(),
        "{\"code\":\"invalid_argument\",\"message\":\"The model file is empty.\"}\n"
    );
    let weights: Vec<u8> = (0..(5u32 << 19)).map(|i| (i % 251) as u8).collect();
    let got = send(&cookie, &weights);
    assert_eq!(got.status, 200, "{}", got.text());
    let said = json(got.text());
    assert_eq!(said["size"], weights.len());
    let name = said["upload"].as_str().unwrap();
    let take = |owner: &str| {
        let taken = UPLOADS.take(name, owner);
        kinetio::Runtime::new().unwrap().block_on(taken)
    };
    assert!(take("user someone else").is_err());
    let kept = take(&owner).unwrap();
    assert!(std::fs::read(&kept.path).unwrap() == weights);
    let path = kept.path.clone();
    drop(kept);
    assert!(!path.exists());

    let big = send(&cookie, &vec![1; (3 << 20) + 1]);
    assert_eq!(big.status, 413);
    assert_eq!(
        json(big.text())["message"],
        "This file is larger than the 3 MB this server takes. An owner can raise the limit with -max-model-mb."
    );
    for _ in 0..4 {
        assert_eq!(send(&cookie, b"weights").status, 200);
    }
    assert_eq!(
        json(send(&cookie, b"weights").text())["message"],
        "You have 4 uploads waiting to be added as models. Add them, or wait an hour for them to expire."
    );
    // Only the four that wait are on the disk.
    let left = || {
        std::fs::read_dir(test_data().join("models"))
            .unwrap()
            .flatten()
            .filter(|e| {
                // How far reading from storage is, is noted there too.
                let name = e.file_name().to_string_lossy().into_owned();
                name.starts_with(".upload-") && !name.contains("-fetch-")
            })
            .count()
    };
    assert_eq!(left(), 4);
    UPLOADS.sweep(Duration::ZERO);
    assert_eq!(left(), 0);
}

/// A file in parts: one that breaks off goes on from what came of it, also on
/// another server of the same data folder, and only for who sends it.
#[test]
fn a_file_comes_in_parts_and_goes_on_after_a_break() {
    let _one = serial();
    let Some(h) = home("Parts") else { return };
    let u = user(&h.db, &h.team.id, &format!("{}@example.com", id()), 3, "");
    let (_, cookie) = session(&h.db, &u);
    let owner = format!("user {}", u.id);
    const TUS: (&str, &str) = ("tus-resumable", "1.0.0");
    const PART: (&str, &str) = ("content-type", "application/offset+octet-stream");
    let ask = |cookie: &str, method: Method, path: &str, body: &[u8], more: &[(&str, &str)]| {
        let mut headers = vec![("cookie", cookie), ("user-agent", CHROME), TUS];
        headers.extend_from_slice(more);
        let got = http(h.server.addr, method, path, body, &headers);
        assert_eq!(got.header("tus-resumable"), "1.0.0", "{}", got.text());
        got
    };
    let start = |size: &str| {
        ask(
            &cookie,
            Method::Post,
            "/api/uploads",
            b"",
            &[("upload-length", size)],
        )
    };
    let part = |path: &str, at: usize, body: &[u8]| {
        let at = at.to_string();
        ask(
            &cookie,
            Method::Patch,
            path,
            body,
            &[PART, ("upload-offset", &at)],
        )
    };
    let here = |path: &str| {
        let got = ask(&cookie, Method::Head, path, b"", &[]);
        assert_eq!(got.status, 200);
        got.header("upload-offset").parse::<usize>().unwrap()
    };

    let all: Vec<u8> = (0..(5u32 << 19)).map(|i| (i % 251) as u8).collect();
    let size = all.len().to_string();
    let viewer = [
        ("cookie", h.viewer.as_str()),
        ("user-agent", CHROME),
        TUS,
        ("upload-length", &size),
    ];
    let refused = http(h.server.addr, Method::Post, "/api/uploads", b"", &viewer);
    assert_eq!(refused.status, 403);
    let got = start(&size);
    assert_eq!(got.status, 201, "{}", got.text());
    let path = got.header("location").to_owned();
    assert!(got.header("upload-expires").ends_with(" GMT"));
    assert_eq!(here(&path), 0);
    let got = part(&path, 0, &all[..1_500_000]);
    assert_eq!((got.status, got.header("upload-offset")), (204, "1500000"));

    // Somebody else can't go on with it, throw it away or use it.
    for method in [Method::Head, Method::Delete] {
        assert_eq!(ask(&h.admin, method, &path, b"", &[]).status, 404);
    }
    let name = path.rsplit('/').next().unwrap();
    let take = |from: &mimir_server::downloads::upload::Uploads, owner: &str| {
        kinetio::Runtime::new()
            .unwrap()
            .block_on(from.take(name, owner))
    };
    let why = take(&UPLOADS, &owner).unwrap_err().message;
    assert_eq!(
        why,
        "Not all of that file has arrived yet. Send the rest of it first."
    );

    // A part that isn't the next one says which is.
    let got = part(&path, 0, &all[..10]);
    assert_eq!((got.status, got.header("upload-offset")), (409, "1500000"));
    assert_eq!(
        json(got.text())["message"],
        "The next part of this file starts at byte 1500000."
    );

    // A connection that is lost leaves what came, also when nobody says so:
    // the next part takes over from it.
    let lost = |at: usize, len: usize| {
        use std::io::Write;
        let mut to = std::net::TcpStream::connect(h.server.addr).unwrap();
        let head = format!(
            "PATCH {path} HTTP/1.1\r\nhost: {}\r\ncookie: {cookie}\r\nuser-agent: {CHROME}\r\ntus-resumable: 1.0.0\r\ncontent-type: {}\r\nupload-offset: {at}\r\ncontent-length: {}\r\n\r\n",
            h.server.addr, PART.1, all.len() - at
        );
        to.write_all(head.as_bytes()).unwrap();
        to.write_all(&all[at..at + len]).unwrap();
        to
    };
    drop(lost(1_500_000, 1000));
    let until = std::time::Instant::now() + Duration::from_secs(10);
    while here(&path) != 1_501_000 {
        assert!(std::time::Instant::now() < until, "{}", here(&path));
        std::thread::sleep(Duration::from_millis(10));
    }
    let silent = lost(1_501_000, 2000);
    std::thread::sleep(Duration::from_millis(300));
    assert_eq!(here(&path), 1_501_000);
    let got = part(&path, 1_501_000, &all[1_501_000..1_502_000]);
    assert_eq!((got.status, got.header("upload-offset")), (409, "1503000"));
    drop(silent);

    // No more than the file was to have.
    let mut more = all[1_503_000..].to_vec();
    more.push(1);
    let got = part(&path, 1_503_000, &more);
    assert_eq!(got.status, 413, "{}", got.text());
    let at = here(&path);
    let got = part(&path, at, &all[at..]);
    assert_eq!(
        (got.status, got.header("upload-offset")),
        (204, size.as_str())
    );

    // Another server takes it, once.
    let other =
        mimir_server::downloads::upload::Uploads::new(&test_data().display().to_string(), 1);
    assert!(take(&other, "user someone else").is_err());
    let kept = take(&other, &owner).unwrap();
    assert!(std::fs::read(&kept.path).unwrap() == all);
    assert!(take(&UPLOADS, &owner).is_err());
    drop(kept);
    assert_eq!(ask(&cookie, Method::Head, &path, b"", &[]).status, 404);

    // What can't be started.
    assert_eq!(json(start("0").text())["message"], "The file is empty.");
    assert_eq!(
        json(start("x").text())["message"],
        "Say how large the file is in Upload-Length."
    );
    assert_eq!(start("999999999999").status, 413);
    let old = [
        ("cookie", cookie.as_str()),
        ("user-agent", CHROME),
        ("upload-length", "5"),
    ];
    let got = http(h.server.addr, Method::Post, "/api/uploads", b"", &old);
    assert_eq!((got.status, got.header("tus-version")), (412, "1.0.0"));

    // Four at once, and one that is stopped makes room.
    let four: Vec<Got> = (0..4).map(|_| start("5")).collect();
    assert!(four.iter().all(|got| got.status == 201));
    assert_eq!(
        json(start("5").text())["message"],
        "You have 4 uploads on their way. Finish or stop one of them, or wait an hour."
    );
    let end = |got: &Got| ask(&cookie, Method::Delete, got.header("location"), b"", &[]).status;
    assert_eq!(end(&four[0]), 204);
    assert_eq!(end(&four[0]), 404);
    let fifth = start("5");
    assert_eq!(fifth.status, 201);
    let path = fifth.header("location");
    assert_eq!(
        ask(
            &cookie,
            Method::Patch,
            path,
            b"12345",
            &[("upload-offset", "0")]
        )
        .status,
        415
    );
    assert_eq!(
        ask(&cookie, Method::Patch, path, b"12345", &[PART]).status,
        400
    );
    assert_eq!(part("/api/uploads/..-5", 0, b"1").status, 404);
    for got in four[1..].iter().chain([&fifth]) {
        assert_eq!(end(got), 204);
    }
}
