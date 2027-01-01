// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! What a forecast's orders say: one customer's story and outlook
//! (`GetForecastCustomer`) and how a plan's visits went
//! (`GetVisitPlanResults`).

use std::collections::HashSet;

use mimir_api::mimir::v1 as pb;
use serde_json::Value;

use super::forecast::{History, MAX_WINDOW};
use super::gosort::{compare_f64, sort_func};
use super::reasons::{self, Part};
use crate::datasets::gotime::{self, Tok, Tok::*};
use crate::settings::daysoff::date;

/// How far back a customer's story goes.
const STORY_DAYS: i64 = 365;
const MAX_MISSED: usize = 10;

pub fn part_proto(p: &Part) -> pb::ReasonPart {
    pb::ReasonPart {
        code: p.code.clone(),
        values: p.values.clone(),
        items: p.items.iter().map(part_proto).collect(),
        parts: p
            .parts
            .iter()
            .map(|(k, q)| (k.clone(), part_proto(q)))
            .collect(),
    }
}

/// Once the forecast's history is read: the customer's last year up to the
/// history's end or today, and why they are worth a visit, in `lang`.
pub fn customer(h: &History, id: &str, lang: &str, now: i64) -> pb::ForecastCustomer {
    let today = (h.last + 1).min(now);
    let from = today - STORY_DAYS;
    let mut out = pb::ForecastCustomer {
        id: id.to_owned(),
        from: date(from),
        to: date(today - 1),
        ..pb::ForecastCustomer::default()
    };
    if let Some(c) = h.customers.get(id) {
        out.found = true;
        out.kind = c.kind.clone();
        for o in &c.orders {
            if o.day >= from && o.day < today {
                out.orders.push(pb::StoryOrder {
                    date: date(o.day),
                    amount: o.amount,
                    promo: o.promos.first().cloned().unwrap_or_default(),
                });
            }
        }
        for v in &c.visits {
            if v.day >= from && v.day < today {
                out.visits.push(pb::StoryVisit {
                    date: date(v.day),
                    ordered: v.ordered,
                    known: v.known,
                });
            }
        }
    }
    let o = h.outlook(id, today, MAX_WINDOW);
    out.reason = reasons::word(lang, &o.parts);
    out.reason_parts = o.parts.iter().map(part_proto).collect();
    out.trend_pct = o.trend.round();
    out.avg_amount = o.features.avg_amount.round();
    let f = &o.features;
    if f.gap > 0.0 && f.gap < STORY_DAYS as f64 && f.since_order < STORY_DAYS as f64 {
        out.usual_gap_days = (f.gap * 10.0).round() / 10.0;
        out.next_due = date(today + (f.gap - f.since_order).round() as i64);
    }
    out
}

const DATE_ONLY: &[Tok] = &[LongYear, Lit("-"), ZeroMonth, Lit("-"), ZeroDay];

/// A date as `time.Parse(time.DateOnly, s)` reads it, as a day.
fn date_only(s: &str) -> Option<i64> {
    let t = gotime::parse(DATE_ONLY, s)?;
    Some(gotime::days_from_civil(t.year, t.month, t.day))
}

fn arr(v: &Value) -> &[Value] {
    v.as_array().map_or(&[], Vec::as_slice)
}

fn text(v: &Value, k: &str) -> String {
    v[k].as_str().unwrap_or("").to_owned()
}

fn float(v: &Value, k: &str) -> f64 {
    v[k].as_f64().unwrap_or(0.0)
}

/// One salesperson of a plan, as `planResults` reads them: a few words and
/// numbers of each visit, where the row they come from has about a kilobyte
/// on each.
#[derive(Debug, PartialEq)]
pub struct Person {
    id: String,
    name: String,
    days: Vec<Day>,
    /// The customers the plan left out.
    left: Vec<Left>,
}

#[derive(Debug, PartialEq)]
struct Day {
    /// None when its date can't be read.
    day: Option<i64>,
    visits: Vec<Visit>,
}

#[derive(Debug, PartialEq)]
struct Visit {
    id: String,
    priority: f64,
}

#[derive(Debug, PartialEq)]
struct Left {
    id: String,
    name: String,
    priority: f64,
}

