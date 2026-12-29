// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! Go's `internal/visit` planner (`visit.Make`): which stops each
//! salesperson makes on which day, in what order, and when they arrive.
//!
//! It inserts stops one at a time, must-visit and most valuable first,
//! where they add the least time to any route that still keeps every
//! opening time and day end, then shortens each route by reversing
//! stretches of it (2-opt) and tries the stops that didn't fit again. The
//! arithmetic is Go's, step for step and with Go's trigonometry
//! (`gomath`), so the same request gets the same plan from both servers.

use std::collections::HashMap;

use mimir_data::gomath::{self, g};
use mimir_data::text::go_quote;

/// Go's `visit.MaxStops`, `MaxDays` and `MaxRoutes`.
pub const MAX_STOPS: usize = 2000;
pub const MAX_DAYS: i64 = 31;
pub const MAX_ROUTES: i64 = 1000;

/// A customer or lead to visit. Go's `visit.Stop`.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Stop {
    pub id: String,
    pub name: String,
    pub lat: f64,
    pub lon: f64,
    /// Higher first; 0 counts as 1.
    pub priority: f64,
    /// The visit's length; 0 means 30.
    pub minutes: i64,
    /// Minutes after midnight a visit may start; both 0 means any time.
    pub open: i64,
    pub close: i64,
    /// When set, the only one who may visit.
    pub salesperson: String,
    /// When set, the only ones who may visit: any of them.
    pub salespeople: Vec<String>,
    /// With the request's `kind_max`, limits how many of a kind a day has.
    pub kind: String,
    pub must: bool,
    /// The day, from 1, the visit is best on; 0 means the earliest.
    pub day: i64,
}

/// Someone who visits, starting and ending each day at lat, lon. Go's
/// `visit.Salesperson`.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Salesperson {
    pub id: String,
    pub name: String,
    pub lat: f64,
    pub lon: f64,
    /// Minutes after midnight; both 0 means 08:00 to 17:00.
    pub start: i64,
    pub end: i64,
    /// 0 means no limit beyond time.
    pub max_visits: i64,
    /// The days, from 1, they don't work.
    pub off: Vec<i64>,
}

/// What to plan. Go's `visit.Request`.
#[derive(Clone, Debug, Default)]
pub struct Request {
    pub stops: Vec<Stop>,
    pub salespeople: Vec<Salesperson>,
    /// 0 means 1.
    pub days: i64,
    /// 0 means 30.
    pub speed_kmh: f64,
    /// 0 means 1.3.
    pub road_factor: f64,
    /// The most stops of each kind one route may have.
    pub kind_max: HashMap<String, i64>,
}

/// One stop on a route.
#[derive(Clone, Debug, PartialEq)]
pub struct Visit {
    pub stop: String,
    pub arrive: i64,
    pub leave: i64,
    pub km: f64,
}

/// One salesperson's day.
#[derive(Clone, Debug, PartialEq)]
pub struct Route {
    pub salesperson: String,
    pub day: i64,
    pub visits: Vec<Visit>,
    pub km: f64,
    pub end: i64,
}

/// The answer.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Plan {
    pub routes: Vec<Route>,
    /// Most valuable first.
    pub unplanned: Vec<String>,
    pub km: f64,
    pub planned: f64,
    pub total_priority: f64,
}

const EARTH_KM: f64 = 6371.0;

/// Go's `distanceKm`: the haversine distance.
pub fn distance_km(lat1: f64, lon1: f64, lat2: f64, lon2: f64) -> f64 {
    let r = std::f64::consts::PI / 180.0; // Go's math.Pi / 180, to the bit
    let h = |v: f64| {
        let s = gomath::sin(v / 2.0);
        s * s
    };
    let a =
        h((lat2 - lat1) * r) + gomath::cos(lat1 * r) * gomath::cos(lat2 * r) * h((lon2 - lon1) * r);
    2.0 * EARTH_KM * gomath::asin(go_min(1.0, a).sqrt())
}

