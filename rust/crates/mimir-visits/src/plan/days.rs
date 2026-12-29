// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! Each salesperson's days of visits, and what the whole plan comes to.
//! Go's `planOne` and `paceOf`, and the end of `makePlan`.

use std::cmp::Ordering;
use std::collections::{BTreeMap, HashMap};
use std::sync::atomic::{AtomicUsize, Ordering as Sync};
use std::sync::{Arc, Mutex, PoisonError};

use mimir_data::gotime;
use serde_json::Value;

use super::customers::{or_one, Customer};
use super::dates::Off;
use super::settings::{day_off_json, Object, Person, Settings};
use super::table::{on_earth, Table};
use crate::daysoff::{date, DayOff};
use crate::forecast::{go_max, History};
use crate::offers::Suggestion;
use crate::reasons::{self, Part, ENGLISH};
use crate::route;

/// How many likely customers that didn't fit are kept per salesperson.
const LEFT: usize = 20;
/// How many likely customers left over make a salesperson need a look.
const NEED_LOOK: i64 = 6;
/// Favouring salespeople behind their month's target: their customers
/// with the top fifth of expected sales are worth this much more.
const TARGET_BELOW: f64 = 0.8;
const TARGET_BOOST: f64 = 1.3;

/// What a plan came to, for the whole team. Go's `VisitPlanSummary`.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Summary {
    pub start_date: String,
    pub end_date: String,
    /// How many customers were read, and how many of them were left out as
    /// visited lately, have no salesperson on the list, have no place, or
    /// got no answer from the model.
    pub customers: i64,
    pub left_out: i64,
    pub unassigned: i64,
    pub unplaced: i64,
    pub failed: i64,
    pub salespeople: i64,
    pub visits: i64,
    pub km: f64,
    /// The share of the customers' total chance the visits reach.
    pub covered: f64,
    pub need_look: i64,
    pub warnings: Vec<String>,
    /// How many salespeople each area has, by name.
    pub areas: Vec<(String, i64)>,
    /// The days off the plan kept clear, and how many days were left for
    /// everyone.
    pub days_off: Vec<DayOff>,
    pub work_days: i64,
}

impl Summary {
    /// The areas as the plan keeps them.
    pub fn areas_json(&self) -> Value {
        self.areas
            .iter()
            .map(|(area, n)| {
                let mut o = Object::default();
                o.set("area", area.as_str());
                o.set("salespeople", *n);
                o.done()
            })
            .collect()
    }

    /// The days off as the plan keeps them.
    pub fn days_off_json(&self) -> Value {
        self.days_off.iter().map(day_off_json).collect()
    }
}

/// One salesperson's part of a plan. Go's `SalespersonPlan`.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Made {
    /// Their place among the plan's salespeople.
    index: usize,
    pub id: String,
    pub name: String,
    pub area: String,
    pub customers: i64,
    pub visits: i64,
    pub km: f64,
    pub covered: f64,
    /// How many likely customers didn't fit.
    pub likely_left: i64,
    pub problem: String,
    pub need_look: bool,
    /// Their days of visits, as the plan keeps them: Go's
    /// `SalespersonDetail`.
    pub detail: Value,
    pub work_days: i64,
    /// Their own days off among the plan's.
    pub off: Vec<DayOff>,
    /// The chance their visits reach, and all their customers'.
    reached: f64,
    total: f64,
}

impl Made {
    /// Their own days off as the plan keeps them.
    pub fn off_json(&self) -> Value {
        self.off.iter().map(day_off_json).collect()
    }
}

/// A made plan.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Outcome {
    pub summary: Summary,
    pub people: Vec<Made>,
}

/// The salespeople whose days are still to plan, for several threads to
/// share.
pub struct Days {
    pub(super) settings: Settings,
    pub(super) people: Vec<Person>,
    pub(super) off: Off,
    pub(super) history: Option<Arc<History>>,
    pub(super) table: Table,
    /// Where the customers' id and name are.
    pub(super) id: Option<usize>,
    pub(super) name: Option<usize>,
    /// Each salesperson's customers, until they are planned.
    pub(super) waiting: Vec<Mutex<Vec<Customer>>>,
    pub(super) next: AtomicUsize,
    pub(super) summary: Summary,
    /// The chance from which a customer counts as likely.
    pub(super) likely: f64,
    pub(super) valued: bool,
}

