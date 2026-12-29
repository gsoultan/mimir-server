// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! What a sales team's history shows before anything is taught, and the
//! tables two models learn from: internal/forecast's teach.go, with the
//! columns of its forecast.go, promos.go and daysoff.go that name what a
//! model reads.

use std::collections::{HashMap, HashSet};

use serde_json::{Map, Value};

use crate::daysoff::{date, DayOff};
use crate::forecast::{
    season, status, Customer, Features, History, Look, Sampled, Trend, MAX_WINDOW, NEVER,
};
use crate::table::{cents, Csv};

pub const COL_CUSTOMER: &str = "customer_id";
pub const COL_SNAPSHOT: &str = "snapshot_date";
pub const COL_WINDOW: &str = "visit_window_days";
/// The yes-or-no answer the chance model learns.
pub const COL_BUYS: &str = "buys_in_window";
/// The money the amount model learns.
pub const COL_AMOUNT: &str = "amount_in_window";

/// Go's `FeatureColumns`, for the usual look back.
pub const FEATURE_COLUMNS: [&str; 12] = [
    "days_since_last_order",
    "avg_days_between_orders",
    "orders_last_30d",
    "orders_last_90d",
    "order_total_last_90d",
    "avg_order_amount",
    "trend_pct",
    "due_ratio",
    "days_since_last_visit",
    "visits_last_30d",
    "visits_without_order_90d",
    "orders_same_weeks_last_year",
];
/// The columns read with a promo list.
pub const PROMO_COLUMNS: [&str; 3] = [
    "promo_days_in_window",
    "joined_promos_share",
    "promo_order_ratio",
];
/// The columns read with a days-off list.
pub const DAYS_OFF_COLUMNS: [&str; 3] = [
    "working_days_in_window",
    "days_to_next_day_off",
    "days_since_last_day_off",
];

/// The window lengths examples are made for, in days: Go's `Windows`.
const WINDOWS: [i64; 9] = [1, 2, 3, 5, 7, 10, 14, 21, 31];
/// How much order history teaching needs: three months.
pub const MIN_HISTORY_DAYS: i64 = 90;
/// The most rows of the chance table; past it the snapshots are spaced
/// further apart.
const MAX_EXAMPLE_ROWS: i64 = 400_000;

impl Look {
    /// Go's `Lookback.Check`: why it can't be used, for people.
    pub fn check(self) -> Result<(), String> {
        let d = self.days();
        if !(7..=180).contains(&d.recent) {
            return Err(format!(
                "the recent window is {} days; pick 7 to 180",
                d.recent
            ));
        }
        if d.longer <= d.recent || d.longer > 365 {
            return Err(format!(
                "the longer window is {} days; pick more than the recent {}, up to 365",
                d.longer, d.recent
            ));
        }
        if !(30..=730).contains(&d.average) {
            return Err(format!(
                "the average looks back {} days; pick 30 to 730",
                d.average
            ));
        }
        Ok(())
    }

    /// Go's `LookColumns`: `FEATURE_COLUMNS`, where a window other than
    /// the usual one says its days, as orders_last_45d.
    pub fn columns(self) -> Vec<String> {
        let l = self.days();
        let mut cols: Vec<String> = FEATURE_COLUMNS.iter().map(|&c| c.to_owned()).collect();
        if l == Look::default().days() {
            return cols;
        }
        let mut name = |i: usize, name: String| {
            if let Some(c) = cols.get_mut(i) {
                *c = name;
            }
        };
        name(2, format!("orders_last_{}d", l.recent));
        name(3, format!("orders_last_{}d", l.longer));
        name(4, format!("order_total_last_{}d", l.longer));
        name(9, format!("visits_last_{}d", l.recent));
        name(10, format!("visits_without_order_{}d", l.longer));
        if l.average != Look::default().days().average {
            name(1, format!("avg_days_between_orders_{}d", l.average));
            name(5, format!("avg_order_amount_{}d", l.average));
        }
        cols
    }
}

