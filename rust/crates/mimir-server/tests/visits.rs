// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! VisitService against rows. Needs
//! MIMIR_TEST_DATABASE_URL; without it each test says so and passes.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod common;

use common::line::Line;
use common::*;

use serde_json::{json, Value};
use stormbreaker::driver::postgres::AsyncPgDb;

/// A team, its owner and an editor who sees only `models`.
struct Home {
    team: tables::Team,
    owner: String,
    editor: String,
    db: PgDb,
}

fn home(models: &[&str]) -> Home {
    let url = url_of_test();
    let db = PgDb::connect(&url).unwrap();
    let suffix = id();
    let mut team = tables::Team {
        id: id(),
        name: format!("Visits {suffix}"),
        create_time: at("2026-01-01T00:00:00Z"),
    };
    team.insert(&db).unwrap();
    let owner = user(&db, &team.id, &format!("vo-{suffix}@example.com"), 4, "");
    let editor = user(&db, &team.id, &format!("ve-{suffix}@example.com"), 2, "");
    for m in models {
        tables::UserModel {
            user_id: editor.id.clone(),
            model_id: (*m).to_owned(),
        }
        .insert(&db)
        .unwrap();
    }
    let (_, owner) = session(&db, &owner);
    let (_, editor) = session(&db, &editor);
    Home {
        team,
        owner,
        editor,
        db,
    }
}

fn model(team: &str, name: &str) -> tables::MlModel {
    tables::MlModel {
        piece: 0,
        shown: 0,
        id: id(),
        name: name.into(),
        description: String::new(),
        architecture: "table-forest".into(),
        size_bytes: 10,
        sha256: "0".repeat(64),
        create_time: at("2026-02-01T00:00:00Z"),
        update_time: at("2026-02-01T00:00:00Z"),
        input_shape: vec![1],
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
    }
}

/// A plan made from an upload, as Go keeps one once made.
fn plan(team: &str, name: &str, at_: &str) -> tables::VisitPlan {
    tables::VisitPlan {
        id: id(),
        create_time: at(at_),
        name: name.into(),
        team_id: Some(team.into()),
        model_id: String::new(),
        dataset_id: String::new(),
        driver: String::new(),
        dsn: String::new(),
        customers_query: String::new(),
        salespeople_query: String::new(),
        settings: json!({"days": 2, "time_zone": "Asia/Jakarta", "salespeople_upload": true}),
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
        warnings: vec!["One customer has no place.".into()],
        areas: json!([{"area": "North", "salespeople": 1}, {"area": "South", "salespeople": 1}]),
        created_by: "vo@example.com".into(),
        start_time: Some(at("2026-03-01T00:00:01Z")),
        end_time: Some(at(at_)),
        repeat_seconds: 0,
        schedule: json!({}),
        next_run: None,
        runs: 1,
        connection_id: String::new(),
        days_off: json!([{"date": "2026-03-03", "name": "Holiday"}]),
        work_days: 2,
    }
}

fn person(
    plan: &str,
    id_: &str,
    name: &str,
    area: &str,
    covered: f64,
) -> tables::VisitPlanSalesperson {
    tables::VisitPlanSalesperson {
        id: id(),
        create_time: at("2026-03-01T00:00:00Z"),
        plan_id: plan.into(),
        salesperson_id: id_.into(),
        name: name.into(),
        area: area.into(),
        search_text: format!("{} {} {}", id_, name, area).to_lowercase(),
        customers: 2,
        visits: 1,
        km: 6.25,
        covered,
        likely_left: 1,
        problem: String::new(),
        need_look: covered < 0.5,
        detail: json!({
            "lat": -6.1, "lon": 106.8, "start": 480, "end": 1020, "target": 1000.0, "sold": 250.0, "behind": true,
            "days": [{"day": 1, "date": "2026-03-02", "km": 6.25, "end": 600, "visits": [{
                "id": "C1", "name": "Shop 1", "lat": -6.11, "lon": 106.81, "priority": 0.25, "value": 1001.0,
                "reason": "an old reason", "arrive": 500, "leave": 520, "km": 3.5,
                "reason_parts": [{"code": "growing", "values": {"pct": "34"}}],
                "suggestions": [{"item": "Tea", "buyers": 3, "peers": 5}]
            }]}],
            "left": [{"id": "C2", "lat": -6.2, "lon": 106.9, "priority": 0.5, "reason": "kept as written"}]
        }),
        work_days: 2,
        days_off: json!([]),
    }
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
        findings: json!({"From": "2025-03-01", "To": "2026-02-28", "Days": 365, "Customers": 3, "Orders": 40,
                         "examples": 120, "bought": 0.25, "Promos": 2,
                         "DaysOff": {"Days": 3, "Coming": [{"Start": 20515, "End": 20516, "Name": "Leave"}]}}),
        chance_job_id: String::new(),
        amount_job_id: String::new(),
        chance_model_id: String::new(),
        amount_model_id: String::new(),
        error: String::new(),
        created_by: "vo@example.com".into(),
        taught_at: None,
        teaches: 0,
        repeat_seconds: 0,
        next_run: None,
        history_months: 0,
        proof: json!({}),
        connection_id: String::new(),
        promos_query: String::new(),
        days_off_query: String::new(),
        question: String::new(),
        recent_days: 0,
        longer_days: 0,
        average_days: 0,
        ahead_days: 0,
        spec: json!({}),
    }
}

fn get(body: &str) -> Value {
    serde_json::from_str(body).unwrap_or_else(|e| panic!("{e}: {body}"))
}

fn as_(cookie: &str) -> [(&str, &str); 2] {
    [("cookie", cookie), ("user-agent", CHROME)]
}

fn audits(db: &PgDb, team: &str) -> Vec<(String, String, String)> {
    let mut rows = tables::AuditEvent::query()
        .filter(tables::AuditEvent::TEAM_ID.eq(Some(team.to_owned())))
        .all(db)
        .unwrap();
    rows.sort_by_key(|r| r.time);
    rows.into_iter()
        .filter(|r| r.action.starts_with("visit"))
        .map(|r| (r.action, r.target, r.detail))
        .collect()
}