/// A salesperson's month target and sales so far.
#[derive(Default)]
struct Pace {
    target: f64,
    sold: f64,
    behind: bool,
}

/// Go's `cmp.Compare` of floats: NaN before every number.
fn compare(a: f64, b: f64) -> Ordering {
    a.partial_cmp(&b)
        .unwrap_or_else(|| b.is_nan().cmp(&a.is_nan()))
}

impl Days {
    /// How many salespeople there are.
    pub fn len(&self) -> usize {
        self.people.len()
    }

    pub fn is_empty(&self) -> bool {
        self.people.is_empty()
    }

    /// Plans the next salesperson's days; none when all are taken.
    pub fn plan_next(&self) -> Option<Made> {
        let i = self.next.fetch_add(1, Sync::Relaxed);
        let sp = self.people.get(i)?;
        let mut theirs = std::mem::take(
            &mut *self
                .waiting
                .get(i)?
                .lock()
                .unwrap_or_else(PoisonError::into_inner),
        );
        let pace = self.pace_of(sp, &mut theirs);
        let mut made = self.plan_one(i, sp, theirs, &pace);
        made.index = i;
        Some(made)
    }

    /// What the whole plan comes to so far.
    pub fn summary(&self) -> &Summary {
        &self.summary
    }

    fn id(&self, c: &Customer) -> &str {
        self.table.cell(c.row, self.id)
    }

    /// Works out whether a salesperson is behind the pace to reach their
    /// month's target on the plan's first day, and if so makes their
    /// customers with the top fifth of expected sales worth more. With a
    /// forecast and no sales given, their sales are their customers'
    /// orders in the month before the first day.
    fn pace_of(&self, sp: &Person, list: &mut [Customer]) -> Pace {
        if sp.target <= 0.0 || list.is_empty() {
            return Pace::default();
        }
        let first = self.off.dates.first().copied().unwrap_or_default();
        let (y, m, d) = gotime::civil_from_days(first);
        let start = gotime::days_from_civil(y, m, 1);
        let mut pace = Pace {
            target: sp.target,
            sold: sp.sold,
            behind: false,
        };
        if let (true, Some(h)) = (pace.sold == 0.0, &self.history) {
            for c in list.iter() {
                pace.sold += h.sold(self.id(c), start, first);
            }
        }
        pace.sold = pace.sold.round();
        let gone = f64::from(d - 1) / f64::from(gotime::days_in(m, y));
        pace.behind = pace.sold < pace.target * gone;
        if !pace.behind {
            return pace;
        }
        let worth = |c: &Customer| c.priority * go_max(c.value, 1.0) * or_one(c.boost);
        let mut sorted: Vec<f64> = list.iter().map(worth).collect();
        sorted.sort_by(|a, b| compare(*a, *b));
        let at = (sorted.len() as f64 * TARGET_BELOW) as usize;
        let cut = sorted.get(at).copied().unwrap_or(f64::INFINITY);
        for c in list {
            let w = worth(c);
            if w >= cut && w > 0.0 {
                c.boost = or_one(c.boost) * TARGET_BOOST;
                c.behind = true;
            }
        }
        pace
    }