impl Person {
    /// `detail` is their row's: Go's `SalespersonDetail` as JSON.
    pub fn new(id: String, name: String, detail: &Value) -> Person {
        let visit = |v: &Value| Visit {
            id: text(v, "id"),
            priority: float(v, "priority"),
        };
        let day = |d: &Value| Day {
            day: date_only(&text(d, "date")),
            visits: arr(&d["visits"]).iter().map(visit).collect(),
        };
        let left = |c: &Value| Left {
            id: text(c, "id"),
            name: text(c, "name"),
            priority: float(c, "priority"),
        };
        Person {
            id,
            name,
            days: arr(&detail["days"]).iter().map(day).collect(),
            left: arr(&detail["left"]).iter().map(left).collect(),
        }
    }
}

/// The planned visits on days whose orders are in, against the orders in h. A
/// visit counts as ordered when the customer ordered that day or within
/// `delay` days after (at least one).
pub fn plan(
    h: &History,
    people: &[Person],
    delay: i64,
    today: i64,
    upload: bool,
) -> pb::VisitPlanResults {
    let mut res = pb::VisitPlanResults::default();
    let after = delay.max(1);
    res.order_days = after as i32;
    let (mut first, mut last) = (i64::MAX, i64::MIN);
    for day in people.iter().flat_map(|sp| &sp.days).filter_map(|d| d.day) {
        first = first.min(day);
        last = last.max(day);
    }
    if first == i64::MAX {
        res.problem = "The plan has no days of visits.".into();
        return res;
    }
    let through = last.min(today - 1 - after).min(h.last - after);
    if through < first {
        res.problem = if first >= today {
            "The plan's days haven't come yet. Results show once its first days have passed and their orders are in."
        } else if upload {
            "The forecast's orders end before the plan's days. Upload newer orders to the forecast to see how the plan went."
        } else {
            "The orders of the plan's first days aren't in yet. Look again in a day or two."
        }
        .into();
        return res;
    }
    res.from = date(first);
    res.through = date(through);
    res.days = (through - first + 1) as i32;

    let first_order = |id: &str, from: i64, to: i64| -> Option<(i64, f64)> {
        let c = h.customers.get(id)?;
        let mut found: Option<(i64, f64)> = None;
        for o in &c.orders {
            if o.day >= from && o.day <= to {
                let e = found.get_or_insert((o.day, 0.0));
                e.1 += o.amount;
            }
        }
        found
    };

    let mut planned: HashSet<&str> = HashSet::new();
    let mut visited: HashSet<&str> = HashSet::new();
    for d in people.iter().flat_map(|sp| &sp.days) {
        for v in &d.visits {
            planned.insert(&v.id);
            if d.day.is_some_and(|day| day <= through) {
                visited.insert(&v.id);
            }
        }
    }
    for sp in people {
        let mut r = pb::ResultSalesperson {
            id: sp.id.clone(),
            name: sp.name.clone(),
            ..pb::ResultSalesperson::default()
        };
        for d in &sp.days {
            let Some(day) = d.day.filter(|&day| day <= through) else {
                continue;
            };
            for v in &d.visits {
                r.planned += 1;
                r.expected += go_clamp01(v.priority);
                if let Some((_, amount)) = first_order(&v.id, day, day + after) {
                    r.ordered += 1;
                    r.sales += amount;
                }
            }
        }
        for c in &sp.left {
            if planned.contains(c.id.as_str()) {
                continue;
            }
            if let Some((day, amount)) = first_order(&c.id, first, through + after) {
                r.missed.push(pb::ResultCustomer {
                    id: c.id.clone(),
                    name: c.name.clone(),
                    date: date(day),
                    amount,
                    chance: c.priority,
                });
            }
        }
        sort_func(&mut r.missed, |a, b| compare_f64(b.amount, a.amount));
        r.missed.truncate(MAX_MISSED);
        r.sales = r.sales.round();
        r.expected = (r.expected * 10.0).round() / 10.0;
        res.planned += r.planned;
        res.ordered += r.ordered;
        res.sales += r.sales;
        res.expected += r.expected;
        res.salespeople.push(r);
    }
    res.expected = (res.expected * 10.0).round() / 10.0;
    for &id in &visited {
        res.visited += 1;
        if first_order(id, first, through + after).is_some() {
            res.visited_ordered += 1;
        }
    }
    for id in h.customers.keys() {
        if planned.contains(id.as_str()) {
            continue;
        }
        res.others += 1;
        if first_order(id, first, through + after).is_some() {
            res.others_ordered += 1;
        }
    }
    sort_func(&mut res.salespeople, |a, b| {
        b.planned.cmp(&a.planned).then_with(|| a.name.cmp(&b.name))
    });
    res
}

fn go_clamp01(v: f64) -> f64 {
    super::forecast::go_min(super::forecast::go_max(v, 0.0), 1.0)
}