/// Go's `modelColumns`: what a model reads.
fn model_columns(promos: bool, days_off: bool, look: Look) -> Vec<String> {
    let mut cols = look.columns();
    if promos {
        cols.extend(PROMO_COLUMNS.iter().map(|&c| c.to_owned()));
    }
    if days_off {
        cols.extend(DAYS_OFF_COLUMNS.iter().map(|&c| c.to_owned()));
    }
    cols
}

impl Features {
    /// The columns these numbers give a model.
    pub fn columns(&self) -> Vec<String> {
        model_columns(self.promos, self.days_off, self.look)
    }

    /// The numbers, in the order of `columns`.
    pub fn values(&self) -> Vec<f64> {
        let mut v = vec![
            self.since_order,
            self.gap,
            self.orders30,
            self.orders90,
            self.total90,
            self.avg_amount,
            self.trend,
            self.due,
            self.since_visit,
            self.visits30,
            self.visit_no_order,
            self.last_year,
        ];
        if self.promos {
            v.extend([self.promo_days, self.joined, self.promo_ratio]);
        }
        if self.days_off {
            v.extend([self.work_days, self.to_day_off, self.since_day_off]);
        }
        v
    }

    /// The numbers by column name, as text, for asking a model.
    pub fn map(&self) -> HashMap<String, String> {
        self.columns()
            .into_iter()
            .zip(self.values().into_iter().map(cents))
            .collect()
    }
}

impl Customer {
    /// Go's `window`: how many orders in the `n` days from `day`, and
    /// what they come to.
    pub fn window(&self, day: i64, n: i64) -> (usize, f64) {
        let from = self.orders.partition_point(|o| o.day < day);
        let (mut orders, mut amount) = (0, 0.0);
        for o in self.orders.iter().skip(from) {
            if o.day >= day + n {
                break;
            }
            orders += 1;
            amount += o.amount;
        }
        (orders, amount)
    }
}

/// Go's `DaysOffFound`: what a days-off list shows.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct DaysOffFound {
    /// The days off for everyone in the history, and the days of one
    /// salesperson's leave.
    pub days: i64,
    pub leave: i64,
    /// The dates of the days off for everyone in the next 31 days, up to
    /// 6, and how many there are.
    pub soon: Vec<String>,
    pub soon_count: i64,
    /// The day off the orders move most around, how many orders a day the
    /// two weeks before it bring against usual, and the week after it.
    pub name: String,
    pub before: f64,
    pub after: f64,
    /// The days off from today to two months on, up to 200.
    pub coming: Vec<DayOff>,
}

/// Go's `forecast.Findings`: what the history shows, before anything is
/// taught.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Findings {
    pub from: String,
    pub to: String,
    pub days: i64,
    pub customers: usize,
    pub orders: usize,
    pub visits: usize,
    pub skipped: usize,
    /// How many days after a visit its order usually shows up (the 90th
    /// percentile). Teaching leaves out the last days, whose orders may
    /// not be in yet.
    pub order_delay: i64,
    /// The share of orders after a visit that are on its day.
    pub same_day: f64,
    /// The median of customers' average days between orders.
    pub median_gap: f64,
    pub growing: usize,
    pub dropping: usize,
    pub stopped: usize,
    /// The share of orders with a visit in the week before.
    pub visited: f64,
    pub products: usize,
    pub seasonal: usize,
    pub kinds: usize,
    pub kind_column: String,
    pub kind_ignored: bool,
    pub promo_names: usize,
    pub promos: usize,
    pub promos_soon: usize,
    /// How much more customers order during promos; 0 unknown.
    pub promo_lift: f64,
    pub days_off: Option<DaysOffFound>,
    pub sampled: Option<Sampled>,
    /// Why teaching can't start, for people; "" when it can.
    pub problem: String,
}

/// A float as Go's encoding/json writes it: a whole one without ".0".
pub fn float_json(v: f64) -> Value {
    if v.fract() == 0.0 && v.abs() < 9e15 {
        return Value::from(v as i64);
    }
    Value::from(v)
}

/// A JSON object filled in the order Go's struct names its fields.
#[derive(Default)]
struct Fields(Map<String, Value>);

