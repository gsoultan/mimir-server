// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! A plan by place: each person's days as the shortest drives that keep
//! their hours and each row's opening times, with when they arrive at and
//! leave each row. mimir-visits works the routes out. Go's `planByPlace`.

use std::cmp::Reverse;
use std::collections::HashMap;
use std::sync::Arc;

use mimir_visits::route::{self, Request, Salesperson, Stop, MAX_DAYS, MAX_STOPS};
use serde_json::{json, Value};

use super::cells::{clock_of, json_number, minute_of, number, on_earth, or, round_to, Cells};
use super::held::{Held, Row};
use super::people::Person;
use super::plan::{date, Plan, Share, Work};
use super::ready::Checking;
use super::{stream, Shaped};
use crate::text::go_quote;

const HEADER: [&str; 6] = ["Person", "Day", "Stop", "Arrive", "Leave", "Km"];

const DAY_MINUTES: i32 = 24 * 60;

/// The kind of the stops a plan's cap counts.
const CAPPED: &str = "cap";

pub struct Route {
    pub lat: usize,
    pub lon: usize,
    /// How long each row takes, and the column that says it.
    minutes: i64,
    minutes_column: Option<usize>,
    /// The columns with when a row can start, and must start by.
    opens: Option<usize>,
    closes: Option<usize>,
    /// 0 for the planner's own.
    speed_kmh: f64,
    road_factor: f64,
}

/// A row's place, if it has one.
struct Place {
    lat: f64,
    lon: f64,
}

/// A visit of the plan: whose, which day, which row, and its cells ahead
/// of the row's own.
struct Visit {
    row: usize,
    first: [String; 6],
}

impl Route {
    pub fn new(c: &Checking<'_>) -> Result<Route, String> {
        let r = c.r;
        let route = Route {
            lat: c.find.need(&r.lat, "with each row's latitude")?,
            lon: c.find.need(&r.lon, "with each row's longitude")?,
            minutes_column: c.find.any(&r.minutes_column, "with each row's minutes")?,
            opens: c.find.any(&r.opens, "with when a row can start")?,
            closes: c.find.any(&r.closes, "with when a row must start by")?,
            minutes: if r.minutes == 0 { 30 } else { r.minutes.into() },
            speed_kmh: r.speed_kmh,
            road_factor: r.road_factor,
        };
        if !(0..=DAY_MINUTES).contains(&r.minutes) {
            return Err(format!(
                "Each row takes between 0 and {DAY_MINUTES} minutes"
            ));
        }
        let road = r.road_factor;
        if !(0.0..=200.0).contains(&r.speed_kmh)
            || (road != 0.0 && !(1.0..=3.0).contains(&road))
        {
            return Err(
                "Use a speed up to 200 km/h and roads 1 to 3 times the straight line".into(),
            );
        }
        Ok(route)
    }

    fn place(&self, row: &Row) -> Option<Place> {
        let lat = number(row.cell(Some(self.lat)))?;
        let lon = number(row.cell(Some(self.lon)))?;
        on_earth(lat, lon).then_some(Place { lat, lon })
    }

    /// People without a place to start begin the day in the middle of the
    /// rows they may take. Go's `middleOf`. Says who still has none.
    fn start_in_the_middle(
        &self,
        w: &mut Work<'_, '_>,
        rows: &[Held],
    ) -> Result<Vec<bool>, String> {
        let mut lost: Vec<bool> = w.people.iter().map(|p| !on_earth(p.lat, p.lon)).collect();
        if !lost.contains(&true) {
            return Ok(lost);
        }
        let mut middle: Vec<(f64, f64, f64)> = vec![(0.0, 0.0, 0.0); lost.len()];
        for h in rows {
            w.next.ticks.tick(1)?;
            let Some(at) = self.place(&h.row) else {
                continue;
            };
            for &i in w.takers.of(&h.row).iter() {
                if let (Some(true), Some(m)) = (lost.get(i), middle.get_mut(i)) {
                    *m = (m.0 + at.lat, m.1 + at.lon, m.2 + 1.0);
                }
            }
        }
        for ((p, lost), (lat, lon, n)) in w.people.iter_mut().zip(&mut lost).zip(middle) {
            if *lost && n > 0.0 {
                (p.lat, p.lon) = (lat / n, lon / n);
                *lost = false;
            }
        }
        Ok(lost)
    }

