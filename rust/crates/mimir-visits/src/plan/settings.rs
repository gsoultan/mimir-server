// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! How a visit plan is made, and the salespeople it is made for, as
//! internal/store keeps them: `VisitPlanSettings` and `PlanSalesperson`.

use serde_json::{Map, Value};

use crate::daysoff::{self, DayOff};
use crate::teach::float_json;

/// Where a plan's dates off come from.
pub const FROM_FORECAST: &str = "forecast";
pub const FROM_QUERY: &str = "query";
pub const FROM_UPLOAD: &str = "upload";

/// How a plan is made, beyond where its rows come from. Go's
/// `VisitPlanSettings`.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Settings {
    /// How many days ahead to plan, from `start_date` ("" is the day the
    /// plan is made, in `time_zone`).
    pub days: i64,
    pub start_date: String,
    pub time_zone: String,
    /// Days nobody visits: 0 is Sunday, 6 Saturday.
    pub skip_weekdays: Vec<i64>,
    /// Leaves out customers visited fewer than that many days ago.
    pub skip_visited_days: i64,
    pub speed_kmh: f64,
    pub road_factor: f64,
    pub visit_minutes: i64,
    pub salespeople: Vec<Person>,
    pub salespeople_upload: bool,
    pub forecast_id: String,
    pub solution_id: String,
    pub solution_column: String,
    pub use_customer_columns: bool,
    pub offer_scope: String,
    pub offer_km: f64,
    pub offer_branch: String,
    pub offer_same_kind: bool,
    pub days_off_from: String,
    pub days_off_query: String,
    pub days_off: Vec<DayOff>,
}

/// A salesperson a plan is made for. Go's `PlanSalesperson`.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Person {
    pub id: String,
    pub name: String,
    pub area: String,
    pub lat: f64,
    pub lon: f64,
    /// Minutes after midnight.
    pub start: i64,
    pub end: i64,
    pub max_visits: i64,
    /// Their sales target for the plan's month, 0 for none, and what they
    /// have sold in it so far.
    pub target: f64,
    pub sold: f64,
}

/// A JSON object written as Go's `encoding/json` writes a struct.
#[derive(Default)]
pub(super) struct Object(Map<String, Value>);

impl Object {
    pub fn set(&mut self, k: &str, v: impl Into<Value>) {
        self.0.insert(k.to_owned(), v.into());
    }

    pub fn number(&mut self, k: &str, v: f64) {
        self.set(k, float_json(v));
    }

    /// The fields Go leaves out when they are empty.
    pub fn some_int(&mut self, k: &str, v: i64) {
        if v != 0 {
            self.set(k, v);
        }
    }

    pub fn some_number(&mut self, k: &str, v: f64) {
        if v != 0.0 {
            self.number(k, v);
        }
    }

    pub fn some_text(&mut self, k: &str, v: &str) {
        if !v.is_empty() {
            self.set(k, v);
        }
    }

    pub fn some_true(&mut self, k: &str, v: bool) {
        if v {
            self.set(k, v);
        }
    }

    pub fn some_list(&mut self, k: &str, v: Vec<Value>) {
        if !v.is_empty() {
            self.set(k, v);
        }
    }

    pub fn done(self) -> Value {
        Value::Object(self.0)
    }
}

fn text(v: &Value, k: &str) -> String {
    v[k].as_str().unwrap_or("").to_owned()
}

fn int(v: &Value, k: &str) -> i64 {
    v[k].as_i64().unwrap_or(0)
}

fn number(v: &Value, k: &str) -> f64 {
    v[k].as_f64().unwrap_or(0.0)
}

fn truth(v: &Value, k: &str) -> bool {
    v[k].as_bool().unwrap_or(false)
}

fn list<T>(v: &Value, k: &str, f: impl Fn(&Value) -> T) -> Vec<T> {
    v[k].as_array()
        .map(|a| a.iter().map(f).collect())
        .unwrap_or_default()
}

/// A day off as a plan keeps one: Go's `PlanDayOff`.
pub fn day_off_json(d: &DayOff) -> Value {
    let mut o = Object::default();
    o.set("date", daysoff::date(d.start));
    if d.end != d.start {
        o.set("end", daysoff::date(d.end));
    }
    o.some_text("salesperson", &d.salesperson);
    o.some_text("name", &d.name);
    o.done()
}