impl Fields {
    fn set(&mut self, k: &str, v: impl Into<Value>) {
        self.0.insert(k.to_owned(), v.into());
    }

    /// A field Go leaves out when it is empty.
    fn some(&mut self, k: &str, v: impl Into<Value>) {
        let v = v.into();
        let empty = match &v {
            Value::Null => true,
            Value::Bool(b) => !b,
            Value::Number(n) => n.as_f64() == Some(0.0),
            Value::String(s) => s.is_empty(),
            Value::Array(a) => a.is_empty(),
            Value::Object(_) => false,
        };
        if !empty {
            self.0.insert(k.to_owned(), v);
        }
    }
}

impl DaysOffFound {
    fn to_json(&self) -> Value {
        let mut f = Fields::default();
        f.set("Days", self.days);
        f.set("Leave", self.leave);
        f.some("Soon", self.soon.clone());
        f.set("SoonCount", self.soon_count);
        f.some("Name", self.name.as_str());
        f.some("Before", float_json(self.before));
        f.some("After", float_json(self.after));
        let coming: Vec<Value> = self
            .coming
            .iter()
            .map(|d| {
                let mut f = Fields::default();
                f.set("Start", d.start);
                f.set("End", d.end);
                f.set("Salesperson", d.salesperson.as_str());
                f.set("Name", d.name.as_str());
                Value::Object(f.0)
            })
            .collect();
        f.some("Coming", coming);
        Value::Object(f.0)
    }
}

impl Findings {
    /// The findings as Go keeps them with a forecast, with `examples` and
    /// the share of them that `bought` once it was taught (internal/api's
    /// `forecastFindings`).
    pub fn to_json(&self, examples: usize, bought: f64) -> Value {
        let mut f = Fields::default();
        f.set("From", self.from.as_str());
        f.set("To", self.to.as_str());
        f.set("Days", self.days);
        f.set("Customers", self.customers);
        f.set("Orders", self.orders);
        f.set("Visits", self.visits);
        f.set("Skipped", self.skipped);
        f.set("OrderDelay", self.order_delay);
        f.set("SameDay", float_json(self.same_day));
        f.set("MedianGap", float_json(self.median_gap));
        f.set("Growing", self.growing);
        f.set("Dropping", self.dropping);
        f.set("Stopped", self.stopped);
        f.set("Visited", float_json(self.visited));
        f.set("Products", self.products);
        f.set("Seasonal", self.seasonal);
        f.some("Kinds", self.kinds);
        f.some("KindColumn", self.kind_column.as_str());
        f.some("KindIgnored", self.kind_ignored);
        f.some("PromoNames", self.promo_names);
        f.some("Promos", self.promos);
        f.some("PromosSoon", self.promos_soon);
        f.some("PromoLift", float_json(self.promo_lift));
        if let Some(d) = &self.days_off {
            f.set("DaysOff", d.to_json());
        }
        if let Some(s) = &self.sampled {
            let mut g = Fields::default();
            g.set("Seen", s.seen);
            g.set("Kept", s.kept);
            g.some("From", s.from.as_str());
            g.some("Capped", s.capped);
            f.set("Sampled", Value::Object(g.0));
        }
        f.set("Problem", self.problem.as_str());
        f.some("examples", examples);
        f.some("bought", float_json(bought));
        Value::Object(f.0)
    }
}

/// Go's `Examples`: the tables two models learn from.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Examples {
    /// One row for each customer, day and window, with whether they
    /// ordered in it.
    pub chance: Vec<u8>,
    /// The rows where they did, with how much.
    pub amount: Vec<u8>,
    pub chance_rows: usize,
    pub amount_rows: usize,
    /// The share of the chance rows that bought.
    pub bought: f64,
    /// How many days apart the snapshots are.
    pub step: i64,
}

/// What `find` counts over the customers.
#[derive(Default)]
struct Tally {
    delays: Vec<i64>,
    gaps: Vec<f64>,
}

