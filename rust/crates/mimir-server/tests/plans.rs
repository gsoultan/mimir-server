// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! What of VisitService asks models or queues work, on a Rust server with
//! nothing behind it: plans tried and made, forecasts made, taught, proved
//! and deleted, and the loop that works through the plans. The models are
//! ones the Go server taught (testdata/asked_forecasts). Needs
//! MIMIR_TEST_DATABASE_URL; without it each test says so and passes.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod common;

use std::collections::HashSet;

use base64::Engine as _;
use common::asked::{text, Home};
use common::taught::taught;
use common::*;
use mimir_server::background::start::{Loops, FINISH};
use mimir_server::background::Stop;
use serde_json::{json, Value};

const SUCCEEDED: i32 = 3;
const FAILED: i32 = 4;
const CANCELLED: i32 = 5;

fn b64(b: &str) -> String {
    base64::engine::general_purpose::STANDARD.encode(b)
}

/// A server on its own over a team that has forecasts.
struct Site {
    h: Home,
    shared: Shared,
    server: Running,
    cookie: String,
}

/// None without a test database.
fn site() -> Option<Site> {
    if url_of_test().is_empty() {
        eprintln!("skipped: MIMIR_TEST_DATABASE_URL is not set");
        return None;
    }
    let h = Home::new();
    for dir in ["visit_plans", "datasets"] {
        std::fs::create_dir_all(h.data.0.join(dir)).unwrap();
    }
    let owner = user(&h.db, &h.team, &format!("po-{}@example.com", id()), 4, "");
    let (_, cookie) = session(&h.db, &owner);
    let shared = alone(url_of_test(), &h.data.0);
    let server = serve(shared.clone());
    Some(Site {
        h,
        shared,
        server,
        cookie,
    })
}

impl Site {
    fn ask(&self, method: &str, body: &Value) -> Result<Value, String> {
        let as_ = [("cookie", self.cookie.as_str()), ("user-agent", CHROME)];
        let (status, body) = call(self.server.addr, method, &body.to_string(), &as_);
        if status == StatusCode::OK {
            Ok(json(&body))
        } else {
            Err(text(&json(&body)["message"]))
        }
    }

    fn visit(&self, method: &str, body: &Value) -> Result<Value, String> {
        self.ask(&format!("VisitService/{method}"), body)
    }

    /// The customers of the forecasts, each somewhere in the city.
    fn customers(&self) -> String {
        let orders = text(&self.h.asked["orders"]["orders"]);
        let mut seen = HashSet::new();
        let mut out = String::from("customer_id,name,latitude,longitude,priority\n");
        for id in orders.lines().skip(1).filter_map(|l| l.split(',').nth(1)) {
            if !id.is_empty() && seen.insert(id.to_owned()) {
                let n = seen.len();
                let at = |from: f64, by: usize| from + (n * by % 17) as f64 / 200.0;
                let (lat, lon) = (at(-6.25, 5), at(106.78, 7));
                out += &format!("{id},Shop {n},{lat},{lon},0.{:02}\n", n * 7 % 100);
            }
        }
        out
    }

    fn settings(&self, more: Value) -> Value {
        let mut s = json!({
            "customersCsv": b64(&self.customers()),
            "salespeople": [{"id": "S1", "name": "Andi", "startLatitude": -6.2, "startLongitude": 106.8,
                             "dayStartMinute": 480, "dayEndMinute": 1020, "maxVisits": 4}],
            "days": 3, "startDate": "2026-12-29", "timeZone": "Asia/Jakarta",
        });
        let more = more.as_object().unwrap().clone();
        s.as_object_mut().unwrap().extend(more);
        s
    }

    fn simulate(&self, more: Value) -> Result<Value, String> {
        self.visit(
            "SimulateVisitPlan",
            &json!({"settings": self.settings(more)}),
        )
    }

    fn plan(&self, id: &str) -> tables::VisitPlan {
        let found = tables::VisitPlan::find(&self.h.db, id.to_owned());
        found.unwrap().unwrap()
    }

    /// The id of a second forecast that asks the models of the one for both.
    fn twin(&self) -> String {
        let mut row = self.h.row("both");
        let from = std::mem::replace(&mut row.id, id());
        row.insert(&self.h.db).unwrap();
        let kept = self.h.data.0.join("visit_forecasts");
        for what in ["orders", "visits", "promos"] {
            let _ = std::fs::copy(
                kept.join(format!("{from}.{what}.csv")),
                kept.join(format!("{}.{what}.csv", row.id)),
            );
        }
        row.id
    }