    /// Plans one salesperson's days.
    fn plan_one(&self, index: usize, sp: &Person, mut list: Vec<Customer>, pace: &Pace) -> Made {
        let leave = self.off.leave.get(&sp.id);
        let dates = &self.off.dates;
        let (mut start, mut end) = (sp.start, sp.end);
        if start == 0 && end == 0 {
            (start, end) = (8 * 60, 17 * 60);
        }
        for c in &mut list {
            c.worth = c.priority;
            if self.valued {
                c.worth *= c.value;
            }
            if c.boost > 0.0 {
                c.worth *= c.boost; // a forecast's: falling or stopped orders
            }
        }
        let name = if sp.name.is_empty() { &sp.id } else { &sp.name };
        let mut made = Made {
            index,
            id: sp.id.clone(),
            name: name.clone(),
            area: sp.area.clone(),
            customers: i64::try_from(list.len()).unwrap_or(i64::MAX),
            work_days: i64::try_from(dates.len() - leave.map_or(0, |l| l.days.len())).unwrap_or(0),
            off: leave.map(|l| l.from.clone()).unwrap_or_default(),
            total: list.iter().fold(0.0, |t, c| t + c.worth),
            ..Made::default()
        };
        let problem = if list.is_empty() {
            Some("No customers with this salesperson's id")
        } else if !on_earth(sp.lat, sp.lon) {
            Some("No start place: add their start latitude and longitude")
        } else if end <= start {
            Some("Their working day ends before it starts")
        } else if made.work_days <= 0 {
            Some("Off for the whole plan")
        } else {
            None
        };
        let (mut days, mut left) = (Vec::new(), Vec::new());
        match problem {
            Some(why) => {
                made.problem = why.into();
                made.need_look = true;
            }
            None => self.visits(sp, (start, end), &mut list, &mut made, &mut days, &mut left),
        }
        let mut detail = Object::default();
        detail.number("lat", sp.lat);
        detail.number("lon", sp.lon);
        detail.set("start", start);
        detail.set("end", end);
        detail.set("days", days);
        detail.some_list("left", left);
        detail.some_number("target", pace.target);
        detail.some_number("sold", pace.sold);
        detail.some_true("behind", pace.behind);
        detail.some_int("work_days", made.work_days);
        detail.some_list("off", made.off.iter().map(day_off_json).collect());
        made.detail = detail.done();
        made
    }

    /// Plans the visits of someone who can be planned for: their days, and
    /// the likely customers that didn't fit.
    fn visits(
        &self,
        sp: &Person,
        (start, end): (i64, i64),
        list: &mut [Customer],
        made: &mut Made,
        days: &mut Vec<Value>,
        left: &mut Vec<Value>,
    ) {
        // Must-visit first, then likeliest; the planner takes at most
        // MAX_STOPS at once, and the rest wouldn't fit in a week anyway.
        list.sort_by(|a, b| b.must.cmp(&a.must).then_with(|| compare(b.worth, a.worth)));
        let consider = list.get(..route::MAX_STOPS).unwrap_or(list);
        let plan = match route::make(&self.request(sp, (start, end), consider)) {
            Ok(plan) => plan,
            Err(why) => {
                made.problem = format!("It couldn't be planned: {why}");
                made.need_look = true;
                return;
            }
        };
        let by_id: HashMap<&str, usize> = consider
            .iter()
            .enumerate()
            .map(|(i, c)| (self.id(c), i))
            .collect();
        let mut planned = vec![false; list.len()];
        let mut dated = Vec::with_capacity(plan.routes.len());
        for r in &plan.routes {
            let mut visits = Vec::with_capacity(r.visits.len());
            for v in &r.visits {
                let Some((c, done)) = by_id
                    .get(v.stop.as_str())
                    .and_then(|&i| list.get(i).zip(planned.get_mut(i)))
                else {
                    continue;
                };
                *done = true;
                made.reached += c.worth;
                let mut o = self.stop(c);
                o.set("arrive", v.arrive);
                o.set("leave", v.leave);
                o.number("km", tenth(v.km));
                visits.push(o.done());
            }
            made.visits += i64::try_from(r.visits.len()).unwrap_or(0);
            made.km += r.km;
            let day = usize::try_from(r.day - 1)
                .ok()
                .and_then(|i| self.off.dates.get(i))
                .copied()
                .unwrap_or_default();
            let mut o = Object::default();
            o.set("day", r.day);
            o.set("date", date(day));
            o.number("km", tenth(r.km));
            o.set("end", r.end);
            o.set("visits", visits);
            dated.push((r.day, o.done()));
        }
        dated.sort_by_key(|(day, _)| *day);
        days.extend(dated.into_iter().map(|(_, day)| day));
        made.km = tenth(made.km);
        if made.total > 0.0 {
            made.covered = made.reached / made.total;
        }
        for (c, planned) in list.iter().zip(planned) {
            if planned || c.priority < self.likely {
                continue;
            }
            made.likely_left += 1;
            if left.len() < LEFT {
                left.push(self.stop(c).done());
            }
        }
        if made.likely_left >= NEED_LOOK {
            made.problem = "Many likely customers left over".into();
            made.need_look = true;
        }
    }