impl Tally {
    /// How long after a visit each order came: the last visit on or
    /// before the order, within a week.
    fn visits_to_orders(&mut self, c: &Customer) {
        let mut visits = c.visits.iter().peekable();
        let mut last = None;
        for o in &c.orders {
            while let Some(v) = visits.next_if(|v| v.day <= o.day) {
                last = Some(v.day);
            }
            if let Some(v) = last.filter(|v| o.day - v <= 7) {
                self.delays.push(o.day - v);
            }
        }
    }
}

impl History {
    /// Go's `Sold`: what customer `id` ordered on the days from `from` up
    /// to, not with, `to`.
    pub fn sold(&self, id: &str, from: i64, to: i64) -> f64 {
        match self.customers.get(id) {
            Some(c) if to > from => c.window(from, to - from).1,
            _ => 0.0,
        }
    }

    /// Go's `LastVisit`: the last day customer `id` was visited.
    pub fn last_visit(&self, id: &str) -> Option<i64> {
        self.customers.get(id)?.visits.last().map(|v| v.day)
    }

    /// The customers' ids in order.
    pub(crate) fn ids(&self) -> Vec<&str> {
        let mut ids: Vec<&str> = self.customers.keys().map(String::as_str).collect();
        ids.sort_unstable();
        ids
    }

    /// Go's `PromoLift`: the average of how much more each customer
    /// orders during promos, for at least five who show it.
    fn promo_lift(&self, day: i64) -> f64 {
        let (mut sum, mut n) = (0.0, 0);
        for id in self.ids() {
            let Some(c) = self.customers.get(id) else {
                continue;
            };
            let ratio = self.with_promos(c, day, 1, Features::default()).promo_ratio;
            if ratio != 1.0 && ratio > 0.0 {
                sum += ratio;
                n += 1;
            }
        }
        if n < 5 {
            return 0.0;
        }
        (sum / f64::from(n) * 10.0).round() / 10.0
    }

    /// Go's `OffForAll`: whether `day` is a day off for everyone.
    fn off_for_all(&self, day: i64) -> bool {
        self.days_off
            .iter()
            .flatten()
            .take_while(|d| d.start <= day)
            .any(|d| d.everyone() && d.covers(day))
    }

    /// Go's `FindDaysOff`.
    fn find_days_off(&self, list: &[DayOff], today: i64) -> DaysOffFound {
        let mut out = DaysOffFound::default();
        let mut seen: HashSet<i64> = HashSet::new();
        let mut leave: HashSet<(&str, i64)> = HashSet::new();
        for d in list {
            for x in d.start.max(self.first)..=d.end.min(self.last) {
                if d.everyone() {
                    out.days += i64::from(seen.insert(x));
                } else {
                    out.leave += i64::from(leave.insert((&d.salesperson, x)));
                }
            }
        }
        for x in today..today + MAX_WINDOW {
            if self.off_for_all(x) {
                out.soon_count += 1;
                if out.soon.len() < 6 {
                    out.soon.push(date(x));
                }
            }
        }
        out.coming = list
            .iter()
            .take_while(|d| d.start < today + 62)
            .filter(|d| d.end >= today)
            .take(200)
            .cloned()
            .collect();
        if let Some((name, before, after)) = self.day_off_lift(list) {
            (out.name, out.before, out.after) = (name, before, after);
        }
        out
    }