    fn jobs_of(&self, forecast: &str) -> Vec<tables::TrainingJob> {
        let q = tables::TrainingJob::query();
        q.filter(tables::TrainingJob::FORECAST_ID.eq(forecast.to_owned()))
            .all(&self.h.db)
            .unwrap()
    }
}

/// The customers a tried plan visits, in order.
fn visited(plan: &Value) -> Vec<Value> {
    let people = plan["salespeople"].as_array().unwrap().iter();
    let days = people.flat_map(|p| p["days"].as_array().unwrap());
    days.filter_map(|d| d["visits"].as_array())
        .flatten()
        .map(|v| v["customer"].clone())
        .collect()
}

#[test]
fn a_plan_is_tried_by_each_way_to_rank_customers() {
    let Some(s) = site() else { return };
    let own = s.simulate(json!({})).unwrap();
    assert!(visited(&own).len() > 8, "{own}");

    let plan = s.simulate(json!({"forecastId": s.h.ids["both"]})).unwrap();
    for c in visited(&plan) {
        assert!(!text(&c["reason"]).is_empty(), "{c}");
        for field in ["chance", "orderValue"] {
            assert!(c[field].as_f64().unwrap() > 0.0, "{field}: {c}");
        }
    }
    // A list saved in an old Windows encoding is read all the same.
    let latin = s.customers().replace("Shop", "Caf\u{e9}");
    let latin: Vec<u8> = latin.chars().map(|c| c as u8).collect();
    let latin = base64::engine::general_purpose::STANDARD.encode(latin);
    let latin = visited(&s.simulate(json!({"customersCsv": latin})).unwrap());
    assert!(text(&latin[0]["name"]).starts_with("Caf\u{fffd} "));
    // One model taught from orders ranks through a solution only.
    for key in ["chance", "amount", "yes", "count"] {
        let why = s.simulate(json!({"forecastId": s.h.ids[key]})).unwrap_err();
        let end = " is one model taught from orders, not an order forecast. Ask it in a solution, and rank by the solution.";
        let name = text(&s.h.asked["forecasts"][key]["name"]);
        assert_eq!(why, format!("{name}{end}"));
    }

    // A solution that asks the forecast.
    let steps = json!({
        "questions": [{"forecastId": s.h.ids["both"], "label": "Sales"}],
        "result": {"shape": "ranked", "by": "Sales", "top": 5, "keep": ["customer_id"]},
    });
    let made = json!({"name": "Ranks", "rows": {"csv": b64(&s.customers())}, "steps": steps});
    let made = s.ask("SolutionService/CreateSolution", &made).unwrap();
    let solution = text(&made["solution"]["id"]);
    let by = |column: &str| s.simulate(json!({"solutionId": solution, "solutionColumn": column}));
    let plan = by("Sales").unwrap();
    assert_eq!(plan["plan"]["solutionName"], "Ranks");
    // The solution's answers, not the 0.xx of the list's own column.
    for c in visited(&plan) {
        assert!(c["chance"].as_f64() > Some(1.0), "{c}");
    }
    assert!(by("Nothing").unwrap_err().contains("Nothing"));

    // One model alone, whose columns the list lacks.
    let m = taught(&s.h.db, &s.h.team, "Spend", "number-linear").model;
    let file = format!("models/{}.mim", m.id);
    std::fs::copy(test_data().join(&file), s.h.data.0.join(&file)).unwrap();
    let why = s.simulate(json!({"modelId": m.id}));
    assert!(why.is_err() || visited(&why.unwrap()).len() > 8);
    let two = json!({"modelId": m.id, "forecastId": s.h.ids["both"]});
    assert!(s.simulate(two).is_err());
}