/// Points 0..stops are the stops, then each salesperson's start.
struct Planner {
    kind_max: HashMap<String, i64>,
    stops: Vec<Stop>,
    people: Vec<Salesperson>,
    km: Vec<Vec<f64>>,
    mins: Vec<Vec<f64>>,
}

struct Day {
    person: usize,
    day: i64,
    order: Vec<usize>,
}

fn at(m: &[Vec<f64>], i: usize, j: usize) -> f64 {
    m.get(i).and_then(|r| r.get(j)).copied().unwrap_or(0.0)
}

impl Planner {
    fn home(&self, s: usize) -> usize {
        self.stops.len() + s
    }

    /// Go's `schedule`: whether order keeps every opening time, the day's
    /// end and the visit limit, and the minute it ends back home.
    fn schedule(&self, person: usize, order: &[usize]) -> (f64, bool) {
        let Some(sp) = self.people.get(person) else {
            return (0.0, false);
        };
        if sp.max_visits > 0 && order.len() as i64 > sp.max_visits {
            return (0.0, false);
        }
        if !self.kind_max.is_empty() {
            let mut n: HashMap<&str, i64> = HashMap::new();
            for &i in order {
                let Some(s) = self.stops.get(i) else { continue };
                if s.kind.is_empty() {
                    continue;
                }
                if let Some(&most) = self.kind_max.get(&s.kind) {
                    let c = n.entry(s.kind.as_str()).or_insert(0);
                    *c += 1;
                    if *c > most {
                        return (0.0, false);
                    }
                }
            }
        }
        let mut here = self.home(person);
        let mut t = sp.start as f64;
        for &i in order {
            let Some(s) = self.stops.get(i) else { continue };
            t += at(&self.mins, here, i);
            if s.open != 0 || s.close != 0 {
                if t > s.close as f64 {
                    return (0.0, false);
                }
                t = go_max(t, s.open as f64);
            }
            t += s.minutes as f64;
            here = i;
        }
        t += at(&self.mins, here, self.home(person));
        (t, t <= sp.end as f64)
    }

    /// Go's `length`: the minutes a route takes, waits included.
    fn length(&self, person: usize, order: &[usize]) -> f64 {
        let (end, _) = self.schedule(person, order);
        end - self.people.get(person).map_or(0.0, |p| p.start as f64)
    }

    /// Go's `insertAll`: each stop of order where it adds the least time
    /// to a route it fits; those that fit nowhere come back.
    fn insert_all(&self, routes: &mut [Day], order: &[usize]) -> Vec<usize> {
        let mut left = Vec::new();
        for &i in order {
            let Some(s) = self.stops.get(i) else { continue };
            let mut best: Option<(usize, usize)> = None;
            let mut best_cost = f64::INFINITY;
            for (ri, r) in routes.iter().enumerate() {
                let Some(person) = self.people.get(r.person) else {
                    continue;
                };
                if !s.salesperson.is_empty() && person.id != s.salesperson {
                    continue;
                }
                if !s.salespeople.is_empty() && !s.salespeople.contains(&person.id) {
                    continue;
                }
                let before = self.length(r.person, &r.order);
                for pos in 0..=r.order.len() {
                    let mut try_ = r.order.clone();
                    try_.insert(pos, i);
                    let (end, ok) = self.schedule(r.person, &try_);
                    if !ok {
                        continue;
                    }
                    let off = if s.day > 0 {
                        (r.day - s.day).abs()
                    } else {
                        r.day - 1
                    };
                    let cost = end - person.start as f64 - before + DAY_COST * off as f64;
                    if cost < best_cost {
                        best = Some((ri, pos));
                        best_cost = cost;
                    }
                }
            }
            match best.and_then(|(ri, pos)| routes.get_mut(ri).map(|r| (r, pos))) {
                Some((r, pos)) => r.order.insert(pos, i),
                None => left.push(i),
            }
        }
        left
    }