    /// A person as the planner takes them, by their place in the list.
    fn salesperson(
        &self,
        i: usize,
        p: &Person,
        days: &[i64],
        per_day: usize,
    ) -> Result<Salesperson, String> {
        let mut out = Salesperson {
            id: i.to_string(),
            name: p.name.clone(),
            lat: p.lat,
            lon: p.lon,
            max_visits: i64::try_from(per_day).unwrap_or(0),
            ..Salesperson::default()
        };
        if !p.start.is_empty() || !p.end.is_empty() {
            let start = minute_of(or(&p.start, "08:00"));
            let end = minute_of(or(&p.end, "17:00"));
            (out.start, out.end) = match (start, end) {
                (Some(start), Some(end)) if end > start => (start, end),
                _ => {
                    return Err(format!(
                        "{} works from {} to {}; give times like 08:00 and 17:00",
                        p.name,
                        go_quote(&p.start),
                        go_quote(&p.end)
                    ))
                }
            };
        }
        out.off = (1..)
            .zip(days)
            .filter(|(_, d)| p.off.contains(d))
            .map(|(n, _)| n)
            .collect();
        Ok(out)
    }

    /// A row as the planner takes it. `back` is how many rows there are
    /// from this one to the last, which orders them when no number does.
    fn stop(&self, plan: &Plan, i: usize, h: &Held, at: &Place, back: usize) -> Stop {
        let mut s = Stop {
            id: i.to_string(),
            lat: at.lat,
            lon: at.lon,
            minutes: self.minutes,
            must: plan.is_must(&h.row),
            priority: 1.0,
            ..Stop::default()
        };
        match h.n {
            Some(n) if n > 0.0 && !plan.by.ascending => s.priority = n,
            // Lowest first, or no number: earlier rows count for more.
            _ if plan.by.col.is_some() => {
                #[allow(clippy::cast_precision_loss)]
                let back = back as f64;
                s.priority = back;
            }
            _ => {}
        }
        if let Some(n) = number(h.row.cell(self.minutes_column)) {
            if n > 0.0 && n <= f64::from(DAY_MINUTES) {
                #[allow(clippy::cast_possible_truncation)]
                let n = n as i64;
                s.minutes = n;
            }
        }
        let open = minute_of(h.row.cell(self.opens));
        let close = minute_of(h.row.cell(self.closes));
        if open.is_some() || close.is_some() {
            let (open, close) = (open.unwrap_or(0), close.unwrap_or(DAY_MINUTES.into()));
            if close >= open {
                (s.open, s.close) = (open, close);
            }
        }
        if plan.is_capped(&h.row) {
            CAPPED.clone_into(&mut s.kind);
        }
        s
    }

