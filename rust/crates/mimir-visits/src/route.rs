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
//!
//! Go walks through a whole day for each change it tries, which takes
//! minutes for a day of a thousand visits. Here what a change leaves as it
//! was counts as one ([`Stretch`]), which tells about when the day would
//! end; only a change that may be worth it is walked through as in Go.
//!
//! What bounds it: at most [`MAX_STOPS`] stops are tried at each place of
//! at most [`MAX_ROUTES`] routes, twice, and what else that takes ends at
//! [`STEPS`] steps, as does shortening the routes. Few real plans need a
//! hundredth of them. The minutes between all the points there can be take
//! 72 MB.

use std::collections::{HashMap, HashSet};
use std::iter::once;

use mimir_data::gomath::{self, g};
use mimir_data::text::go_quote;

pub const MAX_STOPS: usize = 2000;
pub const MAX_DAYS: i64 = 31;
pub const MAX_ROUTES: i64 = 1000;

/// A customer or lead to visit.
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

/// Someone who visits, starting and ending each day at lat, lon.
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

/// What to plan.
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

/// The haversine distance.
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
    /// Where each point is.
    points: Vec<(f64, f64)>,
    road_factor: f64,
    /// The minutes from each point to each other.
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

/// How many steps each part of making a plan may take: a change tried to a
/// route, or a stop walked past on one. A second or so of work.
const STEPS: usize = 100_000_000;

/// The steps left.
struct Steps(usize);

impl Steps {
    /// Takes `n` steps, unless there are fewer.
    fn take(&mut self, n: usize) -> bool {
        let left = self.0.checked_sub(n);
        self.0 = left.unwrap_or(self.0);
        left.is_some()
    }
}

/// More than two ways to add up a day can differ by. A visit takes a minute
/// or more, so a day has 1,440 at most and adds fewer than 2,900 numbers,
/// each time rounding by half of 2^-42 minutes or less.
const ROUNDING: f64 = 7e-10;

/// How much later than the last minute that will do still counts as in
/// time, until the day is walked through.
const LENIENCE: f64 = 1e-6;

/// Visits one after another, as they matter to the rest of a day: when
/// somebody who gets to the first at some minute leaves the last. Two
/// stretches make a longer one without going through their visits again.
#[derive(Clone, Copy, Debug)]
struct Stretch {
    /// The minutes it takes when nobody waits on the way.
    takes: f64,
    /// No one leaves before this: a visit on it opens late.
    least: f64,
    /// Whoever starts it later finds a visit on it closed.
    latest: f64,
}

impl Stop {
    /// Whether it has hours: both 0 means any time.
    fn has_hours(&self) -> bool {
        self.open != 0 || self.close != 0
    }

    /// Whether somebody who comes at `t` comes too late.
    fn is_shut(&self, t: f64) -> bool {
        self.has_hours() && t > self.close as f64
    }

    /// When the visit of somebody who comes at `t` is over.
    fn over(&self, t: f64) -> f64 {
        let from = if self.has_hours() {
            go_max(t, self.open as f64)
        } else {
            t
        };
        from + self.minutes as f64
    }
}

impl Stretch {
    fn visit(s: &Stop) -> Stretch {
        let takes = s.minutes as f64;
        let (least, latest) = if s.has_hours() {
            (s.open as f64 + takes, s.close as f64)
        } else {
            (f64::NEG_INFINITY, f64::INFINITY)
        };
        Stretch {
            takes,
            least,
            latest,
        }
    }

    /// Being home by minute `end`.
    fn home(end: i64) -> Stretch {
        Stretch {
            takes: 0.0,
            least: f64::NEG_INFINITY,
            latest: end as f64,
        }
    }

    /// About when somebody who starts it at `t` is done, never when that is
    /// too late.
    fn done(self, t: f64) -> f64 {
        if t > self.latest + LENIENCE {
            return f64::INFINITY;
        }
        (t + self.takes).max(self.least)
    }

    /// This, `way` minutes on the road, and `next`.
    fn then(self, way: f64, next: Stretch) -> Stretch {
        let there = self.least + way;
        let latest = if there > next.latest + LENIENCE {
            f64::NEG_INFINITY
        } else {
            self.latest.min(next.latest - way - self.takes)
        };
        Stretch {
            takes: self.takes + way + next.takes,
            least: (there + next.takes).max(next.least),
            latest,
        }
    }
}