/// Waits until `done`, a little at a time, for thirty seconds at most.
fn until(what: &str, mut done: impl FnMut() -> bool) {
    for _ in 0..3000 {
        if done() {
            return;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    panic!("{what} didn't happen in time");
}

/// The loop as a server starts it, looking at the queue every `every`.
fn looping(shared: &Shared, every: Duration) -> Loops {
    let mut loops = Loops::default();
    let work = move |shared: Shared, stop: Stop| {
        let visits = Core::new(&shared).visits();
        visits.run_visit_plans(shared.plans, stop, every)
    };
    loops.own("visit plans", shared, work).unwrap();
    loops
}

/// Clears what tests before this one left waiting.
fn clear(db: &PgDb) {
    tables::VisitPlan::query()
        .filter(tables::VisitPlan::STATUS.le(2))
        .delete(db)
        .unwrap();
    tables::VisitForecast::query()
        .filter(tables::VisitForecast::REPEAT_SECONDS.gt(0))
        .delete(db)
        .unwrap();
}

#[test]
fn plans_are_made_one_after_another_and_again_when_due() {
    let _one = serial();
    let Some(s) = site() else { return };
    let db = &s.h.db;
    clear(db);
    let create = |name: &str, more: Value| {
        let body = json!({"name": name, "settings": s.settings(more)});
        let made = s.visit("CreateVisitPlan", &body).unwrap();
        assert_eq!(made["plan"]["status"], "JOB_STATUS_QUEUED");
        text(&made["plan"]["id"])
    };
    let both = json!({"forecastId": s.h.ids["both"]});
    let weekly = create("Weekly", both.clone());
    let deleted = s.twin();
    let gone = create("Gone", json!({"forecastId": deleted}));
    let unwanted = create("Unwanted", json!({}));
    let cancel = s.visit("CancelVisitPlan", &json!({"id": unwanted}));
    assert_eq!(cancel.unwrap()["plan"]["status"], "JOB_STATUS_CANCELLED");
    tables::VisitForecast::query()
        .filter(tables::VisitForecast::ID.eq(deleted))
        .delete(db)
        .unwrap();
    // An upload can't be made again on a schedule, a database's list can.
    let set = |change: Vec<_>| {
        let q = tables::VisitPlan::query();
        let q = q.filter(tables::VisitPlan::ID.eq(weekly.clone()));
        q.update(db, change).unwrap()
    };
    let refused =
        json!({"name": "No", "settings": s.settings(json!({})), "repeatSeconds": 7 * 24 * 3600});
    let refused = s.visit("CreateVisitPlan", &refused).unwrap_err();
    assert_eq!(refused, "Only a plan whose customers come from a database can be made again on a schedule; an upload or a dataset stays the same.");
    set(vec![tables::VisitPlan::REPEAT_SECONDS.set(7 * 24 * 3600)]);

    let running = looping(&s.shared, Duration::from_secs(60));
    until("both plans", || {
        s.plan(&weekly).status > 2 && s.plan(&gone).status > 2
    });
    let made = s.plan(&weekly);
    assert_eq!((made.status, made.error.as_str()), (SUCCEEDED, ""));
    assert!(made.visits > 8 && made.runs == 1 && made.salespeople == 1);
    let next = made.next_run.unwrap() - made.end_time.unwrap();
    assert!((next.num_seconds() - 7 * 24 * 3600).abs() <= 1, "{next}");
    let failed = s.plan(&gone);
    assert_eq!(failed.status, FAILED);
    assert_eq!(failed.error, "The visit forecast was deleted.");
    assert_eq!(s.plan(&unwanted).status, CANCELLED);

    // What it made reads back, as tried.
    let tried = s.simulate(both).unwrap();
    let people = s.visit("ListPlanSalespeople", &json!({"planId": weekly}));
    let people = people.unwrap();
    let id = &people["salespeople"][0]["id"];
    let one = json!({"planId": weekly, "salespersonId": id});
    let one = s.visit("GetSalespersonPlan", &one).unwrap();
    let ids = |v: &[Value]| v.iter().map(|c| text(&c["id"])).collect::<Vec<_>>();
    let kept = visited(&json!({"salespeople": [one["salesperson"]]}));
    assert_eq!(ids(&kept), ids(&visited(&tried)));

    // It is made again when due, woken by the kick of another.
    let past = Some(at("2026-01-01T00:00:00Z"));
    set(vec![tables::VisitPlan::NEXT_RUN.set(past)]);
    s.visit("RunVisitPlan", &json!({"id": unwanted})).unwrap();
    until("the plan again", || s.plan(&weekly).runs == 2);
    until("the other plan", || s.plan(&unwanted).status == SUCCEEDED);
    let again = s.plan(&weekly);
    assert_eq!(again.status, SUCCEEDED);
    assert!(again.next_run > made.next_run);
    running.finish(FINISH);

    let told: Vec<_> = audits(db, &s.h.team)
        .into_iter()
        .filter(|(what, ..)| what.starts_with("visit_plan.f"))
        .map(|(what, name, _)| format!("{what} {name}"))
        .collect();
    let count = |what: &str| told.iter().filter(|t| *t == what).count();
    assert_eq!(count("visit_plan.finished Weekly"), 2, "{told:?}");
    assert_eq!(count("visit_plan.failed Gone"), 1);
    assert_eq!(count("visit_plan.finished Unwanted"), 1);
}

#[test]
fn a_plan_a_stopped_server_left_is_made_at_the_next_start() {
    let _one = serial();
    let Some(s) = site() else { return };
    clear(&s.h.db);
    let body = json!({"name": "Left", "settings": s.settings(json!({}))});
    let made = s.visit("CreateVisitPlan", &body).unwrap();
    let id = text(&made["plan"]["id"]);
    tables::VisitPlan::query()
        .filter(tables::VisitPlan::ID.eq(id.clone()))
        .update(&s.h.db, vec![tables::VisitPlan::STATUS.set(2)])
        .unwrap();
    let mut loops = Loops::default();
    let start = loops.own("visit plans", &s.shared, visits::planner::serve);
    start.unwrap();
    until("the plan", || s.plan(&id).status == SUCCEEDED);
    loops.finish(FINISH);
}

#[test]
fn a_forecast_is_made_taught_proved_and_deleted() {
    let _one = serial();
    let Some(s) = site() else { return };
    let db = &s.h.db;
    clear(db);
    let file = |k: &str| b64(&text(&s.h.asked["orders"][k]));
    let body = json!({"name": "Orders", "ordersCsv": file("orders"), "visitsCsv": file("visits"), "teach": true});
    let made = s.visit("CreateVisitForecast", &body).unwrap();
    let fc = &made["forecast"];
    let id = text(&fc["id"]);
    assert_eq!(fc["status"], "JOB_STATUS_QUEUED", "{fc}");
    let jobs = s.jobs_of(&id);
    assert_eq!(jobs.len(), 2);
    for j in &jobs {
        let kept = tables::Dataset::find(db, j.dataset_id.clone()).unwrap();
        let kept = kept.unwrap();
        assert!(kept.rows > 100);
        let rows = s.h.data.0.join(format!("datasets/{}.csv", kept.id));
        assert!(rows.metadata().unwrap().len() > 1000);
    }
    let again = s.visit("TeachVisitForecast", &json!({"id": id}));
    assert!(again.is_err(), "it is being taught: {again:?}");

    // What one would have said of days that are over, asked of its models.
    let due = s.h.ids["both"].clone();
    let proof = |id: &str| s.visit("GetVisitForecastProof", &json!({"id": id}));
    let shown = proof(&due).unwrap();
    assert!(shown["proof"].is_object(), "{shown}");
    let one = proof(&s.h.ids["amount"]).unwrap_err();
    assert!(
        one.ends_with(" is one model; its scores are on its training run."),
        "{one}"
    );

    // One that keeps learning is taught by the loop when due, once.
    tables::VisitForecast::query()
        .filter(tables::VisitForecast::ID.eq(due.clone()))
        .update(
            db,
            vec![
                tables::VisitForecast::REPEAT_SECONDS.set(7 * 24 * 3600),
                tables::VisitForecast::NEXT_RUN.set(Some(at("2026-01-01T00:00:00Z"))),
            ],
        )
        .unwrap();
    let running = looping(&s.shared, Duration::from_millis(100));
    let read = |id: &str| tables::VisitForecast::find(db, id.to_owned()).unwrap();
    until("the forecast", || {
        let f = read(&due).unwrap();
        f.next_run > Some(Utc::now()) && (!f.error.is_empty() || !s.jobs_of(&due).is_empty())
    });
    std::thread::sleep(Duration::from_millis(300));
    running.finish(FINISH);
    assert!(s.jobs_of(&due).len() <= 2);

    // With its models.
    let models = ["both_chance", "both_amount"].map(|m| s.h.ids[m].clone());
    s.visit("DeleteVisitForecast", &json!({"id": due})).unwrap();
    assert!(read(&due).is_none());
    for m in models {
        let there = tables::MlModel::find(db, m.clone()).unwrap().is_some();
        let file = s.h.data.0.join(format!("models/{m}.mim")).exists();
        assert!(!there && !file, "its models go with it");
    }
}