    /// What the planner is asked for one salesperson.
    fn request(&self, sp: &Person, (start, end): (i64, i64), list: &[Customer]) -> route::Request {
        // The planner weighs stops from 0 to 1.
        let mut top = list.iter().fold(0.0, |top, c| go_max(top, c.worth));
        if top == 0.0 {
            top = 1.0;
        }
        route::Request {
            stops: list
                .iter()
                .map(|c| {
                    let (open, close) = match (c.open, c.close) {
                        (Some(open), Some(close)) if close >= open => (open, close),
                        _ => (0, 0),
                    };
                    route::Stop {
                        id: self.id(c).to_owned(),
                        name: self.table.cell(c.row, self.name).to_owned(),
                        lat: c.lat,
                        lon: c.lon,
                        minutes: c.minutes.min(12 * 60),
                        salesperson: sp.id.clone(),
                        must: c.must,
                        day: c.day,
                        // The planner reads 0 as 1; a customer with no
                        // chance comes last.
                        priority: go_max(c.worth / top, 1e-9),
                        open,
                        close,
                        ..route::Stop::default()
                    }
                })
                .collect(),
            salespeople: vec![route::Salesperson {
                id: sp.id.clone(),
                name: sp.name.clone(),
                lat: sp.lat,
                lon: sp.lon,
                start,
                end,
                max_visits: sp.max_visits,
                off: self
                    .off
                    .leave
                    .get(&sp.id)
                    .map(|l| l.days.clone())
                    .unwrap_or_default(),
            }],
            days: i64::try_from(self.off.dates.len()).unwrap_or(0),
            speed_kmh: self.settings.speed_kmh,
            road_factor: self.settings.road_factor,
            kind_max: HashMap::new(),
        }
    }

    /// A customer as the plan keeps one: Go's `PlanStop`.
    fn stop(&self, c: &Customer) -> Object {
        let mut o = Object::default();
        o.set("id", self.id(c));
        o.some_text("name", self.table.cell(c.row, self.name));
        o.number("lat", c.lat);
        o.number("lon", c.lon);
        o.number("priority", c.priority);
        o.some_number("value", c.value);
        o.some_true("must", c.must);
        let known = c.known.as_deref();
        let mut parts: Vec<Part> = known.map(|k| k.parts.clone()).unwrap_or_default();
        if c.behind {
            parts.insert(
                0,
                Part {
                    code: "target".into(),
                    ..Part::default()
                },
            );
            o.some_text("reason", &reasons::word(ENGLISH, &parts));
        } else if let Some(k) = known {
            o.some_text("reason", &k.reason);
        }
        if let Some(k) = known {
            o.some_number("trend", k.trend);
            o.some_int("likely_day", k.likely_day);
            let texts = |list: &[String]| list.iter().map(|s| s.as_str().into()).collect();
            o.some_list("suggest", texts(&k.offer.products));
            o.some_list("suggest_promos", texts(&k.offer.promos));
            o.some_list(
                "suggestions",
                k.offer.items.iter().map(Suggestion::to_json).collect(),
            );
            o.some_list(
                "offer_parts",
                k.offer.parts.iter().map(Part::to_json).collect(),
            );
            o.some_text("kind", &k.kind);
        }
        o.some_list("reason_parts", parts.iter().map(Part::to_json).collect());
        o
    }
}

/// `v` to one decimal.
fn tenth(v: f64) -> f64 {
    (v * 10.0).round() / 10.0
}

/// Adds the salespeople's plans up.
pub fn outcome(mut summary: Summary, mut people: Vec<Made>) -> Outcome {
    people.sort_by_key(|m| m.index);
    let mut areas: BTreeMap<&str, i64> = BTreeMap::new();
    let (mut reached, mut total) = (0.0, 0.0);
    for m in &people {
        summary.visits += m.visits;
        summary.km += m.km;
        summary.need_look += i64::from(m.need_look);
        *areas.entry(&m.area).or_default() += 1;
        reached += m.reached;
        total += m.total;
    }
    if total > 0.0 {
        summary.covered = reached / total;
    }
    summary.areas = areas.into_iter().map(|(a, n)| (a.to_owned(), n)).collect();
    summary.km = tenth(summary.km);
    Outcome { summary, people }
}