/// A day that keeps every time, as it stands, for trying changes to it.
struct Line {
    start: f64,
    /// When the day starts, then when each visit is over.
    over: Vec<f64>,
    /// From each visit on to the way home, then the way home alone.
    rest: Vec<Stretch>,
    /// The minutes it takes, waits included.
    length: f64,
}

impl Planner {
    fn home(&self, s: usize) -> usize {
        self.stops.len() + s
    }

    /// The kilometres by road between two points.
    fn km(&self, i: usize, j: usize) -> f64 {
        let (Some(a), Some(b)) = (self.points.get(i), self.points.get(j)) else {
            return 0.0;
        };
        distance_km(a.0, a.1, b.0, b.1) * self.road_factor
    }

    /// The point visit number `n` of a route is reached from.
    fn from(&self, r: &Day, n: usize) -> usize {
        let before = n.checked_sub(1).and_then(|n| r.order.get(n));
        before.copied().unwrap_or_else(|| self.home(r.person))
    }

    /// The point of visit number `n` of a route, home after the last.
    fn to(&self, r: &Day, n: usize) -> usize {
        let there = r.order.get(n).copied();
        there.unwrap_or_else(|| self.home(r.person))
    }

    /// A route that keeps every time, as it stands.
    fn line(&self, r: &Day) -> Line {
        let person = self.people.get(r.person);
        let (start, end) = person.map_or((0, 0), |p| (p.start, p.end));
        let start = start as f64;
        let way = |n: usize| at(&self.mins, self.from(r, n), self.to(r, n));
        let visits: Vec<&Stop> = r.order.iter().filter_map(|&i| self.stops.get(i)).collect();
        let mut t = start;
        let mut over = vec![t];
        for (n, s) in visits.iter().enumerate() {
            t = s.over(t + way(n));
            over.push(t);
        }
        t += way(visits.len());
        let mut last = Stretch::home(end);
        let mut rest = vec![last];
        for (n, s) in visits.iter().enumerate().rev() {
            last = Stretch::visit(s).then(way(n + 1), last);
            rest.push(last);
        }
        rest.reverse();
        Line {
            start,
            over,
            rest,
            length: t - start,
        }
    }

    /// About when a day ends with `part`, which goes from point `ends.0` to
    /// `ends.1`, in place of its visits from number `n` to before `m`; never
    /// when that misses an opening time or the day's end.
    fn about(
        &self,
        (r, line): (&Day, &Line),
        (n, m): (usize, usize),
        ends: (usize, usize),
        part: Stretch,
    ) -> f64 {
        let (Some(t), Some(rest)) = (line.over.get(n), line.rest.get(m)) else {
            return f64::INFINITY;
        };
        let left = part.done(t + at(&self.mins, self.from(r, n), ends.0));
        rest.done(left + at(&self.mins, ends.1, self.to(r, m)))
    }

    /// When it ends with `visits` in their place, to the last bit; none
    /// when that misses an opening time or the day's end.
    fn walk(
        &self,
        (r, line): (&Day, &Line),
        (n, m): (usize, usize),
        visits: impl Iterator<Item = usize>,
    ) -> Option<f64> {
        let mut here = self.from(r, n);
        let mut t = *line.over.get(n)?;
        for i in visits.chain(r.order.get(m..)?.iter().copied()) {
            let Some(s) = self.stops.get(i) else { continue };
            t += at(&self.mins, here, i);
            if s.is_shut(t) {
                return None;
            }
            t = s.over(t);
            here = i;
        }
        t += at(&self.mins, here, self.home(r.person));
        let end = self.people.get(r.person)?.end as f64;
        (t <= end).then_some(t)
    }

    /// Whether a route may have a stop too, for all but its times. `only`
    /// holds the ids of who may visit, none when all may.
    fn may_have(&self, r: &Day, s: &Stop, only: &HashSet<&str>) -> bool {
        let Some(person) = self.people.get(r.person) else {
            return false;
        };
        if !s.salesperson.is_empty() && person.id != s.salesperson {
            return false;
        }
        if !only.is_empty() && !only.contains(person.id.as_str()) {
            return false;
        }
        if person.max_visits > 0 && r.order.len() as i64 >= person.max_visits {
            return false;
        }
        let room = |most: &i64| {
            let visits = r.order.iter().filter_map(|&i| self.stops.get(i));
            (visits.filter(|v| v.kind == s.kind).count() as i64) < *most
        };
        s.kind.is_empty() || self.kind_max.get(&s.kind).is_none_or(room)
    }