    pub fn apply<'a>(
        &self,
        plan: &Plan,
        mut w: Work<'_, 'a>,
        rows: Vec<Held>,
    ) -> Result<Shaped<'a>, String> {
        if i64::try_from(w.days.len()).is_ok_and(|n| n > MAX_DAYS) {
            return Err(format!("A plan by place covers up to {MAX_DAYS} days"));
        }
        let lost = self.start_in_the_middle(&mut w, &rows)?;
        let mut req = Request {
            days: i64::try_from(w.days.len()).unwrap_or(0),
            speed_kmh: self.speed_kmh,
            road_factor: self.road_factor,
            ..Request::default()
        };
        if let Some(cap) = &plan.cap {
            let most = i64::try_from(cap.per_day).unwrap_or(i64::MAX);
            req.kind_max.insert(CAPPED.into(), most);
        }
        for ((i, p), lost) in w.people.iter().enumerate().zip(lost) {
            if lost {
                return Err(format!(
                    "{} needs a place to start the day: give their latitude and longitude",
                    p.name
                ));
            }
            req.salespeople
                .push(self.salesperson(i, p, &w.days, plan.per_day)?);
        }
        let (mut left, mut no_place) = (0, 0);
        for (i, h) in rows.iter().enumerate() {
            w.next.ticks.tick(1)?;
            let Some(at) = self.place(&h.row) else {
                no_place += 1;
                continue;
            };
            if req.stops.len() >= MAX_STOPS {
                left += 1;
                continue;
            }
            let mut stop = self.stop(plan, i, h, &at, rows.len() - i);
            if w.takers.by_column() {
                let who = w.takers.of(&h.row);
                if who.is_empty() {
                    left += 1;
                    continue;
                }
                stop.salespeople = who.iter().map(usize::to_string).collect();
            }
            req.stops.push(stop);
        }
        if req.stops.is_empty() {
            return Err("No row has a place: check the latitude and longitude columns".into());
        }
        let made = route::make(&req)?;
        self.give(w, rows, made, left, no_place)
    }

    /// The routes as the result shows them.
    fn give<'a>(
        &self,
        mut w: Work<'_, 'a>,
        rows: Vec<Held>,
        mut made: route::Plan,
        mut left: usize,
        no_place: usize,
    ) -> Result<Shaped<'a>, String> {
        left += made.unplanned.len();
        let person = |r: &route::Route| r.salesperson.parse::<usize>().unwrap_or(0);
        made.routes.sort_by_key(|r| (person(r), r.day));
        let mut shares: Vec<Share> = w
            .people
            .iter()
            .map(|p| Share {
                lat: p.lat,
                lon: p.lon,
                ..Share::default()
            })
            .collect();
        let mut visits: Vec<Visit> = Vec::new();
        let mut routes: Vec<Value> = Vec::new();
        let mut km = 0.0;
        for r in &made.routes {
            let who = person(r);
            let day = usize::try_from(r.day - 1).ok().and_then(|d| w.days.get(d));
            let (Some(p), Some(share), Some(day)) = (w.people.get(who), shares.get_mut(who), day)
            else {
                continue;
            };
            let day = date(*day);
            // A person's limit counts over the whole plan: their later days
            // give up what goes past it.
            let room = match usize::try_from(p.limit) {
                Ok(limit) if limit > 0 => limit.saturating_sub(share.rows),
                _ => usize::MAX,
            };
            let kept = r.visits.get(..room).unwrap_or(&r.visits);
            left += r.visits.len() - kept.len();
            let Some(last) = kept.last() else {
                continue;
            };
            let (r_km, back) = if kept.len() < r.visits.len() {
                (kept.iter().fold(0.0, |sum, v| sum + v.km), last.leave)
            } else {
                (r.km, r.end)
            };
            for (n, v) in (1_usize..).zip(kept) {
                visits.push(Visit {
                    row: v.stop.parse().unwrap_or(usize::MAX),
                    first: [
                        p.name.clone(),
                        day.clone(),
                        n.to_string(),
                        clock_of(v.arrive),
                        clock_of(v.leave),
                        format!("{:.1}", v.km),
                    ],
                });
            }
            share.rows += kept.len();
            share.km += r_km;
            km += r_km;
            routes.push(json!({
                "person": p.name,
                "day": day,
                "stops": kept.len(),
                "km": json_number(round_to(r_km, 10.0)),
                "back": clock_of(back),
            }));
        }
        let mut notes = w.notes(left, |i| {
            let s = shares.get(i).copied().unwrap_or_default();
            Share {
                km: round_to(s.km, 10.0),
                ..s
            }
        });
        notes.insert("no_place".into(), no_place.into());
        notes.insert("km".into(), json_number(round_to(km, 10.0)));
        // Go writes no routes as null.
        let routes = if routes.is_empty() {
            Value::Null
        } else {
            routes.into()
        };
        notes.insert("routes".into(), routes);
        let mut header = w.cols.header(&HEADER);
        header.append(&mut w.offered);
        let keep = Arc::clone(&w.cols.keep);
        let mut held = planned(rows, &visits);
        let rows = visits.into_iter().filter_map(move |v| {
            let h = held.remove(&v.row)?;
            Some(keep.after(v.first, h))
        });
        Ok(Shaped {
            header,
            rows: stream(rows),
            key: w.cols.kept_key(HEADER.len()),
            notes: Some(Value::Object(notes)),
        })
    }
}

/// The rows visited, by their place in the list; the others are let go.
fn planned(mut rows: Vec<Held>, visits: &[Visit]) -> HashMap<usize, Held> {
    let mut at: Vec<usize> = visits.iter().map(|v| v.row).collect();
    // From the last, so that taking one leaves the places before it.
    at.sort_unstable_by_key(|i| Reverse(*i));
    let mut out = HashMap::with_capacity(at.len());
    for i in at {
        if i < rows.len() {
            out.insert(i, rows.swap_remove(i));
        }
    }
    out
}