    /// Go's `dayOffLift`: the day off, by name, that orders move most
    /// around, with how the two weeks before it and the week after it
    /// compare with a usual day.
    fn day_off_lift(&self, list: &[DayOff]) -> Option<(String, f64, f64)> {
        #[derive(Default)]
        struct Sums {
            name: String,
            before: f64,
            after: f64,
            before_days: f64,
            after_days: f64,
        }
        if self.last <= self.first {
            return None;
        }
        let mut per_day: HashMap<i64, f64> = HashMap::new();
        let mut total = 0.0;
        for o in self.customers.values().flat_map(|c| &c.orders) {
            *per_day.entry(o.day).or_insert(0.0) += 1.0;
            total += 1.0;
        }
        let usual = total / (self.last - self.first + 1) as f64;
        if usual <= 0.0 {
            return None;
        }
        let on = |x: i64| per_day.get(&x).copied().unwrap_or(0.0);
        let mut at: HashMap<String, usize> = HashMap::new();
        let mut sums: Vec<Sums> = Vec::new();
        for d in list {
            if !d.everyone()
                || d.name.is_empty()
                || d.start - 14 < self.first
                || d.end + 7 > self.last
            {
                continue;
            }
            let i = *at
                .entry(crate::forecast::go_lower(&d.name))
                .or_insert(sums.len());
            if i == sums.len() {
                sums.push(Sums {
                    name: d.name.clone(),
                    ..Sums::default()
                });
            }
            let Some(s) = sums.get_mut(i) else {
                continue;
            };
            for x in d.start - 14..d.start {
                s.before += on(x);
                s.before_days += 1.0;
            }
            for x in d.end + 1..=d.end + 7 {
                s.after += on(x);
                s.after_days += 1.0;
            }
        }
        let (mut best, mut found) = (0.0, None);
        for s in sums {
            let b = s.before / s.before_days / usual;
            let a = s.after / s.after_days / usual;
            let moved = (b - 1.0).abs() + (a - 1.0).abs();
            if moved > best {
                best = moved;
                let round = |v: f64| (v * 100.0).round() / 100.0;
                found = Some((s.name, round(b), round(a)));
            }
        }
        // Less than a tenth isn't worth saying.
        found.filter(|_| best >= 0.1)
    }

    /// Go's `Find`: what the history shows as of day `today`.
    pub fn find(&self, today: i64) -> Findings {
        let mut f = Findings {
            from: date(self.first),
            to: date(self.last),
            days: self.last - self.first + 1,
            customers: self.customers.len(),
            orders: self.orders,
            visits: self.visits,
            skipped: self.skipped,
            products: self.products,
            kinds: self.kinds,
            kind_column: self.kind_column.clone(),
            kind_ignored: self.kind_ignored,
            promo_names: self.promo_names,
            sampled: self.sampled.clone(),
            ..Findings::default()
        };
        if self.promoted() {
            let names: HashSet<&str> = self.promo_list.iter().map(|p| p.name.as_str()).collect();
            f.promos = names.len();
            f.promos_soon = self
                .promo_list
                .iter()
                .filter(|p| p.start < today + 30 && p.end >= today)
                .count();
            f.promo_lift = self.promo_lift(today);
        }
        f.days_off = self
            .days_off
            .as_ref()
            .map(|list| self.find_days_off(list, today));
        let mut t = Tally::default();
        for c in self.customers.values() {
            t.visits_to_orders(c);
            let at = c.at_with(today, Look::default());
            if at.gap < NEVER {
                t.gaps.push(at.gap);
            }
            f.seasonal += usize::from(season(&at));
            match status(&at) {
                Trend::Growing => f.growing += 1,
                Trend::Dropping => f.dropping += 1,
                Trend::Stopped => f.stopped += 1,
                Trend::Steady | Trend::New => {}
            }
        }
        f.add(t);
        f
    }