#[test]
fn plans_are_planned_listed_and_shown() {
    if url_of_test().is_empty() {
        eprintln!("MIMIR_TEST_DATABASE_URL is not set; skipping");
        return;
    }
    let _one_at_a_time = serial();
    let mut seen = model("", "seen");
    let mut hidden = model("", "hidden");
    let h = home(&[]);
    seen.team_id = Some(h.team.id.clone());
    hidden.team_id = Some(h.team.id.clone());
    seen.insert(&h.db).unwrap();
    hidden.insert(&h.db).unwrap();
    tables::UserModel {
        user_id: tables::User::query()
            .filter(tables::User::TEAM_ID.eq(Some(h.team.id.clone())))
            .filter(tables::User::ROLE.eq(2))
            .first(&h.db)
            .unwrap()
            .unwrap()
            .id,
        model_id: seen.id.clone(),
    }
    .insert(&h.db)
    .unwrap();
    let mut upload = plan(&h.team.id, "Uploaded", "2026-03-01T00:00:05Z");
    upload.model_id = seen.id.clone();
    upload.insert(&h.db).unwrap();
    let mut secret = plan(&h.team.id, "Secret", "2026-03-01T00:00:06Z");
    secret.model_id = hidden.id.clone();
    secret.insert(&h.db).unwrap();
    let mut orphan = plan(&h.team.id, "Orphan", "2026-03-01T00:00:07Z");
    orphan.model_id = id(); // a deleted model
    orphan.settings =
        json!({"days": 1, "forecast_id": id(), "solution_id": id(), "solution_column": "score"});
    orphan.runs = 0;
    orphan.end_time = None;
    orphan.insert(&h.db).unwrap();
    for (sid, name, area, covered) in [
        ("S-02", "Budi", "South", 0.9),
        ("S-01", "Andi", "North", 0.4),
        ("S_3", "Citra 100%", "North", 0.6),
    ] {
        person(&upload.id, sid, name, area, covered)
            .insert(&h.db)
            .unwrap();
    }
    person(&secret.id, "S-09", "Hidden", "East", 0.5)
        .insert(&h.db)
        .unwrap();

    let rust = server(url_of_test());
    let a = rust.addr;

    // Plain planning: the answer and Go's sentences.
    let (status, body) = call(
        a,
        "VisitService/PlanVisits",
        r#"{"days":1,"stops":[{"id":"C1","latitude":-6.1,"longitude":106.8,"priority":1,"visitMinutes":20}],
            "salespeople":[{"id":"S1","startLatitude":-6.12,"startLongitude":106.82,"dayStartMinute":480,"dayEndMinute":1020}]}"#,
        &as_(&h.editor),
    );
    assert_eq!(status, StatusCode::OK, "{body}");
    let b = get(&body);
    assert_eq!(b["routes"][0]["visits"][0]["stopId"], "C1");
    assert_eq!(b["plannedPriority"], 1.0);
    let (status, body) = call(
        a,
        "VisitService/PlanVisits",
        r#"{"days":1,"stops":[{"id":"C1","latitude":-6.1,"longitude":106.8}]}"#,
        &as_(&h.owner),
    );
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert!(
        body.contains(r#""message":"There is nobody to visit; add a salesperson.""#),
        "{body}"
    );
    // A larger plan, which isn't made on the core.
    let stop = |i: i32| {
        json!({"id": format!("C{i}"), "latitude": -6.1 - f64::from(i % 20) / 500.0,
            "longitude": 106.8 + f64::from(i / 20) / 500.0, "visitMinutes": 2})
    };
    let stops: Vec<serde_json::Value> = (0..200).map(stop).collect();
    let salesperson = json!({"id": "S1", "startLatitude": -6.12, "startLongitude": 106.82});
    let large = json!({"days": 2, "stops": stops, "salespeople": [salesperson]}).to_string();
    let (status, body) = call(a, "VisitService/PlanVisits", &large, &as_(&h.editor));
    assert_eq!(status, StatusCode::OK, "{body}");
    let b = get(&body);
    let visits = |r: &serde_json::Value| r["visits"].as_array().unwrap().len();
    let days: Vec<usize> = b["routes"].as_array().unwrap().iter().map(visits).collect();
    assert_eq!(days.iter().sum::<usize>(), 200, "{days:?}");

    // The owner sees the plans newest first; the editor not the one
    // whose model they may not see.
    let (status, body) = call(a, "VisitService/ListVisitPlans", "{}", &as_(&h.owner));
    assert_eq!(status, StatusCode::OK, "{body}");
    let names: Vec<String> = get(&body)["plans"]
        .as_array()
        .unwrap()
        .iter()
        .map(|p| p["name"].as_str().unwrap().to_owned())
        .collect();
    // As in Go, a plan whose model was deleted is left out of the list
    // (it still opens on its own, below).
    assert_eq!(names, ["Secret", "Uploaded"]);
    let (_, body) = call(a, "VisitService/ListVisitPlans", "{}", &as_(&h.editor));
    let b = get(&body);
    let names: Vec<&str> = b["plans"]
        .as_array()
        .unwrap()
        .iter()
        .map(|p| p["name"].as_str().unwrap())
        .collect();
    assert_eq!(names, ["Uploaded"], "{body}");
    let p = &b["plans"][0];
    assert_eq!(p["modelName"], "seen");
    assert_eq!(p["source"], "upload");
    assert_eq!(p["sourceDetail"], "an uploaded file");
    assert_eq!(p["salespeopleSource"], "upload");
    assert_eq!(p["status"], "JOB_STATUS_SUCCEEDED");
    assert_eq!(p["timeZone"], "Asia/Jakarta");
    assert_eq!(p["daysOff"][0]["name"], "Holiday");
    assert_eq!(p["areas"][1]["area"], "South");
    assert_eq!(p["needLook"], "1");
    assert_eq!(p["warnings"][0], "One customer has no place.");

    // A plan whose model is hidden reads as missing; one whose model was
    // deleted still shows, naming what it lost.
    let (status, body) = call(
        a,
        "VisitService/GetVisitPlan",
        &format!(r#"{{"id":"{}"}}"#, secret.id),
        &as_(&h.editor),
    );
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert!(body.contains("No such visit plan."), "{body}");
    let (status, body) = call(
        a,
        "VisitService/GetVisitPlan",
        &format!(r#"{{"id":"{}"}}"#, orphan.id),
        &as_(&h.editor),
    );
    assert_eq!(status, StatusCode::OK, "{body}");
    let p = &get(&body)["plan"];
    assert_eq!(p["solutionName"], "a deleted solution");
    assert_eq!(p["solutionColumn"], "score");
    assert_eq!(p["forecastName"], "a deleted forecast");
    assert_eq!(p["modelName"], Value::Null);
    for bad in ["nope", "", "01900000-0000-7000-8000-00000000ffff"] {
        let (status, _) = call(
            a,
            "VisitService/GetVisitPlan",
            &format!(r#"{{"id":"{bad}"}}"#),
            &as_(&h.owner),
        );
        assert_eq!(status, StatusCode::NOT_FOUND);
    }

    // Salespeople: Go's orders, search with its LIKE escaped, pages.
    let list = |q: &str| {
        let (status, body) = call(
            a,
            "VisitService/ListPlanSalespeople",
            &format!(r#"{{"planId":"{}"{q}}}"#, upload.id),
            &as_(&h.owner),
        );
        (status, get(&body))
    };
    let ids = |b: &Value| -> Vec<String> {
        b["salespeople"]
            .as_array()
            .map(|a| {
                a.iter()
                    .map(|p| p["id"].as_str().unwrap().to_owned())
                    .collect()
            })
            .unwrap_or_default()
    };
    let (status, b) = list("");
    assert_eq!(status, StatusCode::OK);
    assert_eq!(ids(&b), ["S-01", "S-02", "S_3"]);
    assert_eq!(b["total"], 3);
    assert_eq!(
        ids(&list(r#","order":"covered""#).1),
        ["S-01", "S_3", "S-02"]
    );
    assert_eq!(ids(&list(r#","search":"  NORTH ""#).1), ["S-01", "S_3"]);
    assert_eq!(ids(&list(r#","search":"_""#).1), ["S_3"]);
    assert_eq!(ids(&list(r#","search":"%""#).1), ["S_3"]);
    assert_eq!(ids(&list(r#","needLook":true"#).1), ["S-01"]);
    assert_eq!(ids(&list(r#","area":"South""#).1), ["S-02"]);
    let (_, b) = list(r#","pageSize":1,"offset":1"#);
    assert_eq!(
        (ids(&b), b["total"].as_i64()),
        (vec!["S-02".to_owned()], Some(3))
    );
    let (status, b) = list(r#","order":"age""#);
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(b["message"], "Order by name, covered, visits or left.");
    let (status, b) = list(r#","pageSize":201"#);
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(b["message"], "Ask for up to 200 salespeople a page.");

    // One salesperson's days, the reason worded in the language asked.
    let one = |q: &str, who: &str| {
        let (status, body) = call(a, "VisitService/GetSalespersonPlan", q, &as_(who));
        (status, get(&body))
    };
    let (status, b) = one(
        &format!(
            r#"{{"planId":"{}","salespersonId":" S-01 ","language":"id"}}"#,
            upload.id
        ),
        &h.owner,
    );
    assert_eq!(status, StatusCode::OK, "{b}");
    let sp = &b["salesperson"];
    assert_eq!(sp["salesperson"]["name"], "Andi");
    assert_eq!(sp["monthlyTarget"], 1000.0);
    assert_eq!(sp["behindTarget"], true);
    let c = &sp["days"][0]["visits"][0];
    assert_eq!(c["arriveMinute"], 500);
    assert_eq!(c["kmFromPrevious"], 3.5);
    assert_eq!(c["customer"]["expectedSales"], 250.0);
    assert_eq!(
        c["customer"]["reason"],
        "Pesanan naik 34% dibanding 3 bulan sebelumnya."
    );
    assert_eq!(c["customer"]["reasonParts"][0]["values"]["pct"], "34");
    assert_eq!(c["customer"]["suggestions"][0]["peers"], 5);
    assert_eq!(sp["likelyLeft"][0]["reason"], "kept as written");
    let (status, b) = one(
        &format!(r#"{{"planId":"{}","salespersonId":"S-01"}}"#, upload.id),
        &h.owner,
    );
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        b["salesperson"]["days"][0]["visits"][0]["customer"]["reason"],
        "Orders up 34% on the 3 months before."
    );
    let (status, b) = one(r#"{"salespersonId":"  "}"#, &h.owner);
    assert_eq!(
        (status, b["message"].as_str()),
        (StatusCode::BAD_REQUEST, Some("Say which salesperson."))
    );
    let (status, b) = one(
        &format!(r#"{{"planId":"{}","salespersonId":"S-77"}}"#, upload.id),
        &h.owner,
    );
    assert_eq!(
        (status, b["message"].as_str()),
        (
            StatusCode::NOT_FOUND,
            Some("That salesperson isn't in this plan.")
        )
    );
    // Without a plan: the latest made that has them and the caller may see.
    let (status, b) = one(r#"{"salespersonId":"S-02"}"#, &h.editor);
    assert_eq!(status, StatusCode::OK, "{b}");
    assert_eq!(b["plan"]["name"], "Uploaded");
    let (status, b) = one(r#"{"salespersonId":"S-09"}"#, &h.editor);
    assert_eq!(
        (status, b["message"].as_str()),
        (
            StatusCode::NOT_FOUND,
            Some("No plan made so far has that salesperson.")
        )
    );
    let (status, b) = one(r#"{"salespersonId":"S-09"}"#, &h.owner);
    assert_eq!(status, StatusCode::OK, "{b}");
    assert_eq!(b["plan"]["name"], "Secret");

    // Results: what has none to show, and a forecast whose orders can't
    // be read (tests/forecast.rs reads ones that can).
    let fc = forecast(&h.team.id, "Orders");
    fc.clone().insert(&h.db).unwrap();
    let mut ranked = plan(&h.team.id, "Ranked", "2026-03-01T00:00:08Z");
    ranked.settings = json!({"days": 2, "forecast_id": fc.id});
    ranked.clone().insert(&h.db).unwrap();
    let mut gone = ranked.clone();
    gone.id = id();
    gone.settings = json!({"days": 2, "forecast_id": id()});
    gone.clone().insert(&h.db).unwrap();
    let results = |plan: &str| {
        let (status, body) = call(
            a,
            "VisitService/GetVisitPlanResults",
            &format!(r#"{{"planId":"{plan}"}}"#),
            &as_(&h.owner),
        );
        (status, get(&body))
    };
    for (plan, problem) in [
        (&upload.id, "Results need a plan made with a sales forecast: the forecast's orders show who ordered after the visits."),
        (&orphan.id, "The plan isn't made yet."),
        (&gone.id, "The plan's sales forecast was deleted, so its orders can't be read."),
    ] {
        let (status, b) = results(plan);
        assert_eq!(status, StatusCode::OK, "{b}");
        assert_eq!(b, json!({"results": {"problem": problem}}));
    }
    let (status, b) = results(&ranked.id);
    assert_eq!(status, StatusCode::OK, "{b}");
    assert_eq!(
        b,
        json!({"results": {"problem": "The uploaded orders are gone. Make a new forecast with the files."}})
    );
}

#[test]
fn plan_repeats_and_deletes_are_kept() {
    if url_of_test().is_empty() {
        eprintln!("MIMIR_TEST_DATABASE_URL is not set; skipping");
        return;
    }
    let _one_at_a_time = serial();
    let h = home(&[]);
    let mut db_plan = plan(&h.team.id, "From the database", "2026-03-01T00:00:05Z");
    db_plan.driver = "postgres".into();
    db_plan.customers_query = "select * from customers".into();
    db_plan.dsn = SecretBox::new(&KEY)
        .seal(
            "postgres://u:p@db/shop",
            &format!("visit_plans.dsn:{}", db_plan.id),
        )
        .unwrap();
    db_plan.settings =
        json!({"days": 2, "time_zone": "Asia/Jakarta", "salespeople": [{"id": "S-01"}]});
    db_plan.insert(&h.db).unwrap();
    let mut local = db_plan.clone();
    local.id = id();
    local.name = "Local".into();
    local.dsn = String::new();
    local.settings = json!({"days": 1, "time_zone": "Local"});
    local.insert(&h.db).unwrap();
    let upload = plan(&h.team.id, "Uploaded", "2026-03-01T00:00:06Z");
    upload.clone().insert(&h.db).unwrap();
    let mut running = plan(&h.team.id, "Running", "2026-03-01T00:00:07Z");
    running.status = 2;
    running.insert(&h.db).unwrap();

    let rust = server(url_of_test());
    let a = rust.addr;
    let repeat = |id_: &str, rest: &str| {
        let (status, body) = call(
            a,
            "VisitService/SetVisitPlanRepeat",
            &format!(r#"{{"id":"{id_}"{rest}}}"#),
            &as_(&h.owner),
        );
        (status, get(&body))
    };
    let (status, b) = repeat(&upload.id, r#","repeatSeconds":3600"#);
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(
        b["message"],
        "Only a plan whose customers come from a database can be made again on a schedule; an upload or a dataset stays the same."
    );
    for (rest, message) in [
        (
            r#","repeatSeconds":60"#,
            "Plan again every hour at most often, and at least every 30 days.",
        ),
        (
            r#","schedule":{"atMinute":1440}"#,
            "Pick a time of day from 00:00 to 23:59.",
        ),
        (
            r#","schedule":{"atMinute":60,"weekdays":[7]}"#,
            "Weekdays are 0 (Sunday) to 6 (Saturday).",
        ),
    ] {
        let (status, b) = repeat(&db_plan.id, rest);
        assert_eq!(
            (status, b["message"].as_str()),
            (StatusCode::BAD_REQUEST, Some(message))
        );
    }

    let before = Utc::now();
    let (status, b) = repeat(&db_plan.id, r#","repeatSeconds":5400"#);
    assert_eq!(status, StatusCode::OK, "{b}");
    assert_eq!(b["plan"]["repeatSeconds"], "5400");
    let row = tables::VisitPlan::query()
        .filter(tables::VisitPlan::ID.eq(db_plan.id.clone()))
        .first(&h.db)
        .unwrap()
        .unwrap();
    let next = row.next_run.unwrap();
    assert!(
        next >= before + chrono::Duration::seconds(5399)
            && next <= Utc::now() + chrono::Duration::seconds(5400)
    );
    assert_eq!(row.schedule, json!({}));

    // A schedule: weekdays kept once and in order, next run at the time
    // in the plan's zone (Jakarta is UTC+7 all year).
    let (status, b) = repeat(
        &db_plan.id,
        r#","repeatSeconds":7,"schedule":{"atMinute":390,"weekdays":[5,1,5]}"#,
    );
    assert_eq!(status, StatusCode::OK, "{b}");
    assert_eq!(
        b["plan"]["schedule"],
        json!({"atMinute": 390, "weekdays": [1, 5]})
    );
    assert_eq!(b["plan"]["repeatSeconds"], "86400");
    let row = tables::VisitPlan::query()
        .filter(tables::VisitPlan::ID.eq(db_plan.id.clone()))
        .first(&h.db)
        .unwrap()
        .unwrap();
    assert_eq!(row.schedule, json!({"at_minute": 390, "weekdays": [1, 5]}));
    let next = row.next_run.unwrap();
    let local_next = next + chrono::Duration::hours(7);
    assert_eq!(local_next.format("%H:%M:%S").to_string(), "06:30:00");
    use chrono::Datelike;
    assert!(matches!(
        local_next.weekday(),
        chrono::Weekday::Mon | chrono::Weekday::Fri
    ));
    assert!(next > Utc::now() && next <= Utc::now() + chrono::Duration::days(7));
    let (_, b) = repeat(
        &db_plan.id,
        r#","schedule":{"atMinute":60,"weekdays":[0,1,2,3,4,5,6]}"#,
    );
    assert_eq!(b["plan"]["schedule"], json!({"atMinute": 60}));
    let (status, b) = repeat(&db_plan.id, r#","repeatSeconds":0"#);
    assert_eq!(status, StatusCode::OK);
    assert_eq!(b["plan"]["schedule"], Value::Null);
    assert_eq!(b["plan"]["nextRunTime"], Value::Null);

    // "Local" is the zone of the server itself.
    let (status, b) = repeat(&local.id, r#","schedule":{"atMinute":60}"#);
    assert_eq!(status, StatusCode::OK, "{b}");
    assert_eq!(b["plan"]["schedule"], json!({"atMinute": 60}));
    // Every hour needs no zone.
    let (status, _) = repeat(&local.id, r#","repeatSeconds":3600"#);
    assert_eq!(status, StatusCode::OK);

    assert_eq!(
        audits(&h.db, &h.team.id),
        [
            (
                "visit_plan.repeat".into(),
                "From the database".into(),
                "every 1h30m0s".into()
            ),
            (
                "visit_plan.repeat".into(),
                "From the database".into(),
                "06:30 on Mon, Fri".into()
            ),
            (
                "visit_plan.repeat".into(),
                "From the database".into(),
                "01:00 every day".into()
            ),
            (
                "visit_plan.repeat".into(),
                "From the database".into(),
                "stopped".into()
            ),
            (
                "visit_plan.repeat".into(),
                "Local".into(),
                "01:00 every day".into()
            ),
            (
                "visit_plan.repeat".into(),
                "Local".into(),
                "every 1h0m0s".into()
            ),
        ]
    );

    // Deleting: not while being made; the files go with the plan.
    let dir = test_data().join("visit_plans");
    std::fs::create_dir_all(&dir).unwrap();
    for f in ["customers", "salespeople"] {
        std::fs::write(dir.join(format!("{}.{f}.csv", upload.id)), "id\n").unwrap();
    }
    let delete = |id_: &str, who: &str| {
        let (status, body) = call(
            a,
            "VisitService/DeleteVisitPlan",
            &format!(r#"{{"id":"{id_}"}}"#),
            &as_(who),
        );
        (status, get(&body))
    };
    let (status, b) = delete(&running.id, &h.owner);
    assert_eq!(
        (status, b["message"].as_str()),
        (
            StatusCode::BAD_REQUEST,
            Some("Cancel this plan before deleting it.")
        )
    );
    let (status, _) = delete(&upload.id, &h.editor);
    assert_eq!(status, StatusCode::OK);
    assert!(!dir.join(format!("{}.customers.csv", upload.id)).exists());
    assert!(!dir.join(format!("{}.salespeople.csv", upload.id)).exists());
    let (status, _) = delete(&upload.id, &h.owner);
    assert_eq!(status, StatusCode::NOT_FOUND);
    let last = audits(&h.db, &h.team.id).pop().unwrap();
    assert_eq!(
        last,
        (
            "visit_plan.deleted".into(),
            "Uploaded".into(),
            String::new()
        )
    );
}

#[test]
fn forecasts_are_settled_shown_and_deleted() {
    if url_of_test().is_empty() {
        eprintln!("MIMIR_TEST_DATABASE_URL is not set; skipping");
        return;
    }
    let _one_at_a_time = serial();
    let h = home(&[]);
    // A teaching that finished: both runs made a model, not in use yet.
    let mut orders = dataset(&h.team.id, "orders", 1, "2026-02-01T00:00:00Z");
    orders.insert(&h.db).unwrap();
    let mut chance = run_on(&h.team.id, &orders.id, 3);
    chance.model_id = id();
    chance.end_time = Some(at("2026-03-02T10:00:00.25Z"));
    chance.report = json!({"kind": "binary", "accuracy": 0.8, "baseline": 0.6});
    chance.clone().insert(&h.db).unwrap();
    let mut amount = run_on(&h.team.id, &orders.id, 3);
    amount.model_id = id();
    amount.report = json!({"kind": "regression", "mae": 12.5, "base_mae": 20.0});
    amount.clone().insert(&h.db).unwrap();
    let mut taught = forecast(&h.team.id, "Taught");
    taught.chance_job_id = chance.id.clone();
    taught.amount_job_id = amount.id.clone();
    taught.proof = json!({"problem": "kept", "teachings": [{"time": "2026-01-01T00:00:00Z", "model_id": "old", "chance": 0.5, "baseline": 0.5, "amount_mae": 1.0, "examples": 9}]});
    taught.insert(&h.db).unwrap();
    // One read from a database, never taught.
    let mut db_fc = forecast(&h.team.id, "From the database");
    db_fc.driver = "postgres".into();
    db_fc.orders_query = "select * from orders".into();
    db_fc.promos_query = "select * from promos".into();
    db_fc.dsn = SecretBox::new(&KEY)
        .seal(
            "postgres://u:p@db/shop",
            &format!("visit_forecasts.dsn:{}", db_fc.id),
        )
        .unwrap();
    db_fc.insert(&h.db).unwrap();

    let rust = server(url_of_test());
    let a = rust.addr;
    let show = |id_: &str, who: &str| {
        let (status, body) = call(
            a,
            "VisitService/GetVisitForecast",
            &format!(r#"{{"id":"{id_}"}}"#),
            &as_(who),
        );
        (status, get(&body))
    };
    let (status, b) = show(&taught.id, &h.editor);
    assert_eq!(status, StatusCode::OK, "{b}");
    let f = &b["forecast"];
    assert_eq!(f["status"], "JOB_STATUS_SUCCEEDED");
    assert_eq!(f["ready"], true);
    assert_eq!(f["chanceModelId"], chance.model_id.as_str());
    assert_eq!(f["amountModelId"], amount.model_id.as_str());
    assert_eq!(f["chanceScore"], 0.8);
    assert_eq!(f["amountBaselineMae"], 20.0);
    assert_eq!(f["source"], "upload");
    assert_eq!(f["findings"]["customers"], 3);
    assert_eq!(f["findings"]["examples"], "120");
    assert_eq!(f["findings"]["daysOff"], 3);
    assert_eq!(
        f["findings"]["daysOffComing"][0],
        json!({"date": "2026-03-03", "endDate": "2026-03-04", "name": "Leave"})
    );
    assert_eq!(f["promos"], true);
    assert_eq!(f["daysOff"], true);
    let row = tables::VisitForecast::query()
        .filter(tables::VisitForecast::ID.eq(taught.id.clone()))
        .first(&h.db)
        .unwrap()
        .unwrap();
    assert_eq!(row.chance_model_id, chance.model_id);
    assert_eq!(row.proof["problem"], "kept");
    assert_eq!(
        row.proof["teachings"][1],
        json!({"time": "2026-03-02T10:00:00.25Z", "model_id": chance.model_id, "chance": 0.8, "baseline": 0.6, "amount_mae": 12.5, "examples": 120})
    );
    // Noted once.
    show(&taught.id, &h.owner);
    let row = tables::VisitForecast::query()
        .filter(tables::VisitForecast::ID.eq(taught.id.clone()))
        .first(&h.db)
        .unwrap()
        .unwrap();
    assert_eq!(row.proof["teachings"].as_array().unwrap().len(), 2);

    // The queries show only to those who may query databases.
    let (_, b) = show(&db_fc.id, &h.editor);
    assert_eq!(b["forecast"]["queries"], Value::Null);
    assert_eq!(b["forecast"]["status"], "JOB_STATUS_CANCELLED");
    assert_eq!(b["forecast"]["sourceDetail"], "postgres");
    let (_, b) = show(&db_fc.id, &h.owner);
    let q = &b["forecast"]["queries"];
    assert_eq!(q[0]["table"], "orders");
    assert_eq!(
        q[0]["columns"],
        json!(["customer_id", "order_date", "amount"])
    );
    assert_eq!(q[1]["table"], "promos");
    let (status, _) = show("01900000-0000-7000-8000-00000000ffff", &h.owner);
    assert_eq!(status, StatusCode::NOT_FOUND);
    let (status, body) = call(a, "VisitService/ListVisitForecasts", "{}", &as_(&h.owner));
    assert_eq!(status, StatusCode::OK);
    assert_eq!(get(&body)["forecasts"].as_array().unwrap().len(), 2);

    let repeat = |id_: &str, s: i64| {
        let (status, body) = call(
            a,
            "VisitService/SetVisitForecastRepeat",
            &format!(r#"{{"id":"{id_}","repeatSeconds":{s}}}"#),
            &as_(&h.owner),
        );
        (status, get(&body))
    };
    let (status, b) = repeat(&taught.id, 3600);
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(
        b["message"],
        "Uploaded files don't change, so they can't be taught again on a schedule. Read the orders from a database to keep learning."
    );
    let (status, b) = repeat(&db_fc.id, 60);
    assert_eq!(
        (status, b["message"].as_str()),
        (
            StatusCode::BAD_REQUEST,
            Some("Keep learning every hour at most often, and at least every 90 days.")
        )
    );
    let (status, b) = repeat(&db_fc.id, 7 * 86400);
    assert_eq!(status, StatusCode::OK, "{b}");
    assert_eq!(b["forecast"]["repeatSeconds"], "604800");
    assert!(b["forecast"]["nextRunTime"].is_string());
    let (_, b) = repeat(&db_fc.id, 0);
    assert_eq!(b["forecast"]["nextRunTime"], Value::Null);

    // Deleting takes a forecast's models and files with it.
    let delete = |id_: &str| {
        let (status, body) = call(
            a,
            "VisitService/DeleteVisitForecast",
            &format!(r#"{{"id":"{id_}"}}"#),
            &as_(&h.owner),
        );
        (status, get(&body))
    };
    let (status, b) = delete(&taught.id);
    assert_eq!(status, StatusCode::OK, "{b}");
    let dir = test_data().join("visit_forecasts");
    std::fs::create_dir_all(&dir).unwrap();
    for f in ["orders", "log-2"] {
        std::fs::write(dir.join(format!("{}.{f}.csv", db_fc.id)), "x\n").unwrap();
    }
    let (status, _) = delete(&db_fc.id);
    assert_eq!(status, StatusCode::OK);
    assert!(!dir.join(format!("{}.orders.csv", db_fc.id)).exists());
    assert!(!dir.join(format!("{}.log-2.csv", db_fc.id)).exists());
    let (status, b) = delete(&db_fc.id);
    assert_eq!(
        (status, b["message"].as_str()),
        (
            StatusCode::NOT_FOUND,
            Some("That visit forecast doesn't exist.")
        )
    );
    assert_eq!(
        audits(&h.db, &h.team.id),
        [
            (
                "visit_forecast.repeat".into(),
                "From the database".into(),
                "taught again every 168h0m0s".into()
            ),
            (
                "visit_forecast.repeat".into(),
                "From the database".into(),
                "taught only when asked".into()
            ),
            (
                "visit_forecast.deleted".into(),
                "Taught".into(),
                String::new()
            ),
            (
                "visit_forecast.deleted".into(),
                "From the database".into(),
                String::new()
            ),
        ]
    );
}

#[test]
fn examples_are_made() {
    if url_of_test().is_empty() {
        eprintln!("MIMIR_TEST_DATABASE_URL is not set; skipping");
        return;
    }
    use base64::Engine;
    let b64 = |b: &[u8]| base64::engine::general_purpose::STANDARD.encode(b);
    let _one_at_a_time = serial();
    let h = home(&[]);
    let rust = server(url_of_test());
    let a = rust.addr;
    let ask = |method: &str, body: &str| {
        let (status, body) = call(a, method, body, &as_(&h.editor));
        (status, get(&body))
    };

    let (status, b) = ask("VisitService/GetVisitPlanExample", "{}");
    assert_eq!(status, StatusCode::OK, "{b}");
    let (customers, people) = visits::example::visits("", &[]);
    assert_eq!(b["customersCsv"], b64(&customers));
    assert_eq!(b["salespeopleCsv"], b64(&people));
    assert_eq!(b["customersName"], "example-customers.csv");
    assert_eq!(b["salespeopleName"], "example-salespeople.csv");
    assert_eq!(
        b["salespeople"][0],
        json!({"id": "S-01", "name": "Andi", "startLatitude": -6.138, "startLongitude": 106.865,
               "dayStartMinute": 480, "dayEndMinute": 1020, "maxVisits": 8, "area": "North",
               "monthlyTarget": 32000000})
    );
    assert_eq!(b["salespeople"].as_array().map(Vec::len), Some(4));

    // An example for a model has its columns, so the model must be there.
    let (missing, body) = (id(), |id: &str| format!(r#"{{"modelId":"{id}"}}"#));
    let (status, b) = ask("VisitService/GetVisitPlanExample", &body(&missing));
    assert_eq!(
        (status, b["message"].as_str()),
        (
            StatusCode::NOT_FOUND,
            Some(format!("No model with id \"{missing}\".").as_str())
        )
    );

    let today = visits::example::today();
    let (status, b) = ask("VisitService/GetVisitForecastExample", "{}");
    assert_eq!(status, StatusCode::OK, "{b}");
    let (orders, visits_, promos) = visits::example::orders(today);
    assert_eq!(b["ordersCsv"], b64(&orders));
    assert_eq!(b["visitsCsv"], b64(&visits_));
    assert_eq!(b["promosCsv"], b64(&promos));
    assert_eq!(b["daysOffCsv"], b64(&visits::example::days_off(today)));
    for (k, v) in [
        ("ordersName", "example-orders.csv"),
        ("visitsName", "example-visits.csv"),
        ("promosName", "example-promos.csv"),
        ("daysOffName", "example-days-off.csv"),
    ] {
        assert_eq!(b[k], v);
    }

    let (status, b) = ask("VisitService/GetHistoryExample", "{}");
    assert_eq!(status, StatusCode::OK, "{b}");
    let (invoices, visits_, companies) = visits::example::history(today);
    assert_eq!(b["logCsvs"], json!([b64(&invoices), b64(&visits_)]));
    assert_eq!(
        b["logNames"],
        json!(["example-invoices.csv", "example-visits.csv"])
    );
    assert_eq!(b["detailsCsv"], b64(&companies));
    assert_eq!(b["detailsName"], "example-companies.csv");
    assert_eq!(b["spec"]["logs"][1]["name"], "visits");
    assert_eq!(b["spec"]["question"]["name"], "invoice_next_30d");
}

#[test]
fn cancelling_a_repeating_plan_ends_only_that_run() {
    if url_of_test().is_empty() {
        eprintln!("MIMIR_TEST_DATABASE_URL is not set; skipping");
        return;
    }
    let _one_at_a_time = serial();
    let h = home(&[]);
    let day = chrono::Duration::days(1);
    let making = |name: &str, change: &dyn Fn(&mut tables::VisitPlan)| {
        let mut p = plan(&h.team.id, name, "2026-03-01T00:00:05Z");
        p.driver = "postgres".into();
        p.customers_query = "select * from customers".into();
        (p.status, p.end_time, p.stage) = (2, None, "Planning the days".into());
        p.repeat_seconds = day.num_seconds();
        change(&mut p);
        p.insert(&h.db).unwrap();
        p.id
    };
    let row = |id: &str| {
        let found = tables::VisitPlan::find(&h.db, id.to_owned());
        found.unwrap().unwrap()
    };
    let rust = server(url_of_test());
    // The plan as the call gives it back, and its row.
    let cancel = |id: &str| {
        let body = format!(r#"{{"id":"{id}"}}"#);
        let method = "VisitService/CancelVisitPlan";
        let (status, body) = call(rust.addr, method, &body, &as_(&h.owner));
        assert_eq!(status, StatusCode::OK, "{body}");
        let shown = get(&body)["plan"].clone();
        assert_eq!(shown["status"], "JOB_STATUS_CANCELLED");
        let kept = row(id);
        assert_eq!(kept.stage, "");
        (shown, kept)
    };

    // Every day: queueing it for this run took its next one away.
    let nightly = making("Nightly", &|_| {});
    let before = Utc::now();
    let (shown, kept) = cancel(&nightly);
    let next = kept.next_run.unwrap();
    // The database keeps milliseconds.
    assert!(next - day > before - Duration::from_millis(1) && next - day <= Utc::now());
    assert!(shown["nextRunTime"].is_string(), "{shown}");
    kinetio::Runtime::new().unwrap().block_on(async {
        let pg = AsyncPgDb::connect(&url_of_test()).await.unwrap();
        let soon = next - Duration::from_secs(1);
        visits::plan_store::queue_due(&pg, soon).await.unwrap();
        assert_eq!(row(&nightly).status, 5);
        visits::plan_store::queue_due(&pg, next).await.unwrap();
        assert_eq!(row(&nightly).status, 1);
    });

    // On a schedule: the next Monday or Friday at half past six in Jakarta,
    // which is seven hours ahead all year. Its last time passed as it ran.
    let weekly = making("Weekly", &|p| {
        p.schedule = json!({"at_minute": 390, "weekdays": [1, 5]});
        p.next_run = Some(at("2026-03-01T00:00:00Z"));
    });
    let before = Utc::now();
    let next = cancel(&weekly).1.next_run.unwrap();
    assert!(next > before && next <= Utc::now() + chrono::Duration::days(7));
    let there = (next + chrono::Duration::hours(7)).format("%a %H:%M:%S");
    let there = there.to_string();
    assert!(
        ["Mon 06:30:00", "Fri 06:30:00"].contains(&there.as_str()),
        "{there}"
    );

    // Made by hand before its time: that time stays. And one that doesn't
    // repeat has none.
    let ahead = Some(at("2100-03-01T00:00:00Z"));
    let early = making("Early", &|p| p.next_run = ahead);
    assert_eq!(cancel(&early).1.next_run, ahead);
    let once = making("Once", &|p| p.repeat_seconds = 0);
    assert_eq!(cancel(&once).1.next_run, None);
    tables::VisitPlan::query()
        .filter(tables::VisitPlan::TEAM_ID.eq(Some(h.team.id.clone())))
        .delete(&h.db)
        .unwrap();
}

/// What a call of VisitService answers.
fn ask(addr: SocketAddr, method: &str, body: &Value, who: &str) -> (StatusCode, Value) {
    let method = format!("VisitService/{method}");
    let (status, body) = call(addr, &method, &body.to_string(), &as_(who));
    (status, get(&body))
}

/// The list of a plan's salespeople has a line on each. Every word about their
/// visits, which can take a megabyte for each, is for their own page.
#[test]
fn salespeople_are_listed_without_their_visits() {
    let url = url_of_test();
    if url.is_empty() {
        eprintln!("MIMIR_TEST_DATABASE_URL is not set; skipping");
        return;
    }
    let _one_at_a_time = serial();
    let h = home(&[]);
    let mut made = plan(&h.team.id, "Wide", "2026-03-01T00:00:05Z");
    made.insert(&h.db).unwrap();
    for (sid, name, covered) in [("S-2", "Budi", 0.75), ("S-1", "Andi", 0.25)] {
        let mut sp = person(&made.id, sid, name, "North", covered);
        sp.problem = "It rained.".into();
        sp.days_off = json!([{"date": "2026-03-03", "name": "Holiday"}]);
        sp.detail = unreadable();
        sp.insert(&h.db).unwrap();
    }
    let rust = server(url);
    let of_plan = json!({"planId": made.id});
    let (status, b) = ask(rust.addr, "ListPlanSalespeople", &of_plan, &h.owner);
    assert_eq!(status, StatusCode::OK, "{b}");
    assert_eq!(b["total"], 2);
    let line = |id: &str, name: &str, covered: f64| {
        json!({"id": id, "name": name, "area": "North", "customers": 2, "visits": 1, "km": 6.25,
            "covered": covered, "likelyLeft": 1, "problem": "It rained.", "workDays": 2,
            "daysOff": [{"date": "2026-03-03", "name": "Holiday"}]})
    };
    let lines = [line("S-1", "Andi", 0.25), line("S-2", "Budi", 0.75)];
    assert_eq!(b["salespeople"], json!(lines));
    let one = json!({"planId": made.id, "salespersonId": "S-1"});
    let (status, b) = ask(rust.addr, "GetSalespersonPlan", &one, &h.owner);
    assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR, "{b}");
    tables::VisitPlanSalesperson::query()
        .filter(tables::VisitPlanSalesperson::PLAN_ID.eq(made.id.clone()))
        .delete(&h.db)
        .unwrap();
}

/// The page of the forecasts asks every few seconds while one is taught.
/// However many there are, that takes a few questions, and what the models of
/// the runs that are over proved is read once.
#[test]
fn many_forecasts_are_listed_with_a_few_questions() {
    let url = url_of_test();
    if url.is_empty() {
        eprintln!("MIMIR_TEST_DATABASE_URL is not set; skipping");
        return;
    }
    let _one_at_a_time = serial();
    let db = PgDb::connect(&url).unwrap();
    let team = Passing::new(&db, "Many forecasts");
    let owner = user(&db, &team.id, &format!("mf-{}@example.com", id()), 4, "");
    let (_, owner) = session(&db, &owner);
    let mut orders = dataset(&team.id, "orders", 1, "2026-02-01T00:00:00Z");
    orders.insert(&db).unwrap();
    let mut shop = tables::Connection {
        id: id(),
        create_time: at("2026-01-02T00:00:00Z"),
        name: "Shop".into(),
        team_id: Some(team.id.clone()),
        kind: "postgres".into(),
        settings: unreadable(),
        secret: String::new(),
        check_time: None,
        check_ok: false,
        check_message: String::new(),
        created_by: String::new(),
    };
    shop.insert(&db).unwrap();
    // The first dozen have fifty kilobytes in what is told of them.
    let long = |n: i32| "9".repeat(if n <= 12 { 50 << 10 } else { 1 });
    // A run that is over.
    let report = |kind: &str, n: i32| {
        json!({"kind": kind, "accuracy": 0.5 + f64::from(n) / 100.0, "baseline": 0.5,
            "mae": n, "base_mae": 2 * n, "guesses": long(n)})
    };
    let run = |kind: &str, n: i32| {
        let mut r = run_on(&team.id, &orders.id, 3);
        (r.model_id, r.end_time) = (id(), Some(at("2026-03-02T10:00:00Z")));
        (r.history, r.report) = (unreadable(), report(kind, n));
        r.insert(&db).unwrap();
        r
    };
    // They have more runs than one statement asks for.
    let mut all = Vec::new();
    for n in 1..=60 {
        let (chance, amount) = (run("binary", n), run("regression", n));
        let mut fc = forecast(&team.id, &format!("Forecast {n}"));
        fc.create_time -= chrono::Duration::minutes(n.into());
        fc.chance_job_id = chance.id.clone();
        fc.amount_job_id = amount.id.clone();
        fc.proof = json!({"problem": "kept", "months": long(n)});
        if n % 2 == 0 {
            // From the shop's database, or one whose connection is gone.
            fc.driver = "postgres".into();
            fc.connection_id = if n % 4 == 0 { shop.id.clone() } else { id() };
        }
        fc.insert(&db).unwrap();
        all.push((fc, chance));
    }

    let line = Line::to(&url);
    let rust = server(line.url());
    let list = || {
        let (status, b) = ask(rust.addr, "ListVisitForecasts", &json!({}), &owner);
        assert_eq!(status, StatusCode::OK, "{b}");
        b["forecasts"].as_array().unwrap().clone()
    };
    let told = list();
    // The reports were read a few at a time.
    let came = line.came();
    assert!(came.most < 700 << 10, "{came:?}");
    let names: Vec<_> = told.iter().map(|f| f["name"].as_str().unwrap()).collect();
    let want: Vec<_> = all.iter().map(|(fc, _)| fc.name.as_str()).collect();
    assert_eq!(names, want, "newest first");
    for (n, f) in (1..).zip(&told) {
        assert_eq!(f["status"], "JOB_STATUS_SUCCEEDED", "{f}");
        assert_eq!(f["chanceScore"], 0.5 + f64::from(n) / 100.0);
        assert_eq!(f["chanceBaseline"], 0.5);
        assert_eq!(
            (&f["amountMae"], &f["amountBaselineMae"]),
            (&n.into(), &(2 * n).into())
        );
        let from = match n % 4 {
            0 => "Shop",
            2 => "postgres",
            _ => "uploaded files",
        };
        assert_eq!(f["sourceDetail"], from, "{f}");
    }
    // Their models are in use now, which each one's proof tells of beside
    // what it told before.
    let kept = |fc: &tables::VisitForecast| {
        let row = tables::VisitForecast::find(&db, fc.id.clone());
        row.unwrap().unwrap()
    };
    for (fc, chance) in &all {
        let row = kept(fc);
        assert_eq!(row.chance_model_id, chance.model_id);
        assert_eq!(row.proof["problem"], "kept");
        assert_eq!(row.proof["months"], fc.proof["months"]);
        let taught = row.proof["teachings"].as_array().unwrap();
        assert_eq!(taught.len(), 1, "{taught:?}");
        assert_eq!(taught[0]["model_id"], chance.model_id.as_str());
    }

    line.came();
    assert_eq!(list(), told);
    let came = line.came();
    assert!(came.asked < 12, "{came:?}");
    assert!(came.bytes < 100 << 10, "{came:?}");
    // Asked for on its own, each says the same.
    for f in &told {
        let (status, b) = ask(
            rust.addr,
            "GetVisitForecast",
            &json!({"id": f["id"]}),
            &owner,
        );
        assert_eq!(status, StatusCode::OK, "{b}");
        assert_eq!(&b["forecast"], f);
    }

    // One is taught again: how it goes shows at once, and then how it went.
    let mut again = run_on(&team.id, &orders.id, 2);
    again.insert(&db).unwrap();
    let mut fc = kept(&all[0].0);
    fc.chance_job_id = again.id.clone();
    fc.update(&db).unwrap();
    assert_eq!(list()[0]["status"], "JOB_STATUS_RUNNING");
    (again.status, again.model_id) = (3, id());
    (again.report, again.end_time) = (report("binary", 40), Some(at("2026-03-03T10:00:00Z")));
    again.update(&db).unwrap();
    let f = &list()[0];
    assert_eq!(
        (&f["status"], &f["chanceScore"]),
        (&"JOB_STATUS_SUCCEEDED".into(), &0.9.into())
    );
    assert_eq!(f["chanceModelId"], again.model_id.as_str());
    // Taken up again, it ends with another report.
    (again.report, again.end_time) = (report("binary", 45), Some(at("2026-03-03T11:00:00Z")));
    again.update(&db).unwrap();
    assert_eq!(list()[0]["chanceScore"], 0.95);
}

/// A plan is shown with the names of what ranks it, and reads nothing else of
/// them.
#[test]
fn a_plan_reads_only_the_names_of_what_ranks_it() {
    let url = url_of_test();
    if url.is_empty() {
        eprintln!("MIMIR_TEST_DATABASE_URL is not set; skipping");
        return;
    }
    let _one_at_a_time = serial();
    let db = PgDb::connect(&url).unwrap();
    let team = Passing::new(&db, "Names");
    let owner = user(&db, &team.id, &format!("na-{}@example.com", id()), 4, "");
    let (_, owner) = session(&db, &owner);
    let mut m = model(&team.id, "Who to visit");
    m.columns = unreadable();
    m.insert(&db).unwrap();
    let mut fc = forecast(&team.id, "North");
    (fc.findings, fc.proof, fc.spec) = (unreadable(), unreadable(), unreadable());
    let mut solution = tables::Solution {
        id: id(),
        create_time: at("2026-03-01T00:00:00Z"),
        name: "Reorder".into(),
        team_id: Some(team.id.clone()),
        about: String::new(),
        dataset_id: String::new(),
        steps: unreadable(),
        created_by: String::new(),
        driver: String::new(),
        dsn: String::new(),
        connection_id: String::new(),
        source_query: String::new(),
    };
    // Each has a connection string, which has to be one of its own.
    let seal = |what: &str, id: &str| {
        let secrets = SecretBox::new(&KEY);
        secrets.seal("postgres://u:p@db/shop", &format!("{what}.dsn:{id}"))
    };
    fc.dsn = seal("visit_forecasts", &fc.id).unwrap();
    solution.dsn = seal("solutions", &solution.id).unwrap();
    fc.insert(&db).unwrap();
    solution.insert(&db).unwrap();
    let mut made = plan(&team.id, "Ranked", "2026-03-01T00:00:05Z");
    made.model_id = m.id.clone();
    made.settings = json!({"days": 2, "forecast_id": fc.id, "solution_id": solution.id});
    made.insert(&db).unwrap();

    let rust = server(url);
    let show = || {
        let (status, b) = ask(rust.addr, "GetVisitPlan", &json!({"id": made.id}), &owner);
        assert_eq!(status, StatusCode::OK, "{b}");
        let p = &b["plan"];
        let names = ["modelName", "forecastName", "solutionName"];
        names.map(|name| p[name].as_str().unwrap_or("").to_owned())
    };
    assert_eq!(show(), ["Who to visit", "North", "Reorder"]);
    let (status, b) = ask(rust.addr, "ListVisitPlans", &json!({}), &owner);
    assert_eq!(status, StatusCode::OK, "{b}");
    assert_eq!(b["plans"][0]["modelName"], "Who to visit");
    // One that was put there by hand, from another row, doesn't open.
    let set = |dsn: String| {
        let row = tables::Solution::query().filter(tables::Solution::ID.eq(solution.id.clone()));
        row.update(&db, vec![tables::Solution::DSN.set(dsn)])
            .unwrap();
    };
    set(seal("solutions", &fc.id).unwrap());
    assert_eq!(show(), ["Who to visit", "North", "a deleted solution"]);
}

/// The latest plan that has a salesperson is asked of the database, however
/// many were made since.
#[test]
fn a_salesperson_is_found_in_an_old_plan_with_a_few_questions() {
    let url = url_of_test();
    if url.is_empty() {
        eprintln!("MIMIR_TEST_DATABASE_URL is not set; skipping");
        return;
    }
    let _one_at_a_time = serial();
    let h = home(&[]);
    let made = at("2026-03-01T00:00:05Z");
    for n in 0..120 {
        let mut p = plan(&h.team.id, &format!("Plan {n}"), "2026-03-01T00:00:05Z");
        p.end_time = Some(made + chrono::Duration::minutes(n));
        p.insert(&h.db).unwrap();
        // Only the first three have her.
        let who = if n < 3 { "S-1" } else { "S-2" };
        person(&p.id, who, "Ana", "North", 0.4)
            .insert(&h.db)
            .unwrap();
    }
    let line = Line::to(&url);
    let rust = server(line.url());
    let find = |who: &str| {
        let body = json!({"salespersonId": who});
        ask(rust.addr, "GetSalespersonPlan", &body, &h.owner)
    };
    let (status, b) = find("S-2");
    assert_eq!(status, StatusCode::OK, "{b}");
    assert_eq!(b["plan"]["name"], "Plan 119");
    line.came();
    let (status, b) = find("S-1");
    let came = line.came();
    assert_eq!(status, StatusCode::OK, "{b}");
    assert_eq!(b["plan"]["name"], "Plan 2");
    assert!(came.asked < 15, "{came:?}");
}

/// A model that a forecast has in use is picked through the forecast. Which
/// one has it is asked of the database: what forecasts found stays there.
#[test]
fn a_forecasts_own_model_ranks_no_plan() {
    let url = url_of_test();
    if url.is_empty() {
        eprintln!("MIMIR_TEST_DATABASE_URL is not set; skipping");
        return;
    }
    let _one_at_a_time = serial();
    let db = PgDb::connect(&url).unwrap();
    let team = Passing::new(&db, "Picked");
    let owner = user(&db, &team.id, &format!("pi-{}@example.com", id()), 4, "");
    let (_, owner) = session(&db, &owner);
    let about = |name: &str, column: &str| {
        let mut m = model(&team.id, name);
        m.labels = vec!["no".into(), "yes".into()];
        m.columns = json!([{"name": column, "kind": "number"}]);
        m.insert(&db).unwrap();
        m
    };
    let visits = "days_since_last_visit";
    let (chance, amount) = (about("Chance", visits), about("Amount", visits));
    let (asked, free, age) = (
        about("Asked", visits),
        about("Free", visits),
        about("Age", "age"),
    );
    let using = |name: &str, minutes: i64, change: &dyn Fn(&mut tables::VisitForecast)| {
        let mut fc = forecast(&team.id, name);
        fc.create_time += chrono::Duration::minutes(minutes);
        (fc.findings, fc.proof) = (unreadable(), unreadable());
        change(&mut fc);
        fc.insert(&db).unwrap();
    };
    using("Older", 0, &|fc| fc.chance_model_id = chance.id.clone());
    using("North", 1, &|fc| {
        fc.chance_model_id = chance.id.clone();
        fc.amount_model_id = amount.id.clone();
    });
    using("Orders", 2, &|fc| {
        fc.chance_model_id = asked.id.clone();
        fc.question = "chance".into();
    });

    let rust = server(url);
    let why = |m: &tables::MlModel| {
        let body = json!({"modelId": m.id});
        let (_, b) = ask(rust.addr, "GetVisitPlanExample", &body, &owner);
        b["message"].as_str().unwrap_or("").to_owned()
    };
    for m in [&chance, &amount] {
        let want = format!(
            "{} was taught by the sales forecast North; pick that forecast instead.",
            m.name
        );
        assert_eq!(why(m), want);
    }
    assert_eq!(
        why(&asked),
        "Asked learns from orders and is asked by customer_id; ask it in a solution, and rank the plan by the solution."
    );
    assert_eq!(why(&free), "");
    assert!(why(&age).starts_with("Age isn't about visiting customers"));
}