    /// Go's `improve`: shortens r by reversing stretches of it while that
    /// keeps every opening time.
    fn improve(&self, r: &mut Day) {
        let mut better = true;
        while better {
            better = false;
            let mut cur = self.length(r.person, &r.order);
            let n = r.order.len();
            for i in 0..n.saturating_sub(1) {
                for j in i + 1..n {
                    let mut try_ = r.order.clone();
                    if let Some(part) = try_.get_mut(i..=j) {
                        part.reverse();
                    }
                    if !self.schedule(r.person, &try_).1 {
                        continue;
                    }
                    let l = self.length(r.person, &try_);
                    if l < cur - 1e-9 {
                        r.order = try_;
                        cur = l;
                        better = true;
                    }
                }
            }
        }
    }
}

/// Go's `dayCost`: the minutes a day later, or a day away from a stop's
/// best day, costs.
const DAY_COST: f64 = 20.0;

/// Go's `max(a, b)` on floats: a NaN wins.
fn go_max(a: f64, b: f64) -> f64 {
    if a.is_nan() || b.is_nan() {
        f64::NAN
    } else {
        a.max(b)
    }
}

/// Go's `min(a, b)` on floats: a NaN wins.
fn go_min(a: f64, b: f64) -> f64 {
    if a.is_nan() || b.is_nan() {
        f64::NAN
    } else {
        a.min(b)
    }
}

fn place(lat: f64, lon: f64) -> bool {
    lat.abs() <= 90.0 && lon.abs() <= 180.0 && !lat.is_nan() && !lon.is_nan()
}

/// Go's `round1`.
pub fn round1(v: f64) -> f64 {
    (v * 10.0).round() / 10.0
}

/// Go's `int(math.Round(v))`.
fn round_int(v: f64) -> i64 {
    v.round() as i64
}