    /// Each stop of order where it adds the least time to a route it fits;
    /// those that fit nowhere come back.
    fn insert_all(&self, routes: &mut [Day], order: &[usize], steps: &mut Steps) -> Vec<usize> {
        let mut left = Vec::new();
        let mut lines: Vec<Line> = routes.iter().map(|r| self.line(r)).collect();
        for &i in order {
            let Some(s) = self.stops.get(i) else { continue };
            let only: HashSet<&str> = s.salespeople.iter().map(String::as_str).collect();
            let mut best: Option<(usize, usize)> = None;
            let mut best_cost = f64::INFINITY;
            for (ri, (r, line)) in routes.iter().zip(&lines).enumerate() {
                if !self.may_have(r, s, &only) {
                    continue;
                }
                let off = if s.day > 0 {
                    (r.day - s.day).abs()
                } else {
                    r.day - 1
                };
                let cost = |end: f64| end - line.start - line.length + DAY_COST * off as f64;
                for n in 0..=r.order.len() {
                    let end = self.about((r, line), (n, n), (i, i), Stretch::visit(s));
                    let mut c = cost(end);
                    if c >= best_cost + ROUNDING {
                        continue;
                    }
                    // Once the steps are used up, about has to do.
                    if steps.take(r.order.len() - n + 1) {
                        let Some(end) = self.walk((r, line), (n, n), once(i)) else {
                            continue;
                        };
                        c = cost(end);
                    }
                    if c < best_cost {
                        best = Some((ri, n));
                        best_cost = c;
                    }
                }
            }
            let best = best.and_then(|(ri, n)| Some((n, routes.get_mut(ri)?, lines.get_mut(ri)?)));
            match best {
                Some((n, r, line)) if self.walk((r, line), (n, n), once(i)).is_some() => {
                    r.order.insert(n, i);
                    *line = self.line(r);
                }
                _ => left.push(i),
            }
        }
        left
    }

    /// Puts visit number `n` of a route before `turned`, the visits just
    /// before it turned round.
    fn turn(&self, r: &Day, n: usize, turned: Option<Stretch>) -> Option<Stretch> {
        let here = self.to(r, n);
        let visit = Stretch::visit(self.stops.get(here)?);
        Some(match turned {
            Some(rest) => visit.then(at(&self.mins, here, self.from(r, n)), rest),
            None => visit,
        })
    }

    /// Shortens r by reversing stretches of it while that keeps every opening
    /// time and there are steps left.
    fn improve(&self, r: &mut Day, steps: &mut Steps) {
        let mut line = self.line(r);
        let mut better = true;
        while better {
            better = false;
            let n = r.order.len();
            for i in 0..n.saturating_sub(1) {
                // The visits from i to j turned round, as one stretch.
                let mut turned = self.turn(r, i, None);
                for j in i + 1..n {
                    turned = self.turn(r, j, turned);
                    let (Some(part), true) = (turned, steps.take(1)) else {
                        return;
                    };
                    let ends = (self.to(r, j), self.to(r, i));
                    let end = self.about((r, &line), (i, j + 1), ends, part);
                    if end - line.start >= line.length - LEAST_GAIN + ROUNDING {
                        continue;
                    }
                    if !steps.take(n) {
                        return;
                    }
                    let part = r.order.get(i..=j).unwrap_or_default();
                    let part = part.iter().rev().copied();
                    let Some(end) = self.walk((r, &line), (i, j + 1), part) else {
                        continue;
                    };
                    if end - line.start < line.length - LEAST_GAIN {
                        if let Some(part) = r.order.get_mut(i..=j) {
                            part.reverse();
                        }
                        line = self.line(r);
                        turned = (i..=j).fold(None, |turned, n| self.turn(r, n, turned));
                        better = true;
                    }
                }
            }
        }
    }
}

/// The minutes that make a reversed stretch worth it.
const LEAST_GAIN: f64 = 1e-9;

/// The minutes a day later, or a day away from a stop's best day, costs.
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

pub fn round1(v: f64) -> f64 {
    (v * 10.0).round() / 10.0
}

fn round_int(v: f64) -> i64 {
    v.round() as i64
}

