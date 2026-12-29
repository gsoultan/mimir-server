// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! The customers a plan is made for: which rows of their table can be
//! planned, what a forecast knows about each, and what a model says.

use std::collections::{HashMap, HashSet};
use std::ops::Range;
use std::sync::atomic::AtomicUsize;
use std::sync::{Arc, Mutex};

use mimir_data::plain::go_parse_float;
use mimir_data::text::go_quote;

use super::dates::{apply_days_off, plan_dates, visit_day, Off};
use super::days::{Days, Summary};
use super::people::check_salespeople;
use super::ranker::{Answer, Ranker, WITHIN};
use super::settings::{Person, Settings};
use super::table::{self as tab, column, days_since, minute_of, money, on_earth, yes, Table};
use super::{plural, MAX_CUSTOMERS, MAX_SALESPEOPLE};
use crate::daysoff::{date, DayOff};
use crate::forecast::{Features, History, COL_KINDS};
use crate::offers::{Offer, Place, Scope};
use crate::reasons::Part;
use crate::teach::{COL_SNAPSHOT, COL_WINDOW};

/// What a model is asked about one customer: its columns' values.
pub type Fields = HashMap<String, String>;

/// What a plan is made from.
pub struct Input {
    pub settings: Settings,
    /// A CSV with a header row.
    pub customers: Vec<u8>,
    pub salespeople: Vec<Person>,
    /// The days nobody works and each salesperson's leave, on top of the
    /// weekdays the settings skip.
    pub days_off: Vec<DayOff>,
    /// Today in the plan's time zone, and in UTC.
    pub today: i64,
    pub now: i64,
    /// A forecast's history, when one ranks the customers.
    pub history: Option<Arc<History>>,
}

/// One customer to plan.
#[derive(Clone, Debug, Default)]
pub(super) struct Customer {
    /// Its row in the table.
    pub row: usize,
    /// Its salesperson, among the plan's.
    pub person: usize,
    pub lat: f64,
    pub lon: f64,
    pub must: bool,
    pub minutes: i64,
    pub open: Option<i64>,
    pub close: Option<i64>,
    /// How likely it is to order, and how much.
    pub priority: f64,
    pub value: f64,
    /// What a visit is expected to bring, for ranking.
    pub worth: f64,
    /// Multiplies the worth; 0 is as 1.
    pub boost: f64,
    /// The plan day, from 1, best to visit on; 0 is the earliest.
    pub day: i64,
    /// The model couldn't answer for it.
    pub failed: bool,
    /// Its salesperson is behind their target, and it is one of their
    /// biggest.
    pub behind: bool,
    /// Its own priority and order_value, when a forecast plan uses the
    /// customers' columns; 1 and 0 when they aren't given.
    weight: f64,
    own: f64,
    pub known: Option<Box<Known>>,
}

/// What a forecast knows about a customer.
#[derive(Clone, Debug, Default)]
pub(super) struct Known {
    features: Features,
    pub reason: String,
    pub parts: Vec<Part>,
    pub trend: f64,
    pub likely_day: i64,
    pub offer: Offer,
    pub kind: String,
}

/// A plan begun: its dates, its salespeople and the customers' table.
pub struct Start {
    settings: Settings,
    people: Vec<Person>,
    /// The first and last date, before the days off.
    span: (i64, i64),
    off: Off,
    now: i64,
    history: Option<Arc<History>>,
    table: Table,
    /// The customers' priority as a solution answered it, by row.
    ranked: Option<Vec<f64>>,
    warnings: Vec<String>,
}

