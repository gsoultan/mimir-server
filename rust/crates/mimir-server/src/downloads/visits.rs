// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! Every visit of a plan as a CSV file, a few salespeople at a time.

use kakarot::{Code, Error, Result};
use kinetio_http::Request;
use mimir_store as tables;
use serde_json::Value;
use stormbreaker::driver::postgres::AsyncPgDb;

use super::reply::{file_name, Body, Next, Pages, Reply};
use crate::auth::Principal;
use crate::csv::write_record;
use crate::datasets::cleanup::format_f;
use crate::visits::reasons::{self, language, parts_from_json};
use crate::visits::service::Visits;
use crate::visits::store;

/// How many salespeople are read at a time; each has a few hundred visits.
const AT_ONCE: usize = 20;

const HEADER: [&str; 16] = [
    "salesperson_id",
    "salesperson",
    "area",
    "date",
    "day",
    "order",
    "customer_id",
    "customer",
    "latitude",
    "longitude",
    "arrive",
    "leave",
    "km_from_previous",
    "chance",
    "must_visit",
    "order_value",
];

/// What a forecast's plan says besides: what each visit is worth and why.
const FORECAST_HEADER: [&str; 7] = [
    "expected_sales",
    "reason",
    "trend_pct",
    "likely_day",
    "suggest_products",
    "suggest_promos",
    "why_offer",
];

/// The visits of the plan `id`, of one salesperson when `salesperson_id`
/// names one, the reasons worded in `language`.
pub async fn plan(s: &Visits, req: &Request<'_>, p: &Principal, id: &str) -> Result<Reply> {
    let db = s.db().await?;
    let plan = s.plan_for(&db, p, id).await?;
    if plan.runs == 0 {
        return Err(Error::new(
            Code::NOT_FOUND,
            "This plan hasn't been made yet.",
        ));
    }
    let who = req.query_param("salesperson_id").unwrap_or_default();
    let who = who.trim();
    let mut name = plan.name.clone();
    let people = if who.is_empty() {
        People::Named(store::plan_people_ids(&db, &plan.id).await?)
    } else {
        let Some(one) = store::plan_person(&db, &plan.id, who).await? else {
            return Err(Error::new(
                Code::NOT_FOUND,
                "That salesperson isn't in this plan.",
            ));
        };
        name = format!("{name} {who}");
        People::One(Box::new(one))
    };
    let lang = req.query_param("language").unwrap_or_default();
    let visits = PlanVisits {
        db,
        people,
        read: 0,
        lang: language(&lang),
        forecast: plan.settings["forecast_id"]
            .as_str()
            .is_some_and(|f| !f.is_empty()),
        started: false,
    };
    Ok(Reply::download(
        "text/csv; charset=utf-8",
        &format!("{}.csv", file_name(&name)),
        Body::Pages(Box::new(visits)),
    ))
}

enum People {
    One(Box<tables::VisitPlanSalesperson>),
    /// By id, in the order they are written.
    Named(Vec<String>),
}

struct PlanVisits {
    db: AsyncPgDb,
    people: People,
    /// How many of them are written.
    read: usize,
    lang: &'static str,
    forecast: bool,
    started: bool,
}

/// Why a plan that is made again or deleted meanwhile isn't sent to its end:
/// the salespeople it had are gone, and a file without them would look whole.
fn changed() -> Error {
    let why = "the plan was made again or deleted while it was being downloaded";
    Error::new(Code::NOT_FOUND, why)
}

impl PlanVisits {
    async fn page(&mut self) -> Result<Option<Vec<u8>>> {
        let mut out = String::new();
        if !std::mem::replace(&mut self.started, true) {
            let more = if self.forecast {
                &FORECAST_HEADER[..]
            } else {
                &[]
            };
            let header: Vec<String> = HEADER.iter().chain(more).map(|h| (*h).to_owned()).collect();
            write_record(&mut out, &header);
        }
        match &self.people {
            People::One(one) if self.read == 0 => {
                self.write(one, &mut out);
                self.read = 1;
            }
            People::One(_) => {}
            People::Named(ids) => {
                let next = ids.iter().skip(self.read).take(AT_ONCE);
                let next: Vec<String> = next.cloned().collect();
                if !next.is_empty() {
                    let people = store::plan_people_by_id(&self.db, &next).await?;
                    // In the order of the ids, however they were read.
                    for id in &next {
                        let sp = people.iter().find(|sp| sp.id == *id);
                        self.write(sp.ok_or_else(changed)?, &mut out);
                    }
                    self.read += next.len();
                    // A page of people without visits isn't the end.
                    return Ok(Some(out.into_bytes()));
                }
            }
        }
        Ok((!out.is_empty()).then(|| out.into_bytes()))
    }

    /// One salesperson's visits, day by day.
    fn write(&self, sp: &tables::VisitPlanSalesperson, out: &mut String) {
        for d in list(&sp.detail["days"]) {
            for (i, v) in list(&d["visits"]).iter().enumerate() {
                let mut row = vec![
                    sp.salesperson_id.clone(),
                    sp.name.clone(),
                    sp.area.clone(),
                    text(d, "date"),
                    int(d, "day").to_string(),
                    (i + 1).to_string(),
                    text(v, "id"),
                    text(v, "name"),
                    format_f(float(v, "lat")),
                    format_f(float(v, "lon")),
                    clock(int(v, "arrive")),
                    clock(int(v, "leave")),
                    format_f(float(v, "km")),
                    format!("{:.4}", float(v, "priority")),
                    if v["must"].as_bool() == Some(true) {
                        "yes".into()
                    } else {
                        "no".into()
                    },
                    format_f(float(v, "value")),
                ];
                if self.forecast {
                    row.extend(self.worth(v));
                }
                write_record(out, &row);
            }
        }
    }

    /// What a forecast says a visit is worth, and why.
    fn worth(&self, v: &Value) -> [String; 7] {
        let parts = parts_from_json(&v["reason_parts"]);
        let day = int(v, "likely_day");
        [
            format_f((float(v, "priority") * float(v, "value")).round()),
            if parts.is_empty() {
                text(v, "reason")
            } else {
                reasons::word(self.lang, &parts)
            },
            format_f(float(v, "trend")),
            if day > 0 {
                day.to_string()
            } else {
                String::new()
            },
            joined(&v["suggest"]),
            joined(&v["suggest_promos"]),
            reasons::word(self.lang, &parts_from_json(&v["offer_parts"])),
        ]
    }
}

impl Pages for PlanVisits {
    fn next(&mut self) -> Next<'_> {
        Box::pin(self.page())
    }
}

fn list(v: &Value) -> &[Value] {
    v.as_array().map_or(&[], Vec::as_slice)
}

fn text(v: &Value, k: &str) -> String {
    v[k].as_str().unwrap_or("").to_owned()
}

fn int(v: &Value, k: &str) -> i64 {
    v[k].as_i64().unwrap_or(0)
}

fn float(v: &Value, k: &str) -> f64 {
    v[k].as_f64().unwrap_or(0.0)
}

/// Minutes after midnight as a time of day.
fn clock(minutes: i64) -> String {
    format!("{:02}:{:02}", minutes / 60, minutes % 60)
}

fn joined(v: &Value) -> String {
    let names: Vec<&str> = list(v).iter().filter_map(Value::as_str).collect();
    names.join("; ")
}