/// The days to plan for so many stops and salespeople (0 means 1), or why
/// that can't be done, in Go's words: what can be said without looking at
/// any of them.
pub fn days_for(stops: usize, salespeople: usize, days: i64) -> Result<i64, String> {
    let days = if days == 0 { 1 } else { days };
    if stops == 0 {
        return Err("there are no stops to plan".into());
    }
    if stops > MAX_STOPS {
        return Err(format!(
            "{stops} stops; at most {MAX_STOPS} can be planned at once"
        ));
    }
    if salespeople == 0 {
        return Err("there is nobody to visit; add a salesperson".into());
    }
    if !(1..=MAX_DAYS).contains(&days) {
        return Err(format!("{days} days; plan 1 to {MAX_DAYS}"));
    }
    if (salespeople as i64).saturating_mul(days) > MAX_ROUTES {
        return Err(format!(
            "{salespeople} salespeople for {days} days are too many routes; at most {MAX_ROUTES}"
        ));
    }
    Ok(days)
}

/// The plan, or why the request can't be planned, in Go's words (without its
/// "visit: bad request: " prefix).
pub fn make(req: &Request) -> Result<Plan, String> {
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
    let days = days_for(req.stops.len(), req.salespeople.len(), req.days)?;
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
        points: Vec::new(),
        road_factor: road,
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
    let mut ids: HashSet<&str> = HashSet::new();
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
    let stops = p.stops.iter().map(|s| (s.lat, s.lon));
    p.points = stops
        .chain(p.people.iter().map(|s| (s.lat, s.lon)))
        .collect();
    let all = 0..p.points.len();
    let from = |i: usize| all.clone().map(|j| p.km(i, j) / speed * 60.0).collect();
    p.mins = all.clone().map(from).collect();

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
    let left = p.insert_all(&mut routes, &order, &mut Steps(STEPS));
    let mut steps = Steps(STEPS);
    for r in &mut routes {
        p.improve(r, &mut steps);
    }
    let left = p.insert_all(&mut routes, &left, &mut Steps(STEPS));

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
            t = s.over(t);
            let km = p.km(here, i);
            rt.visits.push(Visit {
                stop: s.id.clone(),
                arrive: round_int(arrive),
                leave: round_int(t),
                km: round1(km),
            });
            rt.km += km;
            out.planned += s.priority;
            here = i;
        }
        rt.km += p.km(here, p.home(r.person));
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
    fn plans() {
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

    /// The planner as Go has it: each change is a new day, walked through
    /// from its start.
    mod plainly {
        use super::*;

        /// The minutes a day takes; none when it can't be done.
        pub fn schedule(p: &Planner, person: usize, order: &[usize]) -> Option<f64> {
            let sp = &p.people[person];
            if sp.max_visits > 0 && order.len() as i64 > sp.max_visits {
                return None;
            }
            for (kind, &most) in &p.kind_max {
                let there = order.iter().filter(|&&i| p.stops[i].kind == *kind);
                if there.count() as i64 > most {
                    return None;
                }
            }
            let mut here = p.home(person);
            let mut t = sp.start as f64;
            for &i in order {
                let s = &p.stops[i];
                t += p.mins[here][i];
                if s.open != 0 || s.close != 0 {
                    if t > s.close as f64 {
                        return None;
                    }
                    t = t.max(s.open as f64);
                }
                t += s.minutes as f64;
                here = i;
            }
            t += p.mins[here][p.home(person)];
            (t <= sp.end as f64).then_some(t - sp.start as f64)
        }

        pub fn insert_all(p: &Planner, routes: &mut [Day], order: &[usize]) -> Vec<usize> {
            let mut left = Vec::new();
            for &i in order {
                let s = &p.stops[i];
                let mut best = (f64::INFINITY, 0, None);
                for (ri, r) in routes.iter().enumerate() {
                    let id = &p.people[r.person].id;
                    if !s.salesperson.is_empty() && *id != s.salesperson
                        || !s.salespeople.is_empty() && !s.salespeople.contains(id)
                    {
                        continue;
                    }
                    let before = schedule(p, r.person, &r.order).unwrap();
                    for pos in 0..=r.order.len() {
                        let mut tried = r.order.clone();
                        tried.insert(pos, i);
                        let Some(length) = schedule(p, r.person, &tried) else {
                            continue;
                        };
                        let best_day = if s.day > 0 { s.day } else { 1 };
                        let off = (r.day - best_day).abs();
                        let cost = length - before + DAY_COST * off as f64;
                        if cost < best.0 {
                            best = (cost, pos, Some(ri));
                        }
                    }
                }
                match best {
                    (_, pos, Some(ri)) => routes[ri].order.insert(pos, i),
                    _ => left.push(i),
                }
            }
            left
        }

        pub fn improve(p: &Planner, r: &mut Day) {
            let mut better = true;
            while better {
                better = false;
                let mut cur = schedule(p, r.person, &r.order).unwrap();
                for i in 0..r.order.len().saturating_sub(1) {
                    for j in i + 1..r.order.len() {
                        let mut tried = r.order.clone();
                        tried[i..=j].reverse();
                        let length = schedule(p, r.person, &tried);
                        if let Some(l) = length.filter(|l| *l < cur - 1e-9) {
                            r.order = tried;
                            cur = l;
                            better = true;
                        }
                    }
                }
            }
        }
    }

    /// Numbers that come as they fall, and the same each time.
    struct Dice(u64);

    impl Dice {
        /// From 0 to below `n`.
        fn roll(&mut self, n: i64) -> i64 {
            self.0 ^= self.0 << 13;
            self.0 ^= self.0 >> 7;
            self.0 ^= self.0 << 17;
            (self.0 % n as u64) as i64
        }

        /// One in `n` times.
        fn hit(&mut self, n: i64) -> bool {
            self.roll(n) == 0
        }
    }

    /// Stops and people at `points`, `scale` minutes apart for each step.
    fn planner(
        stops: Vec<Stop>,
        people: Vec<Salesperson>,
        points: &[(f64, f64)],
        scale: f64,
    ) -> Planner {
        let way = |a: &(f64, f64), b: &(f64, f64)| (a.0 - b.0).hypot(a.1 - b.1) * scale;
        let from = |a| points.iter().map(|b| way(a, b)).collect();
        Planner {
            kind_max: HashMap::new(),
            stops,
            people,
            points: Vec::new(),
            road_factor: 1.0,
            mins: points.iter().map(from).collect(),
        }
    }

    fn routes(p: &Planner, days: i64) -> Vec<Day> {
        let day = |day| {
            (0..p.people.len()).map(move |person| Day {
                person,
                day,
                order: Vec::new(),
            })
        };
        (1..=days).flat_map(day).collect()
    }

    /// A small request with all there is to go by: hours, kinds, days and
    /// people to keep to, and neighbours that are as good as each other.
    fn drawn(dice: &mut Dice) -> (Planner, Vec<Day>) {
        let people: Vec<Salesperson> = (0..1 + dice.roll(3))
            .map(|n| {
                let start = dice.roll(3) * 240;
                Salesperson {
                    id: format!("p{n}"),
                    start,
                    end: start + 120 + dice.roll(600),
                    max_visits: if dice.hit(3) { 1 + dice.roll(9) } else { 0 },
                    ..Salesperson::default()
                }
            })
            .collect();
        let days = 1 + dice.roll(2);
        let stops: Vec<Stop> = (0..1 + dice.roll(30))
            .map(|_| {
                let open = if dice.hit(2) { dice.roll(1000) } else { 0 };
                let only = dice.roll(4 * people.len() as i64) as usize;
                let only = people.get(only).map(|p| p.id.clone());
                Stop {
                    minutes: 1 + dice.roll(30),
                    open,
                    close: if open > 0 { open + dice.roll(400) } else { 0 },
                    kind: ["", "lead", "shop"][dice.roll(3) as usize].to_owned(),
                    day: dice.roll(days + 1),
                    salesperson: only.clone().filter(|_| dice.hit(2)).unwrap_or_default(),
                    salespeople: only.into_iter().filter(|_| dice.hit(2)).collect(),
                    ..Stop::default()
                }
            })
            .collect();
        let points: Vec<(f64, f64)> = (0..stops.len() + people.len())
            .map(|_| (dice.roll(6) as f64, dice.roll(6) as f64))
            .collect();
        let mut p = planner(stops, people, &points, 1.0 + dice.roll(9) as f64 / 3.0);
        if dice.hit(2) {
            p.kind_max.insert("shop".into(), dice.roll(4));
        }
        let routes = routes(&p, days);
        (p, routes)
    }

    fn orders(routes: &[Day]) -> Vec<Vec<usize>> {
        routes.iter().map(|r| r.order.clone()).collect()
    }

    #[test]
    fn what_a_glance_rules_out_go_would_not_have_kept() {
        let mut dice = Dice(20_260_917);
        let (mut turned, mut unplanned) = (0, 0);
        for n in 0..300 {
            let (p, mut ours) = drawn(&mut dice);
            let mut gos = routes(&p, ours.last().unwrap().day);
            let all: Vec<usize> = (0..p.stops.len()).collect();
            let left = p.insert_all(&mut ours, &all, &mut Steps(STEPS));
            assert_eq!(left, plainly::insert_all(&p, &mut gos, &all), "case {n}");
            assert_eq!(orders(&ours), orders(&gos), "case {n}");
            for (r, go) in ours.iter_mut().zip(&mut gos) {
                p.improve(r, &mut Steps(STEPS));
                let before = go.order.clone();
                plainly::improve(&p, go);
                assert_eq!(r.order, go.order, "case {n} shortened");
                turned += usize::from(go.order != before);
            }
            let again = p.insert_all(&mut ours, &left, &mut Steps(STEPS));
            assert_eq!(again, plainly::insert_all(&p, &mut gos, &left), "case {n}");
            assert_eq!(orders(&ours), orders(&gos), "case {n} at the end");
            unplanned += again.len();
        }
        assert!(turned > 50 && unplanned > 300, "{turned} {unplanned}");
    }

    /// A day from midnight to midnight with `n` visits of a minute, close
    /// together.
    fn long_day(n: usize) -> (Planner, Vec<Day>) {
        let mut dice = Dice(7);
        let visit = Stop {
            minutes: 1,
            ..Stop::default()
        };
        let person = Salesperson {
            end: 24 * 60,
            ..Salesperson::default()
        };
        let mut place = || dice.roll(10_000) as f64 / 10_000.0;
        let points: Vec<(f64, f64)> = (0..=n).map(|_| (place(), place())).collect();
        let p = planner(vec![visit; n], vec![person], &points, 5.0);
        let routes = routes(&p, 1);
        (p, routes)
    }

    /// Walking through each change of one round of shortening alone would
    /// take five times the steps there are.
    #[test]
    fn a_day_of_a_thousand_visits_takes_few_steps() {
        let (p, mut routes) = long_day(1000);
        let all: Vec<usize> = (0..p.stops.len()).collect();
        let mut steps = Steps(STEPS);
        assert!(p.insert_all(&mut routes, &all, &mut steps).is_empty());
        let inserting = STEPS - steps.0;
        let before = p.line(&routes[0]).length;
        let mut steps = Steps(STEPS);
        p.improve(&mut routes[0], &mut steps);
        let shortening = STEPS - steps.0;
        assert!(p.line(&routes[0]).length < before - 1.0);
        assert!(
            inserting < 15_000_000 && shortening < 6_000_000,
            "{inserting} {shortening}"
        );
    }

    #[test]
    fn a_plan_that_runs_out_of_steps_still_keeps_every_time() {
        let mut dice = Dice(20_261_229);
        let (mut planned, mut could) = (0, 0);
        for n in 0..300 {
            let (p, mut routes) = drawn(&mut dice);
            let mut unhurried = self::routes(&p, routes.last().unwrap().day);
            let all: Vec<usize> = (0..p.stops.len()).collect();
            could += all.len() - p.insert_all(&mut unhurried, &all, &mut Steps(STEPS)).len();
            // It runs out in the middle, or has none to begin with.
            let few = || Steps(if n % 2 == 0 { 0 } else { 40 });
            let mut there = p.insert_all(&mut routes, &all, &mut few());
            planned += all.len() - there.len();
            for r in &mut routes {
                p.improve(r, &mut few());
                let length = plainly::schedule(&p, r.person, &r.order);
                assert!(length.is_some(), "case {n}: {:?}", r.order);
                there.extend(&r.order);
            }
            there.sort_unstable();
            assert_eq!(there, all, "case {n}: each stop once");
        }
        assert!(planned * 100 > could * 98, "{planned} of {could}");
    }

    #[test]
    fn distances_match_known_ones() {
        // Jakarta to Bandung is about 116 km as the crow flies.
        let d = distance_km(-6.2088, 106.8456, -6.9175, 107.6191);
        assert!((d - 116.0).abs() < 2.0, "{d}");
        assert_eq!(distance_km(1.0, 2.0, 1.0, 2.0), 0.0);
    }
}