/// Go's `visit.Make`: the plan, or why the request can't be planned, in
/// Go's words (without its "visit: bad request: " prefix).
pub fn make(req: &Request) -> Result<Plan, String> {
    let days = if req.days == 0 { 1 } else { req.days };
    let speed = if req.speed_kmh == 0.0 {
        30.0
    } else {
        req.speed_kmh
    };
    let road = if req.road_factor == 0.0 {
        1.3
    } else {
        req.road_factor
    };
    if req.stops.is_empty() {
        return Err("there are no stops to plan".into());
    }
    if req.stops.len() > MAX_STOPS {
        return Err(format!(
            "{} stops; at most {MAX_STOPS} can be planned at once",
            req.stops.len()
        ));
    }
    if req.salespeople.is_empty() {
        return Err("there is nobody to visit; add a salesperson".into());
    }
    if !(1..=MAX_DAYS).contains(&days) {
        return Err(format!("{days} days; plan 1 to {MAX_DAYS}"));
    }
    if (req.salespeople.len() as i64).saturating_mul(days) > MAX_ROUTES {
        return Err(format!(
            "{} salespeople for {days} days are too many routes; at most {MAX_ROUTES}",
            req.salespeople.len()
        ));
    }
    if !(speed > 0.0 && speed <= 200.0) {
        return Err(format!(
            "a speed of {} km/h; use one above 0 and up to 200",
            g(speed)
        ));
    }
    if !(1.0..=3.0).contains(&road) {
        return Err(format!("a road factor of {}; use 1 to 3", g(road)));
    }
    let mut p = Planner {
        kind_max: req.kind_max.clone(),
        stops: Vec::with_capacity(req.stops.len()),
        people: Vec::with_capacity(req.salespeople.len()),
        km: Vec::new(),
        mins: Vec::new(),
    };
    let mut people: HashMap<&str, usize> = HashMap::new();
    for (i, given) in req.salespeople.iter().enumerate() {
        let s = given;
        let id = go_quote(&s.id);
        if s.id.is_empty() {
            return Err(format!("salesperson {} has no id", i + 1));
        }
        if people.contains_key(s.id.as_str()) {
            return Err(format!("salesperson {id} is there twice"));
        }
        if !place(s.lat, s.lon) {
            return Err(format!(
                "salesperson {id} starts at {}, {}, which isn't a place on Earth",
                g(s.lat),
                g(s.lon)
            ));
        }
        let mut s = s.clone();
        if s.start == 0 && s.end == 0 {
            s.start = 8 * 60;
            s.end = 17 * 60;
        }
        if s.start < 0 || s.end > 24 * 60 || s.end <= s.start {
            return Err(format!(
                "salesperson {id} works from minute {} to {}; the day must end after it starts, by midnight",
                s.start, s.end
            ));
        }
        people.insert(given.id.as_str(), i);
        p.people.push(s);
    }
    let mut ids: std::collections::HashSet<&str> = std::collections::HashSet::new();
    for (i, s) in req.stops.iter().enumerate() {
        let id = go_quote(&s.id);
        if s.id.is_empty() {
            return Err(format!("stop {} has no id", i + 1));
        }
        if ids.contains(s.id.as_str()) {
            return Err(format!("stop {id} is there twice"));
        }
        if !place(s.lat, s.lon) {
            return Err(format!(
                "stop {id} is at {}, {}, which isn't a place on Earth",
                g(s.lat),
                g(s.lon)
            ));
        }
        if s.minutes < 0 || s.minutes > 24 * 60 {
            return Err(format!("stop {id} takes {} minutes", s.minutes));
        }
        if (s.open != 0 || s.close != 0) && (s.open < 0 || s.close > 24 * 60 || s.close < s.open) {
            return Err(format!(
                "stop {id} opens at minute {} and closes at {}",
                s.open, s.close
            ));
        }
        if !s.salesperson.is_empty() && !people.contains_key(s.salesperson.as_str()) {
            return Err(format!(
                "stop {id} is for salesperson {}, who isn't in the request",
                go_quote(&s.salesperson)
            ));
        }
        if s.salespeople
            .iter()
            .any(|x| !people.contains_key(x.as_str()))
        {
            return Err(format!(
                "stop {id} is for a salesperson who isn't in the request"
            ));
        }
        if s.priority.is_nan() || s.priority.is_infinite() || s.priority < 0.0 {
            return Err(format!(
                "stop {id} has priority {}; use 0 or more",
                g(s.priority)
            ));
        }
        ids.insert(s.id.as_str());
        let mut s = s.clone();
        if s.minutes == 0 {
            s.minutes = 30;
        }
        if s.priority == 0.0 {
            s.priority = 1.0;
        }
        if s.day < 0 || s.day > days {
            s.day = 0;
        }
        p.stops.push(s);
    }
    let pts: Vec<(f64, f64)> = p
        .stops
        .iter()
        .map(|s| (s.lat, s.lon))
        .chain(p.people.iter().map(|s| (s.lat, s.lon)))
        .collect();
    for a in &pts {
        let mut km = Vec::with_capacity(pts.len());
        let mut mins = Vec::with_capacity(pts.len());
        for b in &pts {
            let k = distance_km(a.0, a.1, b.0, b.1) * road;
            km.push(k);
            mins.push(k / speed * 60.0);
        }
        p.km.push(km);
        p.mins.push(mins);
    }

    let mut routes: Vec<Day> = Vec::new();
    for d in 0..days {
        for (s, sp) in p.people.iter().enumerate() {
            if sp.off.contains(&(d + 1)) {
                continue;
            }
            routes.push(Day {
                person: s,
                day: d + 1,
                order: Vec::new(),
            });
        }
    }
    let mut order: Vec<usize> = (0..p.stops.len()).collect();
    // Go's slices.SortStableFunc: must-visit first, then the highest
    // priority; equal ones keep their order.
    order.sort_by(|&a, &b| {
        let (Some(sa), Some(sb)) = (p.stops.get(a), p.stops.get(b)) else {
            return std::cmp::Ordering::Equal;
        };
        if sa.must != sb.must {
            return if sa.must {
                std::cmp::Ordering::Less
            } else {
                std::cmp::Ordering::Greater
            };
        }
        go_compare(sb.priority, sa.priority)
    });
    let left = p.insert_all(&mut routes, &order);
    for r in &mut routes {
        p.improve(r);
    }
    let left = p.insert_all(&mut routes, &left);

    let mut out = Plan::default();
    for s in &p.stops {
        out.total_priority += s.priority;
    }
    for r in &routes {
        if r.order.is_empty() {
            continue;
        }
        let Some(sp) = p.people.get(r.person) else {
            continue;
        };
        let mut here = p.home(r.person);
        let mut t = sp.start as f64;
        let mut rt = Route {
            salesperson: sp.id.clone(),
            day: r.day,
            visits: Vec::new(),
            km: 0.0,
            end: 0,
        };
        for &i in &r.order {
            let Some(s) = p.stops.get(i) else { continue };
            t += at(&p.mins, here, i);
            let arrive = t;
            if s.open != 0 || s.close != 0 {
                t = go_max(t, s.open as f64);
            }
            t += s.minutes as f64;
            rt.visits.push(Visit {
                stop: s.id.clone(),
                arrive: round_int(arrive),
                leave: round_int(t),
                km: round1(at(&p.km, here, i)),
            });
            rt.km += at(&p.km, here, i);
            out.planned += s.priority;
            here = i;
        }
        rt.km += at(&p.km, here, p.home(r.person));
        t += at(&p.mins, here, p.home(r.person));
        rt.km = round1(rt.km);
        rt.end = round_int(t);
        out.km += rt.km;
        out.routes.push(rt);
    }
    for &i in &left {
        if let Some(s) = p.stops.get(i) {
            out.unplanned.push(s.id.clone());
        }
    }
    out.km = round1(out.km);
    Ok(out)
}