impl Start {
    /// Works out the dates and reads the customers, or says why no plan
    /// can be made.
    pub fn read(input: Input) -> Result<Start, String> {
        let dates = plan_dates(&input.settings, input.today)?;
        check_salespeople(&input.salespeople, MAX_SALESPEOPLE)?;
        let span = (
            dates.first().copied().unwrap_or_default(),
            dates.last().copied().unwrap_or_default(),
        );
        let off = apply_days_off(&dates, &input.days_off, &input.salespeople);
        if off.dates.is_empty() {
            return Err(
                "Every day of the plan is a day off. Plan more days, or check the days off.".into(),
            );
        }
        let table = Table::read(&input.customers)?;
        if table.is_empty() {
            return Err("There are no customers to plan.".into());
        }
        if table.len() > MAX_CUSTOMERS {
            return Err(format!(
                "{} customers; at most {MAX_CUSTOMERS} can be planned at once. Make a plan for each area.",
                table.len()
            ));
        }
        Ok(Start {
            settings: input.settings,
            people: input.salespeople,
            span,
            off,
            now: input.now,
            history: input.history,
            table,
            ranked: None,
            warnings: Vec::new(),
        })
    }

    /// The customers' table.
    pub fn table(&self) -> &Table {
        &self.table
    }

    /// Puts a solution's answers in the customers' priority column, added
    /// when they have none. `failed` are those it couldn't answer for,
    /// which rank last.
    pub fn rank(&mut self, solution: &str, answers: Vec<f64>, failed: usize) {
        if column(&self.table.header, tab::PRIORITY).is_none() {
            self.table.header.push("priority".into());
        }
        self.ranked = Some(answers);
        if failed > 0 {
            self.warnings.push(format!(
                "{solution} couldn't answer for {}; they are planned last.",
                plural(failed, "customer", "customers")
            ));
        }
    }

    /// Says what the customers' table lacks for a plan ranked by `model`.
    pub fn check(&self, model: Option<&Ranker>) -> Result<(), String> {
        check_header(
            &self.table.header,
            model,
            self.people.len(),
            self.history.is_some(),
        )
    }

    /// Picks the customers to plan. `asked` says a model ranks them, not
    /// their own columns.
    pub fn customers(self, asked: bool) -> Result<Customers, String> {
        Customers::pick(self, asked)
    }
}

/// Says what a customers table lacks for a plan. `forecasted` says a
/// forecast ranks them, which fills in its model's columns. Go's
/// `checkCustomerHeader`.
pub fn check_header(
    header: &[String],
    model: Option<&Ranker>,
    people: usize,
    forecasted: bool,
) -> Result<(), String> {
    let lacks = |names| column(header, names).is_none();
    let mut missing = Vec::new();
    if lacks(tab::CUSTOMER_ID) {
        missing.push("customer_id");
    }
    if lacks(tab::LAT) {
        missing.push("latitude");
    }
    if lacks(tab::LON) {
        missing.push("longitude");
    }
    if people > 1 && lacks(tab::SALESPERSON) {
        missing.push("salesperson_id (there are several salespeople)");
    }
    if model.is_none() && !forecasted && lacks(tab::PRIORITY) && lacks(tab::VALUE) {
        missing.push("priority or order_value (there is no model to rank them)");
    }
    if !missing.is_empty() {
        let mut why = format!("The customers have no {} column.", missing.join(", "));
        if !lacks(&[
            "start_latitude",
            "start_longitude",
            "day_start_minute",
            "max_visits",
        ]) {
            why = format!("This looks like the salespeople file, not the customers: it has start_latitude or day_start_minute. {why}");
        }
        return Err(why);
    }
    match model {
        Some(m) if !forecasted && !header.iter().any(|h| m.reads(h)) => Err(format!(
            "None of the customers' columns is one {} reads. It reads {}.",
            m.name,
            m.some_columns()
        )),
        _ => Ok(()),
    }
}

/// Where the customers' columns are.
struct Columns {
    id: Option<usize>,
    lat: Option<usize>,
    lon: Option<usize>,
    salesperson: Option<usize>,
    minutes: Option<usize>,
    open: Option<usize>,
    close: Option<usize>,
    must: Option<usize>,
    priority: Option<usize>,
    since: Option<usize>,
    value: Option<usize>,
    kind: Option<usize>,
    branch: Option<usize>,
}