    /// Go's `Examples`: every step days (a week, or more for large
    /// histories) from three months in, each customer seen by then as on
    /// that day, with two windows picked by turn, and whether and how
    /// much they ordered in each. Windows that end in the last `delay`
    /// days, or after `today`, are left out: their orders may not be in.
    pub fn examples(&self, today: i64, delay: i64) -> Result<Examples, String> {
        let end = (self.last + 1).min(today) - delay;
        let need = MIN_HISTORY_DAYS.max(self.look.days().longer);
        let start = self.first + need;
        if end - start < 14 {
            return Err(format!(
                "too little history to learn from: teaching needs more than {} days of orders",
                need + 14 + delay
            ));
        }
        let ids = self.ids();
        let mut step = 7;
        while (end - start + step - 1) / step * ids.len() as i64 * 2 > MAX_EXAMPLE_ROWS && step < 91
        {
            step += 7;
        }
        let (mut chance, mut amount) = (Csv::default(), Csv::default());
        let cols = model_columns(self.promoted(), self.days_off.is_some(), self.look);
        for (table, answer) in [(&mut chance, COL_BUYS), (&mut amount, COL_AMOUNT)] {
            for c in [COL_CUSTOMER, COL_SNAPSHOT, COL_WINDOW] {
                table.cell(c);
            }
            for c in &cols {
                table.cell(c);
            }
            table.cell(answer);
            table.end();
        }
        let mut out = Examples {
            step,
            ..Examples::default()
        };
        let mut day = start;
        while day < end {
            let on = date(day);
            for id in &ids {
                let Some(c) = self.customers.get(*id).filter(|c| c.start() < day) else {
                    continue;
                };
                let f = c.at_with(day, self.look);
                for n in pick_windows(id, day) {
                    if day + n > end {
                        continue;
                    }
                    let from = chance.len();
                    chance.cell(id);
                    chance.cell(&on);
                    chance.cell(&n.to_string());
                    for v in self.describe(c, day, n, f.clone()).values() {
                        chance.number(v);
                    }
                    let (orders, sum) = c.window(day, n);
                    out.chance_rows += 1;
                    if orders > 0 {
                        amount.copy(chance.since(from));
                        amount.number(sum);
                        amount.end();
                        out.amount_rows += 1;
                    }
                    chance.cell(if orders > 0 { "yes" } else { "no" });
                    chance.end();
                }
            }
            day += step;
        }
        if out.chance_rows < 200 {
            return Err(format!(
                "only {} examples could be made; teaching needs more customers or a longer history",
                out.chance_rows
            ));
        }
        if out.amount_rows == 0 {
            return Err("no customer ordered in any window; check the orders' dates".into());
        }
        if out.amount_rows == out.chance_rows {
            return Err(
                "every customer ordered in every window, so there is nothing to tell apart".into(),
            );
        }
        out.bought = out.amount_rows as f64 / out.chance_rows as f64;
        out.chance = chance.into_bytes();
        out.amount = amount.into_bytes();
        Ok(out)
    }
}

impl Findings {
    /// The findings the counts over all customers give.
    fn add(&mut self, mut t: Tally) {
        let n = t.delays.len();
        if n > 0 {
            t.delays.sort_unstable();
            let at = ((0.9 * n as f64).ceil() as usize)
                .saturating_sub(1)
                .min(n - 1);
            self.order_delay = t.delays.get(at).copied().unwrap_or(0);
            let same = t.delays.iter().filter(|&&d| d == 0).count();
            self.same_day = same as f64 / n as f64;
        }
        if self.orders > 0 {
            self.visited = n as f64 / self.orders as f64;
        }
        t.gaps.sort_unstable_by(f64::total_cmp);
        if let Some(mid) = t.gaps.get(t.gaps.len() / 2) {
            self.median_gap = (mid * 10.0).round() / 10.0;
        }
        if self.days < MIN_HISTORY_DAYS {
            self.problem = format!("The orders cover {} days; teaching needs at least {MIN_HISTORY_DAYS} (three months), and a year shows seasons too.", self.days);
        } else if self.customers < 10 {
            self.problem =
                "There are fewer than 10 customers; teaching needs more to learn from.".into();
        }
    }
}

/// Go's hash/fnv `New32a` over the bytes of `s`.
pub(crate) fn fnv32a(s: &str) -> u32 {
    s.bytes().fold(0x811c_9dc5, |h, b| {
        (h ^ u32::from(b)).wrapping_mul(0x0100_0193)
    })
}

/// Go's `pickWindows`: two window lengths for a customer and day, by
/// turn, so every length is seen about as often.
fn pick_windows(id: &str, day: i64) -> [i64; 2] {
    let n = WINDOWS.len();
    // Days before 1970 count back from the first window; Go would stop
    // there, and no table goes back that far.
    let turn = (day / 7).rem_euclid(n as i64) as usize;
    let i = (fnv32a(id) as usize % n + turn) % n;
    let j = (i + n / 2) % n;
    [
        WINDOWS.get(i).copied().unwrap_or(7),
        WINDOWS.get(j).copied().unwrap_or(7),
    ]
}
