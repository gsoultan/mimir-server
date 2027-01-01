// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! What of VisitService asks models or queues work: plans tried and made, forecasts made, taught, proved
//! and deleted, and the loop that works through the plans. The models are
//! ones the Go server taught (testdata/asked_forecasts). And whatever is kept
//! as a file and a row, plans among them, when whoever adds it leaves. Needs
//! MIMIR_TEST_DATABASE_URL; without it each test says so and passes.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod common;

use std::cell::{Cell, RefCell};
use std::collections::{BTreeSet, HashSet};

use base64::Engine as _;
use common::asked::{text, Home};
use common::leaving::{answered, leave_everywhere, shortly, soon};
use common::taught::taught;
use common::*;
use mimir_server::background::start::{Loops, FINISH};
use mimir_server::background::Stop;
use mimir_server::{benchmarks, datasets};
use serde_json::{json, Value};
use stormbreaker::driver::postgres::AsyncPgDb;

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

/// A solution that looks the customers up in a list of its own ranks them by
/// what it found there.
#[test]
fn a_plan_is_ranked_by_a_solution_with_a_list_of_its_own() {
    let Some(s) = site() else { return };
    let worth = "shop,worth\nshop 3,900\nSHOP 7 ,800\n";
    let steps = json!({
        "lists": [{"name": "Worth", "rows": {"csv": b64(worth)}}],
        "joins": [{"list": "Worth", "column": "name", "listColumn": "shop", "bring": ["worth"]}],
        "combines": [{"name": "Score", "math": "worth * 2"}],
    });
    let made = json!({"name": "By worth", "rows": {"csv": b64(&s.customers())}, "steps": steps});
    let made = s.ask("SolutionService/CreateSolution", &made).unwrap();
    let solution = text(&made["solution"]["id"]);
    let plan = s.simulate(json!({"solutionId": solution})).unwrap();
    let mut worth: Vec<(String, f64)> = visited(&plan)
        .iter()
        .map(|c| (text(&c["name"]), c["chance"].as_f64().unwrap_or(0.0)))
        .filter(|(_, worth)| *worth > 0.0)
        .collect();
    worth.sort_by(|a, b| a.0.cmp(&b.0));
    let best = [("Shop 3", 1800.0), ("Shop 7", 1600.0)];
    assert_eq!(worth, best.map(|(name, worth)| (name.to_owned(), worth)));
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
    // That server didn't stop by itself, and neither did the two before it
    // while they made the other.
    let body = json!({"name": "Heavy", "settings": s.settings(json!({}))});
    let made = s.visit("CreateVisitPlan", &body).unwrap();
    let heavy = text(&made["plan"]["id"]);
    let tries = |id: &str| s.h.data.0.join(format!("visit_plans/{id}.tries"));
    std::fs::write(tries(&id), "1").unwrap();
    std::fs::write(tries(&heavy), "3").unwrap();
    let mut loops = Loops::default();
    let start = loops.own("visit plans", &s.shared, visits::planner::serve);
    start.unwrap();
    until("the plan", || s.plan(&id).status == SUCCEEDED);
    until("the other plan", || s.plan(&heavy).status == FAILED);
    let why = s.plan(&heavy).error;
    let says = "The server stopped three times during this, so it wasn't tried again.";
    assert!(why.starts_with(says), "{why}");
    assert!(!tries(&id).exists() && !tries(&heavy).exists());
    // Whoever makes it again has it tried.
    s.visit("RunVisitPlan", &json!({"id": heavy})).unwrap();
    until("the other plan", || s.plan(&heavy).status == SUCCEEDED);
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

/// The ids of what this site keeps files of in `folder`. Those still being
/// written have none yet.
fn filed(s: &Site, folder: &str) -> BTreeSet<String> {
    let all = std::fs::read_dir(s.h.data.0.join(folder)).into_iter();
    let names = all.flatten().map(|f| f.unwrap().file_name());
    let id = |name: std::ffi::OsString| {
        let name = name.into_string().unwrap();
        name.split('.').next().unwrap_or_default().to_owned()
    };
    names.map(id).filter(|id| !id.is_empty()).collect()
}

/// The ids of the team's rows of what is kept in `folder`.
fn listed(s: &Site, folder: &str) -> BTreeSet<String> {
    macro_rules! ids {
        ($of:ident) => {{
            let theirs = tables::$of::TEAM_ID.eq(Some(s.h.team.clone()));
            let all = tables::$of::query().filter(theirs);
            all.pluck(&s.h.db, tables::$of::ID).unwrap()
        }};
    }
    let all: Vec<String> = match folder {
        "datasets" => ids!(Dataset),
        "benchmarks" => ids!(Benchmark),
        "scorings" => ids!(Scoring),
        "solutions" => ids!(Solution),
        "visit_plans" => ids!(VisitPlan),
        "visit_forecasts" => ids!(VisitForecast),
        _ => unreachable!("nothing is kept in {folder}"),
    };
    all.into_iter().collect()
}

/// Everything in `folder` has its file and its row, once the changes whose
/// callers left are done.
async fn whole(s: &Site, folder: &str) {
    let (filed, listed) = (|| filed(s, folder), || listed(s, folder));
    let whole = soon(|| filed() == listed()).await;
    assert!(whole, "{folder}: {:?} for {:?}", filed(), listed());
}

/// What is kept as a file and a row: its folder, its service, its name there and
/// how one is added.
fn kept(s: &Site) -> [(&'static str, &'static str, &'static str, Value); 6] {
    let ages: String = (0..40)
        .map(|i| format!("{i},{}\n", ["no", "yes"][i % 2]))
        .collect();
    let ages = b64(&format!("age,left\n{ages}"));
    let table =
        json!({"name": "Ages", "kind": "DATASET_KIND_TABLE", "csv": ages, "target": "left"});
    let of = s.ask("DatasetService/CreateDataset", &table).unwrap();
    let held = json!({"name": "Held", "datasetId": of["dataset"]["id"], "csv": ages});
    let who = b64("customer_id,visit_window_days\nC-0001,7\nC-0005,7\n");
    let scored = json!({"modelId": s.h.ids["both_chance"], "csv": who});
    let steps = json!({"questions": [{"forecastId": s.h.ids["both"], "label": "Sales"}]});
    let ranks = json!({"name": "Ranks", "rows": {"csv": b64(&s.customers())}, "steps": steps});
    let week = json!({"name": "Week", "settings": s.settings(json!({}))});
    let orders = b64(&text(&s.h.asked["orders"]["orders"]));
    let sales = json!({"name": "Sales", "ordersCsv": orders});
    [
        ("datasets", "DatasetService", "Dataset", table),
        ("benchmarks", "BenchmarkService", "Benchmark", held),
        ("scorings", "ScoringService", "Scoring", scored),
        ("solutions", "SolutionService", "Solution", ranks),
        ("visit_plans", "VisitService", "VisitPlan", week),
        ("visit_forecasts", "VisitService", "VisitForecast", sales),
    ]
}

/// What is kept as a file and a row is there with both or not at all, wherever
/// whoever adds it leaves.
#[test]
fn what_is_added_is_whole_though_whoever_adds_it_leaves() {
    let _one = serial();
    let Some(s) = site() else { return };
    clear(&s.h.db);
    let all = kept(&s);
    let front = app::front(&Core::serving(&s.shared));
    kinetio::Runtime::new().unwrap().block_on(async {
        for (folder, service, what, body) in &all {
            let add = format!("{service}/Create{what}");
            let (before, stayed) = (listed(&s, folder).len(), Cell::new(0));
            let ask = async || {
                answered(&front, &s.cookie, &add, body).await;
                stayed.set(stayed.get() + 1);
            };
            let went_on = async || {
                let list = "DatasetService/ListDatasets";
                answered(&front, &s.cookie, list, &json!({})).await;
                shortly(|| listed(&s, folder).len() - before > stayed.get()).await
            };
            leave_everywhere(ask, went_on).await;
        }
        for (folder, ..) in &all {
            whole(&s, folder).await;
        }
    });
}

/// A scoring that is to be done every day is that from its first moment, also
/// when whoever makes it leaves.
#[test]
fn a_scoring_has_its_schedule_though_whoever_makes_it_leaves() {
    let _one = serial();
    let Some(s) = site() else { return };
    clear(&s.h.db);
    let from = json!({"driver": "postgres", "dsn": with_database(&url_of_test(), "postgres")});
    let daily = json!({
        "modelId": s.h.ids["both_chance"], "connection": from, "repeatSeconds": "86400",
        "query": "select 'C-0001' as customer_id, 7 as visit_window_days",
    });
    let front = app::front(&Core::serving(&s.shared));
    kinetio::Runtime::new().unwrap().block_on(async {
        let stayed = Cell::new(0);
        let ask = async || {
            answered(&front, &s.cookie, "ScoringService/CreateScoring", &daily).await;
            stayed.set(stayed.get() + 1);
        };
        let went_on = async || {
            let list = "DatasetService/ListDatasets";
            answered(&front, &s.cookie, list, &json!({})).await;
            shortly(|| listed(&s, "scorings").len() > stayed.get()).await
        };
        leave_everywhere(ask, went_on).await;
    });
    let theirs = tables::Scoring::TEAM_ID.eq(Some(s.h.team.clone()));
    let made = tables::Scoring::query().filter(theirs).all(&s.h.db);
    for made in made.unwrap() {
        let next = made.next_run.map(|t| (t - made.create_time).num_seconds());
        assert_eq!((made.repeat_seconds, next), (86_400, Some(86_400)));
    }
}

/// And it goes with both or not at all, wherever whoever deletes it leaves.
#[test]
fn what_is_deleted_is_gone_whole_though_whoever_deletes_it_leaves() {
    let _one = serial();
    let Some(s) = site() else { return };
    clear(&s.h.db);
    let all = kept(&s);
    let front = app::front(&Core::serving(&s.shared));
    kinetio::Runtime::new().unwrap().block_on(async {
        for (folder, service, what, body) in &all {
            let (add, delete) = (
                format!("{service}/Create{what}"),
                format!("{service}/Delete{what}"),
            );
            let another = async || {
                let made = answered(&front, &s.cookie, &add, body).await;
                let mut made = made.as_object().unwrap().values();
                made.find_map(|v| v["id"].as_str()).unwrap().to_owned()
            };
            let one = RefCell::new(another().await);
            let ask = async || {
                let id = one.borrow().clone();
                answered(&front, &s.cookie, &delete, &json!({ "id": id })).await;
            };
            let went_on = async || {
                let left = one.replace(another().await);
                shortly(|| !listed(&s, folder).contains(&left)).await
            };
            leave_everywhere(ask, went_on).await;
        }
        for (folder, ..) in &all {
            whole(&s, folder).await;
        }
    });
}

/// What the database doesn't take leaves no file.
#[test]
fn what_cant_be_added_leaves_no_file() {
    let _one = serial();
    let Some(s) = site() else { return };
    let data = s.h.data.0.display().to_string();
    let nobody = id();
    let rows = || b"age,left\n1,no\n".to_vec();
    kinetio::Runtime::new().unwrap().block_on(async {
        let db = AsyncPgDb::connect(&url_of_test()).await.unwrap();
        let mut table = dataset(&nobody, "Ages", 1, "2026-03-01T00:00:00Z");
        let kept = datasets::keep::insert(&db, &data, &mut table, Some(rows())).await;
        kept.unwrap_err();
        let held = benchmarks::store::New {
            name: "Held",
            description: "",
            dataset_id: &table.id,
            target: "left",
            kind: "class",
            rows: 1,
            own: true,
            created_by: "",
            team_id: &nobody,
        };
        let kept = benchmarks::store::create(&db, &data, &held, rows()).await;
        kept.unwrap_err();
        let mut plan = visits::plan_store::blank();
        (plan.id, plan.team_id) = (id(), Some(nobody.clone()));
        let kept = visits::plan_store::create(&db, &data, plan, rows(), Some(rows())).await;
        kept.unwrap_err();
        let mut sales = s.h.row("both");
        (sales.id, sales.team_id) = (id(), Some(nobody.clone()));
        let orders = vec![("orders".to_owned(), rows())];
        let kept = visits::forecast_store::create(&db, &data, sales, orders).await;
        kept.unwrap_err();
    });
    for folder in ["datasets", "benchmarks", "visit_plans", "visit_forecasts"] {
        assert_eq!(filed(&s, folder), listed(&s, folder), "{folder}");
        let mut files = std::fs::read_dir(s.h.data.0.join(folder)).unwrap();
        let begun = files.find(|f| {
            let name = f.as_ref().unwrap().file_name();
            name.to_string_lossy().starts_with('.')
        });
        assert!(begun.is_none(), "{begun:?}");
    }
}