impl Columns {
    fn of(header: &[String]) -> Columns {
        let at = |names| column(header, names);
        let kinds: Vec<&str> = COL_KINDS.into_iter().chain(tab::MORE_KINDS).collect();
        Columns {
            id: at(tab::CUSTOMER_ID),
            lat: at(tab::LAT),
            lon: at(tab::LON),
            salesperson: at(tab::SALESPERSON),
            minutes: at(tab::MINUTES),
            open: at(tab::OPEN),
            close: at(tab::CLOSE),
            must: at(tab::MUST),
            priority: at(tab::PRIORITY),
            since: at(tab::SINCE_VISIT),
            value: at(tab::VALUE),
            kind: at(&kinds),
            branch: at(tab::BRANCH),
        }
    }
}

/// The rows a plan leaves out, to say so.
#[derive(Default)]
struct LeftOut {
    twice: usize,
    unplaced: usize,
    unassigned: usize,
    /// A few salespeople of customers that match no salesperson.
    strangers: Vec<String>,
}

/// The customers a plan is made for.
pub struct Customers {
    settings: Settings,
    people: Vec<Person>,
    off: Off,
    history: Option<Arc<History>>,
    table: Table,
    list: Vec<Customer>,
    /// The plan's first day.
    first: i64,
    summary: Summary,
    /// The customers are ranked by what they would order too.
    valued: bool,
}

impl Customers {
    fn pick(start: Start, asked: bool) -> Result<Customers, String> {
        let cols = Columns::of(&start.table.header);
        let mut out = LeftOut::default();
        let mut summary = Summary {
            start_date: date(start.span.0),
            end_date: date(start.span.1),
            customers: count(start.table.len()),
            salespeople: count(start.people.len()),
            days_off: start.off.kept.clone(),
            work_days: count(start.off.dates.len()),
            warnings: start.warnings.clone(),
            ..Summary::default()
        };
        let first = start.off.dates.first().copied().unwrap_or_default();
        let mut picker = Picker {
            start: &start,
            cols: &cols,
            asked,
            first,
            ids: start
                .people
                .iter()
                .enumerate()
                .map(|(i, sp)| (sp.id.as_str(), i))
                .collect(),
            seen: HashSet::with_capacity(start.table.len()),
            places: HashMap::new(),
            left_out: 0,
        };
        let mut list = Vec::new();
        for row in 0..start.table.len() {
            if let Some(c) = picker.customer(row, &mut out) {
                list.push(c);
            }
        }
        summary.left_out = picker.left_out;
        let places = std::mem::take(&mut picker.places);
        drop(picker);
        if let Some(h) = &start.history {
            offer_all(h, &start, &cols, &places, first, &mut list);
        }
        summary.unplaced = count(out.unplaced);
        summary.unassigned = count(out.unassigned);
        out.explain(&start.people, list.is_empty(), &mut summary.warnings)?;
        Ok(Customers {
            valued: cols.value.is_some() && start.ranked.is_none() || start.history.is_some(),
            settings: start.settings,
            people: start.people,
            off: start.off,
            history: start.history,
            table: start.table,
            list,
            first,
            summary,
        })
    }

    /// How many customers there are to plan.
    pub fn len(&self) -> usize {
        self.list.len()
    }

    pub fn is_empty(&self) -> bool {
        self.list.is_empty()
    }

    /// What to ask `model` about some of the customers.
    pub fn asks(&self, model: &Ranker, range: Range<usize>) -> Vec<Fields> {
        let header = &self.table.header;
        let used: Vec<usize> = header
            .iter()
            .enumerate()
            .filter(|(i, h)| {
                model.reads(h)
                    && !header.iter().take(*i).any(|x| x == *h)
                    && *h != COL_WINDOW
                    && !(model.within && *h == WITHIN)
            })
            .map(|(i, _)| i)
            .collect();
        let window = self.settings.days.to_string();
        self.list
            .get(range)
            .unwrap_or_default()
            .iter()
            .map(|c| {
                let mut fields = Fields::with_capacity(used.len() + 1);
                for &i in &used {
                    if let (Some(h), Some(v)) = (header.get(i), self.table.raw(c.row, i)) {
                        fields.insert(h.clone(), v.to_owned());
                    }
                }
                if model.window {
                    fields.insert(COL_WINDOW.into(), window.clone());
                }
                if model.within {
                    // The chance they order within the plan's days, not the
                    // model's usual time.
                    fields.insert(WITHIN.into(), window.clone());
                }
                if let Some(k) = &c.known {
                    let mut knows = k.features.map();
                    knows.insert(COL_SNAPSHOT.into(), date(self.first));
                    fields.extend(knows.into_iter().filter(|(k, _)| model.reads(k)));
                }
                fields
            })
            .collect()
    }