/// The days off a plan kept: Go's `forecastDaysOff`. One whose date can't
/// be read is left out.
pub fn days_off_from_json(v: &Value) -> Vec<DayOff> {
    let day = |v: &Value, k: &str| super::date_only(v[k].as_str().unwrap_or(""));
    v.as_array()
        .map(|a| {
            a.iter()
                .filter_map(|d| {
                    let start = day(d, "date")?;
                    Some(DayOff {
                        start,
                        end: day(d, "end").filter(|e| *e >= start).unwrap_or(start),
                        salesperson: text(d, "salesperson"),
                        name: text(d, "name"),
                    })
                })
                .collect()
        })
        .unwrap_or_default()
}

impl Person {
    fn to_json(&self) -> Value {
        let mut o = Object::default();
        o.set("id", self.id.as_str());
        o.some_text("name", &self.name);
        o.some_text("area", &self.area);
        o.number("lat", self.lat);
        o.number("lon", self.lon);
        o.some_int("start", self.start);
        o.some_int("end", self.end);
        o.some_int("max_visits", self.max_visits);
        o.some_number("target", self.target);
        o.some_number("sold", self.sold);
        o.done()
    }

    fn from_json(v: &Value) -> Person {
        Person {
            id: text(v, "id"),
            name: text(v, "name"),
            area: text(v, "area"),
            lat: number(v, "lat"),
            lon: number(v, "lon"),
            start: int(v, "start"),
            end: int(v, "end"),
            max_visits: int(v, "max_visits"),
            target: number(v, "target"),
            sold: number(v, "sold"),
        }
    }
}

impl Settings {
    /// The settings as the plan keeps them.
    pub fn to_json(&self) -> Value {
        let mut o = Object::default();
        o.set("days", self.days);
        o.some_text("start_date", &self.start_date);
        o.some_text("time_zone", &self.time_zone);
        o.some_list(
            "skip_weekdays",
            self.skip_weekdays.iter().map(|&d| d.into()).collect(),
        );
        o.some_int("skip_visited_days", self.skip_visited_days);
        o.some_number("speed_kmh", self.speed_kmh);
        o.some_number("road_factor", self.road_factor);
        o.some_int("visit_minutes", self.visit_minutes);
        o.some_list(
            "salespeople",
            self.salespeople.iter().map(Person::to_json).collect(),
        );
        o.some_true("salespeople_upload", self.salespeople_upload);
        o.some_text("forecast_id", &self.forecast_id);
        o.some_text("solution_id", &self.solution_id);
        o.some_text("solution_column", &self.solution_column);
        o.some_true("use_customer_columns", self.use_customer_columns);
        o.some_text("offer_scope", &self.offer_scope);
        o.some_number("offer_km", self.offer_km);
        o.some_text("offer_branch", &self.offer_branch);
        o.some_true("offer_same_kind", self.offer_same_kind);
        o.some_text("days_off_from", &self.days_off_from);
        o.some_text("days_off_query", &self.days_off_query);
        o.some_list("days_off", self.days_off.iter().map(day_off_json).collect());
        o.done()
    }

    /// The settings a plan kept.
    pub fn from_json(v: &Value) -> Settings {
        Settings {
            days: int(v, "days"),
            start_date: text(v, "start_date"),
            time_zone: text(v, "time_zone"),
            skip_weekdays: list(v, "skip_weekdays", |d| d.as_i64().unwrap_or(0)),
            skip_visited_days: int(v, "skip_visited_days"),
            speed_kmh: number(v, "speed_kmh"),
            road_factor: number(v, "road_factor"),
            visit_minutes: int(v, "visit_minutes"),
            salespeople: list(v, "salespeople", Person::from_json),
            salespeople_upload: truth(v, "salespeople_upload"),
            forecast_id: text(v, "forecast_id"),
            solution_id: text(v, "solution_id"),
            solution_column: text(v, "solution_column"),
            use_customer_columns: truth(v, "use_customer_columns"),
            offer_scope: text(v, "offer_scope"),
            offer_km: number(v, "offer_km"),
            offer_branch: text(v, "offer_branch"),
            offer_same_kind: truth(v, "offer_same_kind"),
            days_off_from: text(v, "days_off_from"),
            days_off_query: text(v, "days_off_query"),
            days_off: days_off_from_json(&v["days_off"]),
        }
    }
}