/// Go's `cmp.Compare` on floats: a NaN is less than any number.
fn go_compare(a: f64, b: f64) -> std::cmp::Ordering {
    use std::cmp::Ordering::*;
    match (a.is_nan(), b.is_nan()) {
        (true, true) => Equal,
        (true, false) => Less,
        (false, true) => Greater,
        _ => a.partial_cmp(&b).unwrap_or(Equal),
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::panic)]
mod tests {
    use super::*;
    use serde_json::Value;

    fn f(v: &Value, k: &str) -> f64 {
        v[k].as_f64().unwrap_or(0.0)
    }

    fn i(v: &Value, k: &str) -> i64 {
        v[k].as_i64().unwrap_or(0)
    }

    fn s(v: &Value, k: &str) -> String {
        v[k].as_str().unwrap_or("").to_owned()
    }

    fn strs(v: &Value) -> Vec<String> {
        v.as_array()
            .map(|a| a.iter().map(|x| x.as_str().unwrap().to_owned()).collect())
            .unwrap_or_default()
    }

    /// testdata/visits.json holds Go's own plans for 220 requests (and
    /// why it refused the bad ones), written by the Go code itself.
    #[test]
    fn plans_as_go_plans() {
        let all: Value = serde_json::from_str(include_str!("../testdata/visits.json")).unwrap();
        assert_eq!(
            (std::f64::consts::PI / 180.0).to_bits(),
            all["pi_180_bits"].as_u64().unwrap()
        );
        let cases = all["cases"].as_array().unwrap();
        assert!(cases.len() >= 200);
        let (mut plans, mut refusals) = (0, 0);
        for (n, c) in cases.iter().enumerate() {
            let q = &c["req"];
            let req = Request {
                stops: q["stops"]
                    .as_array()
                    .map(|a| {
                        a.iter()
                            .map(|v| Stop {
                                id: s(v, "id"),
                                name: s(v, "name"),
                                lat: f(v, "lat"),
                                lon: f(v, "lon"),
                                priority: f(v, "priority"),
                                minutes: i(v, "minutes"),
                                open: i(v, "open"),
                                close: i(v, "close"),
                                salesperson: s(v, "salesperson"),
                                salespeople: strs(&v["salespeople"]),
                                kind: s(v, "kind"),
                                must: v["must"].as_bool().unwrap_or(false),
                                day: i(v, "day"),
                            })
                            .collect()
                    })
                    .unwrap_or_default(),
                salespeople: q["salespeople"]
                    .as_array()
                    .map(|a| {
                        a.iter()
                            .map(|v| Salesperson {
                                id: s(v, "id"),
                                name: s(v, "name"),
                                lat: f(v, "lat"),
                                lon: f(v, "lon"),
                                start: i(v, "start"),
                                end: i(v, "end"),
                                max_visits: i(v, "max_visits"),
                                off: v["off"]
                                    .as_array()
                                    .map(|a| a.iter().map(|d| d.as_i64().unwrap()).collect())
                                    .unwrap_or_default(),
                            })
                            .collect()
                    })
                    .unwrap_or_default(),
                days: i(q, "days"),
                speed_kmh: f(q, "speed_kmh"),
                road_factor: f(q, "road_factor"),
                kind_max: q["kind_max"]
                    .as_object()
                    .map(|m| {
                        m.iter()
                            .map(|(k, v)| (k.clone(), v.as_i64().unwrap()))
                            .collect()
                    })
                    .unwrap_or_default(),
            };
            let got = make(&req);
            if let Some(e) = c["error"].as_str() {
                refusals += 1;
                assert_eq!(
                    got.as_ref()
                        .err()
                        .map(|m| format!("visit: bad request: {m}")),
                    Some(e.to_owned()),
                    "case {n}"
                );
                continue;
            }
            plans += 1;
            let got = got.unwrap_or_else(|e| panic!("case {n}: {e}"));
            let want = &c["plan"];
            assert_eq!(
                got.unplanned,
                strs(&want["Unplanned"]),
                "case {n} unplanned"
            );
            assert_eq!(got.km.to_bits(), f(want, "Km").to_bits(), "case {n} km");
            assert_eq!(
                got.planned.to_bits(),
                f(want, "Planned").to_bits(),
                "case {n} planned"
            );
            assert_eq!(
                got.total_priority.to_bits(),
                f(want, "TotalPriority").to_bits(),
                "case {n} total"
            );
            let routes = want["Routes"].as_array().cloned().unwrap_or_default();
            assert_eq!(got.routes.len(), routes.len(), "case {n} routes");
            for (r, w) in got.routes.iter().zip(&routes) {
                assert_eq!(r.salesperson, s(w, "Salesperson"), "case {n}");
                assert_eq!(r.day, i(w, "Day"), "case {n}");
                assert_eq!(r.km.to_bits(), f(w, "Km").to_bits(), "case {n}");
                assert_eq!(r.end, i(w, "End"), "case {n}");
                let visits = w["Visits"].as_array().cloned().unwrap_or_default();
                let got: Vec<(String, i64, i64, u64)> = r
                    .visits
                    .iter()
                    .map(|v| (v.stop.clone(), v.arrive, v.leave, v.km.to_bits()))
                    .collect();
                let want: Vec<(String, i64, i64, u64)> = visits
                    .iter()
                    .map(|v| {
                        (
                            s(v, "Stop"),
                            i(v, "Arrive"),
                            i(v, "Leave"),
                            f(v, "Km").to_bits(),
                        )
                    })
                    .collect();
                assert_eq!(got, want, "case {n} day {}", r.day);
            }
        }
        assert!(
            plans >= 150 && refusals >= 40,
            "{plans} plans, {refusals} refusals"
        );
    }

    #[test]
    fn distances_match_known_ones() {
        // Jakarta to Bandung is about 116 km as the crow flies.
        let d = distance_km(-6.2088, 106.8456, -6.9175, 107.6191);
        assert!((d - 116.0).abs() < 2.0, "{d}");
        assert_eq!(distance_km(1.0, 2.0, 1.0, 2.0), 0.0);
    }
}