    /// Takes `model`'s answers about the customers from `from` on: how
    /// likely each is to order. None is one it couldn't answer for.
    pub fn chances(&mut self, model: &Ranker, from: usize, answers: &[Option<Answer>]) {
        let days = self.settings.days;
        for (c, a) in self.list.iter_mut().skip(from).zip(answers) {
            match a.as_ref().and_then(|a| model.chance(a, days)) {
                Some(chance) => c.priority = chance,
                None => c.failed = true,
            }
        }
    }

    /// Takes a forecast's amount model's answers: what each customer would
    /// order. One it can't answer for keeps the value it has.
    pub fn amounts(&mut self, from: usize, answers: &[Option<Answer>]) {
        for (c, a) in self.list.iter_mut().skip(from).zip(answers) {
            let Some(a) = a else {
                c.failed = true;
                continue;
            };
            if let Some(v) = a.output.first().map(|&v| f64::from(v)) {
                if v > 0.0 && v.is_finite() {
                    c.value = v.round();
                }
            }
        }
    }

    /// The customers by salesperson, ready to plan their days. `model`
    /// ranked them, as `name` says for people.
    pub fn days(mut self, model: Option<(&Ranker, &str)>) -> Days {
        if let Some((_, name)) = model {
            let failed = self.list.iter().filter(|c| c.failed).count();
            self.summary.failed = count(failed);
            if self.history.is_some() {
                own_columns(&mut self.list);
            }
            if failed > 0 {
                self.summary.warnings.push(format!(
                    "{name} couldn't answer for {}; they are planned last.",
                    plural(failed, "customer", "customers")
                ));
            }
        }
        let mut by_person: Vec<Vec<Customer>> = vec![Vec::new(); self.people.len()];
        for c in self.list {
            if let Some(theirs) = by_person.get_mut(c.person) {
                theirs.push(c);
            }
        }
        Days {
            settings: self.settings,
            people: self.people,
            off: self.off,
            history: self.history,
            id: column(&self.table.header, tab::CUSTOMER_ID),
            name: column(&self.table.header, tab::NAME),
            table: self.table,
            waiting: by_person.into_iter().map(Mutex::new).collect(),
            next: AtomicUsize::new(0),
            summary: self.summary,
            likely: model.map_or(0.6, |(m, _)| m.likely()),
            valued: self.valued,
        }
    }
}

fn count(n: usize) -> i64 {
    i64::try_from(n).unwrap_or(i64::MAX)
}

/// Reads the customers' rows one by one.
struct Picker<'a> {
    start: &'a Start,
    cols: &'a Columns,
    asked: bool,
    first: i64,
    /// The salespeople by id.
    ids: HashMap<&'a str, usize>,
    seen: HashSet<&'a str>,
    /// Every customer's place, kind and branch, for what to offer to
    /// compare with, planned or not.
    places: HashMap<String, Place>,
    left_out: i64,
}

impl<'a> Picker<'a> {
    fn cell(&self, row: usize, col: Option<usize>) -> &'a str {
        self.start.table.cell(row, col)
    }

    /// The customer of a row, unless it is left out.
    fn customer(&mut self, row: usize, out: &mut LeftOut) -> Option<Customer> {
        let (start, cols) = (self.start, self.cols);
        let id = self.cell(row, cols.id);
        if id.is_empty() {
            out.unplaced += 1;
            return None;
        }
        if !self.seen.insert(id) {
            out.twice += 1;
            return None;
        }
        let place = go_parse_float(self.cell(row, cols.lat))
            .zip(go_parse_float(self.cell(row, cols.lon)))
            .filter(|&(lat, lon)| on_earth(lat, lon));
        let Some((lat, lon)) = place else {
            out.unplaced += 1;
            return None;
        };
        let (who, person) = self.salesperson(row);
        if start.history.is_some() {
            self.keep_place(row, id, lat, lon, person);
        }
        let Some(person) = person else {
            out.unassigned += 1;
            if out.strangers.len() < 3 && !out.strangers.iter().any(|s| s == who) {
                out.strangers.push(who.to_owned());
            }
            return None;
        };
        let must = yes(self.cell(row, cols.must));
        if !must && self.visited_lately(row, id) {
            self.left_out += 1;
            return None;
        }
        let mut c = Customer {
            row,
            person,
            lat,
            lon,
            must,
            minutes: self.minutes(row),
            open: minute_of(self.cell(row, cols.open)),
            close: minute_of(self.cell(row, cols.close)),
            priority: if self.asked { 0.0 } else { self.priority(row) },
            // A blank or bad value counts as nothing to order.
            value: go_parse_float(self.cell(row, cols.value))
                .filter(|v| *v > 0.0)
                .unwrap_or(0.0),
            weight: 1.0,
            ..Customer::default()
        };
        if let Some(h) = &start.history {
            self.look_up(h, row, id, &mut c);
        }
        Some(c)
    }

    /// Whose customer a row is, as it says and among the salespeople.
    fn salesperson(&self, row: usize) -> (&'a str, Option<usize>) {
        let mut who = self.cell(row, self.cols.salesperson);
        if let ([one], None) = (self.start.people.as_slice(), self.cols.salesperson) {
            who = &one.id;
        }
        (who, self.ids.get(who).copied())
    }

    fn keep_place(&mut self, row: usize, id: &str, lat: f64, lon: f64, person: Option<usize>) {
        let mut branch = self.cell(row, self.cols.branch);
        if let (true, Some(sp)) = (
            branch.is_empty(),
            person.and_then(|i| self.start.people.get(i)),
        ) {
            branch = &sp.area;
        }
        let place = Place {
            lat,
            lon,
            located: true,
            kind: self.cell(row, self.cols.kind).to_owned(),
            branch: branch.to_owned(),
        };
        self.places.insert(id.to_owned(), place);
    }

    /// Whether they were visited too lately to visit again. Without the
    /// column, a forecast knows the visits it read.
    fn visited_lately(&self, row: usize, id: &str) -> bool {
        let skip = self.start.settings.skip_visited_days;
        if skip <= 0 {
            return false;
        }
        let since = days_since(self.cell(row, self.cols.since)).or_else(|| {
            let day = self.start.history.as_ref()?.last_visit(id)?;
            (day <= self.start.now).then(|| (self.start.now - day) as f64)
        });
        since.is_some_and(|days| days < skip as f64)
    }

    fn minutes(&self, row: usize) -> i64 {
        [
            minute_of(self.cell(row, self.cols.minutes)).unwrap_or(0),
            self.start.settings.visit_minutes,
        ]
        .into_iter()
        .find(|&m| m != 0)
        .unwrap_or(30)
    }

    /// A customer's own priority; 1 when only an order value ranks them.
    fn priority(&self, row: usize) -> f64 {
        if let Some(ranked) = &self.start.ranked {
            return ranked
                .get(row)
                .copied()
                .filter(|v| v.is_finite() && *v >= 0.0)
                .unwrap_or(0.0);
        }
        if self.cols.priority.is_none() {
            return 1.0;
        }
        go_parse_float(self.cell(row, self.cols.priority))
            .filter(|v| *v >= 0.0)
            .unwrap_or(0.0)
    }

    /// What the forecast's history says about a customer, and their own
    /// columns when the plan uses them.
    fn look_up(&self, h: &History, row: usize, id: &str, c: &mut Customer) {
        let set = &self.start.settings;
        let o = h.outlook(id, self.first, set.days);
        c.boost = o.boost;
        // Until the amount model answers.
        c.value = o.features.avg_amount.round();
        c.day = visit_day(&self.start.off.dates, self.first, o.likely_day);
        if set.use_customer_columns {
            if self.cols.priority.is_some() {
                if let Some(v) = go_parse_float(self.cell(row, self.cols.priority)) {
                    if v >= 0.0 {
                        c.weight = v;
                    }
                }
            }
            c.own = money(self.cell(row, self.cols.value));
        }
        c.known = Some(Box::new(Known {
            features: o.features,
            reason: o.reason,
            parts: o.parts,
            trend: o.trend.round(),
            likely_day: o.likely_day,
            ..Known::default()
        }));
    }
}

impl LeftOut {
    /// Says which rows were left out, or that no customer matches a
    /// salesperson.
    fn explain(
        &self,
        people: &[Person],
        nobody: bool,
        warnings: &mut Vec<String>,
    ) -> Result<(), String> {
        if self.twice > 0 {
            warnings.push(format!(
                "{} there more than once; the first row of each was used.",
                plural(self.twice, "customer id is", "customer ids are")
            ));
        }
        if self.unplaced > 0 {
            warnings.push(format!(
                "{} no id or no place (latitude and longitude) and were left out.",
                plural(self.unplaced, "customer has", "customers have")
            ));
        }
        if self.unassigned == 0 {
            return Ok(());
        }
        if nobody {
            let ids: Vec<&str> = people.iter().take(3).map(|sp| sp.id.as_str()).collect();
            return Err(format!("No customer's salesperson_id matches a salesperson. The customers have {}; the salespeople's ids are {}. Use the same ids in both.",
                quote_list(&self.strangers), quote_list(&ids)));
        }
        warnings.push(format!(
            "{} on the list of salespeople, such as {}; they were left out.",
            plural(
                self.unassigned,
                "customer's salesperson isn't",
                "customers' salespeople aren't"
            ),
            quote_list(&self.strangers)
        ));
        Ok(())
    }
}

/// Writes ids for a message: "A", "B" and "C". Go's `quoteList`.
fn quote_list<S: AsRef<str>>(ids: &[S]) -> String {
    let quoted: Vec<String> = ids
        .iter()
        .map(|id| match id.as_ref() {
            "" => "a blank one".into(),
            id => go_quote(id),
        })
        .collect();
    match quoted.split_last() {
        None => "none".into(),
        Some((one, [])) => one.clone(),
        Some((last, rest)) => format!("{} and {last}", rest.join(", ")),
    }
}

/// Works out what to offer every customer of a forecast's plan: what they
/// don't buy yet that the customers the settings compare them with do.
/// Go's `offerAll`.
fn offer_all(
    h: &History,
    start: &Start,
    cols: &Columns,
    places: &HashMap<String, Place>,
    today: i64,
    list: &mut [Customer],
) {
    let set = &start.settings;
    let scope = Scope {
        mode: set.offer_scope.clone(),
        km: set.offer_km,
        branch: set.offer_branch.clone(),
        same_kind: set.offer_same_kind,
    };
    let mut offers = h.offers(scope, places, today, set.days);
    for c in list {
        let id = start.table.cell(c.row, cols.id);
        let Some(known) = &mut c.known else {
            continue;
        };
        known.offer = offers.of(id);
        known.kind = h
            .customers
            .get(id)
            .map(|hc| hc.kind.as_str())
            .filter(|k| !k.is_empty())
            .or(places.get(id).map(|p| p.kind.as_str()))
            .unwrap_or("")
            .to_owned();
    }
}

/// Applies the customers' own columns to a forecast plan: their own
/// order_value in place of the forecast's amount, and their priority
/// against the average priority as a weight. Go's `ownColumns`.
fn own_columns(list: &mut [Customer]) {
    let (mut sum, mut n) = (0.0, 0usize);
    for c in list.iter().filter(|c| c.weight != 1.0) {
        sum += c.weight;
        n += 1;
    }
    let mut avg = 1.0;
    if n > 0 {
        // Customers without a priority count as average.
        avg = (sum + (list.len() - n) as f64) / list.len() as f64;
    }
    for c in list {
        if c.own > 0.0 {
            c.value = c.own;
        }
        if avg > 0.0 && c.weight != 1.0 {
            c.boost = or_one(c.boost) * c.weight / avg;
        }
    }
}

/// Go's `cmp.Or(boost, 1)`.
pub(super) fn or_one(boost: f64) -> f64 {
    if boost == 0.0 {
        1.0
    } else {
        boost
    }
}
