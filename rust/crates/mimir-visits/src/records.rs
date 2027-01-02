// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! Raw records: a spec checked (`Spec.Check`), every id's rows (`Read`), what
//! they show (`Find`) and the examples a model would learn from, and one id as
//! of a day, for asking the model (`At`).

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use serde_json::{json, Value};

use mimir_data::plain::{go_parse_float, yes_no};
use mimir_data::{table, tidy};

use crate::daysoff::{self, parse_day, read_csv};
use crate::forecast::{equal_fold, go_lower, MONTH_DAYS};
use crate::history::{one, who_columns, Cond, Spec};
use crate::table::{cents, Csv};
use crate::teach::float_json;

pub const PLAINLY: i64 = 1;
/// The most lists a history reads. Each comes from where it likes (see
/// [`Place`](crate::history::Place)); the memory they are read into is
/// shared out between them, so more lists don't need more of it.
pub const MAX_LOGS: usize = 20;
const MAX_WHO: usize = 5;
/// The most things to count or add up: 12, or 4 for each list when there
/// are more than three.
const MAX_MEASURES: usize = 12;
const MEASURES_PER_LOG: usize = 4;
const MAX_KEEP: usize = 6;
const MAX_DETAILS: usize = 10;
const MAX_AHEAD: i64 = 365;
pub const AS_OF: &str = "as_of_date";
const LEARN_DAYS: i64 = 14;
const MIN_ENTITIES: usize = 10;
const MIN_EXAMPLES: usize = 200;
const MIN_HAPPENED: usize = 50;
const MAX_EXAMPLES: i64 = 400_000;

const YES_NO: &str = "yes_no";
const NUMBER: &str = "number";
const MANY: &str = "count";
const COUNT: &str = "count";
const SUM: &str = "sum";
const AVG: &str = "avg";
const MAX: &str = "max";
const MIN: &str = "min";

/// The first byte upper-cased. A first character past ASCII is cut in two
/// there, and reads as replacement characters.
pub fn capital(s: &str) -> String {
    let mut chars = s.chars();
    match chars.next() {
        None => String::new(),
        Some(c) if c.is_ascii() => {
            let mut out = c.to_ascii_uppercase().to_string();
            out.push_str(chars.as_str());
            out
        }
        Some(c) => {
            let mut out = "\u{fffd}".repeat(c.len_utf8());
            out.push_str(chars.as_str());
            out
        }
    }
}

/// "a", "a and b", "a, b and c".
fn words(names: &[String]) -> String {
    match names.len() {
        0 => String::new(),
        1 => names[0].clone(),
        n => format!("{} and {}", names[..n - 1].join(", "), names[n - 1]),
    }
}

fn check_cond(c: &Option<Cond>) -> Result<(), String> {
    match c {
        Some(c) if c.column.trim().is_empty() => {
            Err("say which column the condition looks at".into())
        }
        _ => Ok(()),
    }
}

fn idx(i: i64, n: usize) -> Option<usize> {
    usize::try_from(i).ok().filter(|&i| i < n)
}

impl Spec {
    fn check_who(&self, table: &str, main: bool, who: &str, also: &[String]) -> Result<(), String> {
        let cols = who_columns(who, also);
        let named: Vec<&String> = cols.iter().filter(|c| !c.is_empty()).collect();
        if named.is_empty() {
            return Err(format!(
                "say which column of {table} names who or what each row is about"
            ));
        }
        if main && named.len() < cols.len() {
            return Err(format!(
                "one of the columns that name what each row of {table} is about is empty"
            ));
        }
        if cols.len() > MAX_WHO {
            return Err(format!(
                "an answer can be about at most {MAX_WHO} columns together"
            ));
        }
        if cols.len() > self.who().len() {
            return Err(format!(
                "{table} names more columns than the {} say each answer is about",
                self.log_name(0)
            ));
        }
        for (i, c) in named.iter().enumerate() {
            if named[..i].iter().any(|o| equal_fold(o, c)) {
                return Err(format!("{table} names the column {c} twice"));
            }
        }
        Ok(())
    }

    /// Why the spec can't be used, for people, without the "history: " Go's
    /// error starts with.
    pub fn check(&self) -> Result<(), String> {
        let s = self.clone().normal();
        if s.logs.is_empty() {
            return Err("bring the history: a table of rows, one per thing that happened".into());
        }
        if s.logs.len() > MAX_LOGS {
            return Err(format!("use at most {MAX_LOGS} lists"));
        }
        for (i, l) in s.logs.iter().enumerate() {
            let what = s.log_name(i as i64);
            s.check_who(&format!("the {what}"), i == 0, &l.who, &l.also)?;
            if l.when.trim().is_empty() {
                return Err(format!(
                    "say which column of the {what} says when it happened"
                ));
            }
        }
        if s.measures.is_empty() {
            return Err("pick at least one thing to count or add up".into());
        }
        let max_measures = MAX_MEASURES.max(MEASURES_PER_LOG * s.logs.len());
        if s.measures.len() > max_measures {
            return Err(format!(
                "pick at most {max_measures} things to count or add up"
            ));
        }
        for m in &s.measures {
            if idx(m.log, s.logs.len()).is_none() {
                return Err("a measure names a history that isn't there".into());
            }
            match m.agg.as_str() {
                COUNT => {}
                SUM | AVG | MAX | MIN => {
                    if m.column.trim().is_empty() {
                        return Err("say which column to add up".into());
                    }
                    if !m.from.is_empty() && equal_fold(m.from.trim(), m.column.trim()) {
                        return Err("pick two different dates to count the days between".into());
                    }
                }
                _ => {
                    return Err(
                        "a measure must count, add up, average, or take the highest or lowest"
                            .into(),
                    )
                }
            }
            check_cond(&m.r#where)?;
        }
        if s.keep.len() > MAX_KEEP {
            return Err(format!("keep at most {MAX_KEEP} details from the history"));
        }
        for k in &s.keep {
            if idx(k.log, s.logs.len()).is_none() || k.column.trim().is_empty() {
                return Err("a detail names a history or column that isn't there".into());
            }
        }
        if let Some(d) = &s.details {
            s.check_who("the details table", false, &d.who, &d.also)?;
            if d.columns.is_empty() {
                return Err(
                    "pick at least one column of the details table, or leave it out".into(),
                );
            }
            if d.columns.len() > MAX_DETAILS {
                return Err(format!(
                    "pick at most {MAX_DETAILS} columns of the details table"
                ));
            }
        }
        let q = &s.question;
        if idx(q.log, s.logs.len()).is_none() {
            return Err("the question names a history that isn't there".into());
        }
        match q.kind.as_str() {
            YES_NO | MANY => {}
            NUMBER => {
                if q.column.trim().is_empty() {
                    return Err("say which column the question adds up".into());
                }
            }
            _ => return Err("the question must be yes or no, a number, or a count".into()),
        }
        check_cond(&q.r#where)?;
        let l = &s.look;
        if l.recent < 7 || l.recent > 180 {
            return Err(format!(
                "the recent window is {} days; pick 7 to 180",
                l.recent
            ));
        }
        if l.longer <= l.recent || l.longer > 365 {
            return Err(format!(
                "the longer window is {} days; pick more than the recent {}, up to 365",
                l.longer, l.recent
            ));
        }
        if l.usual < 30 || l.usual > 730 {
            return Err(format!(
                "the usual window is {} days; pick 30 to 730",
                l.usual
            ));
        }
        q.check_window(MAX_AHEAD)?;
        if s.months < 0 || s.months > 120 {
            return Err("learn from up to 120 months back, or from all of it".into());
        }
        let who = s.who();
        let mut seen: HashSet<String> = who.iter().cloned().collect();
        let mut cols = s.columns();
        cols.push(AS_OF.to_owned());
        cols.push(s.answer_column());
        for c in cols {
            if who.contains(&c) {
                return Err(format!(
                    "{c} already says what each answer is about; leave it out of the clues and the details"
                ));
            }
            if !seen.insert(c.clone()) {
                return Err(format!(
                    "two columns would both be called {c}; give one of the measures another name"
                ));
            }
        }
        Ok(())
    }

    /// A cell as a condition compares it.
    fn norm(&self, v: &str) -> String {
        let v = go_lower(v.trim());
        if self.reads < PLAINLY {
            return v;
        }
        if let Some(yes) = yes_no(&v) {
            if v.len() > 1 || v == "1" || v == "0" {
                return if yes { "1" } else { "0" }.into();
            }
        }
        v
    }

    /// Go's `number` on a spec.
    fn number(&self, v: &str) -> f64 {
        let f = number(v);
        if self.reads >= PLAINLY && f.is_nan() {
            if let Some(yes) = yes_no(v) {
                return if yes { 1.0 } else { 0.0 };
            }
        }
        f
    }

    fn need(&self) -> i64 {
        self.look.longer + self.question.reach() + LEARN_DAYS
    }

    /// By index.
    fn trended_at(&self, i: i64) -> Option<usize> {
        self.measures
            .iter()
            .position(|m| m.log == i && (m.agg == COUNT || m.agg == SUM && m.from.is_empty()))
    }

    fn table_of(&self, i: i64, header: &[String], what: &str) -> Result<Table, String> {
        let n = self.who().len();
        let mut t = Table {
            at: vec![None; n],
            full: true,
        };
        for k in 0..n {
            let c = self.who_at(i, k);
            if c.is_empty() {
                t.full = false;
                continue;
            }
            t.at[k] = column_at(header, &c);
            if t.at[k].is_none() {
                return Err(format!("the {what} have no column {c}"));
            }
        }
        Ok(t)
    }
}

/// A cell as a number, 1,250.5 too; NaN when it isn't one.
fn number(s: &str) -> f64 {
    let s = s.trim().replace(',', "");
    if s.is_empty() {
        return f64::NAN;
    }
    go_parse_float(&s).unwrap_or(f64::NAN)
}

fn column_at(header: &[String], name: &str) -> Option<usize> {
    let name = name.trim();
    header.iter().position(|c| equal_fold(c.trim(), name))
}

fn cell(row: &[String], i: Option<usize>) -> &str {
    i.and_then(|i| row.get(i)).map_or("", |c| c.trim())
}

/// A number for a cell, rounded to cents; "" when unknown.
pub fn num(v: f64) -> String {
    if v.is_nan() {
        return String::new();
    }
    cents(v)
}

fn days_between(from: &str, to: &str) -> (f64, i64) {
    match (parse_day(from.trim()), parse_day(to.trim())) {
        (Some(a), Some(b)) => ((b - a) as f64, a.max(b)),
        _ => (f64::NAN, i64::MIN),
    }
}

/// One row of a log.
#[derive(Clone, Debug, Default)]
struct Event {
    day: i64,
    nums: Vec<f64>,
    known: Option<Vec<i64>>,
    ok: Vec<bool>,
    keep: Vec<String>,
}

type Events = Arc<Vec<Event>>;

/// One id's rows.
#[derive(Clone, Debug)]
struct Entity {
    who: Vec<String>,
    logs: Vec<Events>,
    first: i64,
    details: Vec<String>,
}

#[derive(Clone, Copy, Debug, PartialEq)]
struct NumAt {
    col: Option<usize>,
    from: Option<usize>,
}

#[derive(Clone, Debug)]
struct Resolved {
    col: Option<usize>,
    val: String,
    not: bool,
}

#[derive(Clone, Debug, Default)]
struct Slots {
    nums: Vec<NumAt>,
    conds: Vec<Resolved>,
    keeps: Vec<Option<usize>>,
}

#[derive(Clone, Copy, Debug)]
struct MeasureAt {
    num: Option<usize>,
    cond: Option<usize>,
}

const NO_MEASURE: MeasureAt = MeasureAt {
    num: None,
    cond: None,
};

#[derive(Clone, Debug, Default)]
struct Table {
    at: Vec<Option<usize>>,
    full: bool,
}

const KEY_SEP: &str = "\x1f";

impl Table {
    fn key_by(&self, value: impl Fn(usize) -> String) -> String {
        let mut key = String::new();
        let mut first = true;
        for (k, a) in self.at.iter().enumerate() {
            if a.is_none() {
                continue;
            }
            let v = value(k);
            if v.is_empty() {
                return String::new();
            }
            if !first {
                key.push_str(KEY_SEP);
            }
            key.push_str(&v);
            first = false;
        }
        key
    }

    fn key(&self, row: &[String]) -> String {
        self.key_by(|k| cell(row, self.at[k]).to_owned())
    }

    fn of(&self, who: &[String]) -> String {
        self.key_by(|k| who.get(k).cloned().unwrap_or_default())
    }

    fn who(&self, row: &[String]) -> Vec<String> {
        self.at.iter().map(|&a| cell(row, a).to_owned()).collect()
    }
}

/// Every id's rows, read as a spec says.
pub struct History {
    pub spec: Spec,
    ids: Vec<String>,
    ents: HashMap<String, Entity>,
    pub first: i64,
    pub last: i64,
    pub q_last: i64,
    pub rows: Vec<usize>,
    pub skipped: Vec<usize>,
    /// The day of each log's newest row read, `i64::MIN` for none.
    pub newest: Vec<i64>,
    pub detail_rows: usize,
    measures: Vec<MeasureAt>,
    question: MeasureAt,
    keep_at: Vec<(usize, usize)>,
    /// How each log names its ids, and the rows of those that name only
    /// some of the main log's columns, by the ones they name.
    tables: Vec<Table>,
    shared: Vec<Option<HashMap<String, Events>>>,
    /// The same for the details table, when there is one.
    details_table: Table,
    details_by: Option<HashMap<String, Vec<String>>>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Fix {
    pub kind: String,
    pub days: i64,
    pub dates: i64,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Findings {
    pub from: String,
    pub to: String,
    pub days: i64,
    pub entities: usize,
    pub rows: Vec<usize>,
    pub skipped: Vec<usize>,
    /// The date of each log's newest row, "" for none.
    pub newest: Vec<String>,
    pub detail_rows: usize,
    pub need_days: i64,
    pub ready_on: String,
    pub fixes: Vec<Fix>,
    pub problem: String,
}

/// The table a model learns from, and what to show of it.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Examples {
    /// The table itself, when it was asked for.
    pub table: Vec<u8>,
    pub rows: usize,
    pub dates: i64,
    pub step: i64,
    pub happened: f64,
    pub sample: Vec<Vec<String>>,
    pub leaks: Vec<String>,
}

/// The rows of `evs` before `day`.
fn before(evs: &[Event], day: i64) -> &[Event] {
    let i = evs.partition_point(|e| e.day < day);
    &evs[..i]
}

/// The rows of evs (all before day) in the last n days, added up as agg says;
/// with no row, 0 and false.
fn aggregate(evs: &[Event], day: i64, n: i64, agg: &str, at: MeasureAt) -> (f64, bool) {
    let mut count = 0usize;
    let mut sum = 0.0;
    let (mut hi, mut lo) = (f64::NEG_INFINITY, f64::INFINITY);
    for ev in evs.iter().rev() {
        if day - ev.day > n {
            break;
        }
        if let Some(c) = at.cond {
            if !ev.ok.get(c).copied().unwrap_or(false) {
                continue;
            }
        }
        if agg == COUNT {
            count += 1;
            continue;
        }
        let Some(j) = at.num else {
            continue;
        };
        if let Some(known) = &ev.known {
            if known.get(j).copied().unwrap_or(i64::MIN) >= day {
                continue;
            }
        }
        let v = ev.nums.get(j).copied().unwrap_or(f64::NAN);
        if v.is_nan() {
            continue;
        }
        count += 1;
        sum += v;
        hi = hi.max(v);
        lo = lo.min(v);
    }
    if agg == COUNT {
        return (count as f64, count > 0);
    }
    if count == 0 {
        return (0.0, false);
    }
    match agg {
        SUM => (sum, true),
        AVG => (sum / count as f64, true),
        MAX => (hi, true),
        _ => (lo, true),
    }
}

/// How many weekly dates a history of `days` days gives.
fn dates(days: i64, longer: i64, ahead: i64) -> i64 {
    let span = days - longer - ahead;
    if span <= 0 {
        return 0;
    }
    (span - 1) / 7 + 1
}

impl History {
    /// The logs (CSV, in the order of the spec's logs) and the details table,
    /// as of day `today`. The error is for people, without "history: ".
    pub fn read(
        spec: &Spec,
        logs: &[Vec<u8>],
        details: &[u8],
        today: i64,
    ) -> Result<History, String> {
        let s = spec.clone().normal();
        s.check()?;
        if logs.len() != s.logs.len() {
            return Err(format!(
                "bring every history: {} of {} came",
                logs.len(),
                s.logs.len()
            ));
        }
        let nl = s.logs.len();
        let mut headers = Vec::with_capacity(nl);
        let mut tables = Vec::with_capacity(nl);
        for (i, b) in logs.iter().enumerate() {
            let b = if s.reads >= PLAINLY {
                tidy::read(b, !s.logs[i].query.is_empty(), &[]).csv
            } else {
                b.clone()
            };
            let (header, rows) =
                read_csv(&b).map_err(|e| format!("the {}: {e}", s.log_name(i as i64)))?;
            headers.push(header);
            tables.push(rows);
        }
        let mut slots: Vec<Slots> = vec![Slots::default(); nl];
        let col = |i: usize, name: &str| -> Result<Option<usize>, String> {
            match column_at(&headers[i], name) {
                Some(at) => Ok(Some(at)),
                None => Err(format!(
                    "the {} have no column {}",
                    s.log_name(i as i64),
                    name.trim()
                )),
            }
        };
        let log_of = |i: i64| idx(i, nl).unwrap_or(0);
        let num = |slots: &mut [Slots], i: usize, name: &str, from: &str| {
            let mut at = NumAt {
                col: col(i, name)?,
                from: None,
            };
            if !from.is_empty() {
                at.from = col(i, from)?;
            }
            if let Some(j) = slots[i].nums.iter().position(|x| *x == at) {
                return Ok::<Option<usize>, String>(Some(j));
            }
            slots[i].nums.push(at);
            Ok(Some(slots[i].nums.len() - 1))
        };
        let cond = |slots: &mut [Slots], i: usize, c: &Option<Cond>| {
            let Some(c) = c else {
                return Ok::<Option<usize>, String>(None);
            };
            let at = col(i, &c.column)?;
            slots[i].conds.push(Resolved {
                col: at,
                val: s.norm(&c.value),
                not: c.not,
            });
            Ok(Some(slots[i].conds.len() - 1))
        };
        let mut measures = Vec::new();
        for m in &s.measures {
            let i = log_of(m.log);
            let mut at = NO_MEASURE;
            if m.agg != COUNT {
                at.num = num(&mut slots, i, &m.column, &m.from)?;
            }
            at.cond = cond(&mut slots, i, &m.r#where)?;
            measures.push(at);
        }
        let q = &s.question;
        let qi = log_of(q.log);
        let mut question = NO_MEASURE;
        if q.kind == NUMBER {
            question.num = num(&mut slots, qi, &q.column, "")?;
        }
        question.cond = cond(&mut slots, qi, &q.r#where)?;
        let mut keep_at = Vec::new();
        for k in &s.keep {
            let i = log_of(k.log);
            let at = col(i, &k.column)?;
            slots[i].keeps.push(at);
            keep_at.push((i, slots[i].keeps.len() - 1));
        }

        let mut h = History {
            spec: s.clone(),
            ids: Vec::new(),
            ents: HashMap::new(),
            first: i64::MAX,
            last: i64::MIN,
            q_last: i64::MIN,
            rows: vec![0; nl],
            skipped: vec![0; nl],
            newest: vec![i64::MIN; nl],
            detail_rows: 0,
            measures,
            question,
            keep_at,
            tables: Vec::new(),
            shared: Vec::new(),
            details_table: Table::default(),
            details_by: None,
        };
        let mut tbls: Vec<Table> = Vec::with_capacity(nl);
        let mut shared: Vec<Option<HashMap<String, Vec<Event>>>> = vec![None; nl];
        let mut ents: HashMap<String, (Vec<String>, Vec<Vec<Event>>)> = HashMap::new();
        for (i, l) in s.logs.iter().enumerate() {
            let tb = s.table_of(i as i64, &headers[i], &s.log_name(i as i64))?;
            if !tb.full {
                shared[i] = Some(HashMap::new());
            }
            let when = col(i, &l.when)?;
            let sl = &slots[i];
            for row in &tables[i] {
                let id = tb.key(row);
                let d = parse_day(cell(row, when));
                let Some(d) = d.filter(|&d| !id.is_empty() && d <= today) else {
                    h.skipped[i] += 1;
                    continue;
                };
                let mut ev = Event {
                    day: d,
                    ..Event::default()
                };
                if !sl.nums.is_empty() {
                    ev.nums = vec![0.0; sl.nums.len()];
                    for (j, c) in sl.nums.iter().enumerate() {
                        if c.from.is_none() {
                            ev.nums[j] = s.number(cell(row, c.col));
                            continue;
                        }
                        let known = ev.known.get_or_insert_with(|| vec![0; sl.nums.len()]);
                        let (v, k) = days_between(cell(row, c.from), cell(row, c.col));
                        ev.nums[j] = v;
                        known[j] = k;
                    }
                }
                ev.ok = sl
                    .conds
                    .iter()
                    .map(|c| (s.norm(cell(row, c.col)) == c.val) != c.not)
                    .collect();
                ev.keep = sl.keeps.iter().map(|&c| cell(row, c).to_owned()).collect();
                h.rows[i] += 1;
                h.newest[i] = h.newest[i].max(d);
                if let Some(by) = &mut shared[i] {
                    by.entry(id).or_default().push(ev);
                    continue;
                }
                let e = ents
                    .entry(id)
                    .or_insert_with(|| (tb.who(row), vec![Vec::new(); nl]));
                e.1[i].push(ev);
            }
            tbls.push(tb);
        }
        if h.rows[0] == 0 {
            return Err(format!(
                "no row of the {} could be read: each needs a {} and a date in {}",
                s.log_name(0),
                words(&s.who()),
                s.logs[0].when
            ));
        }
        let mut from = i64::MIN;
        if s.months > 0 {
            let mut last = i64::MIN;
            for (_, logs) in ents.values() {
                for evs in logs {
                    for ev in evs {
                        last = last.max(ev.day);
                    }
                }
            }
            for by in shared.iter().flatten() {
                for evs in by.values() {
                    for ev in evs {
                        last = last.max(ev.day);
                    }
                }
            }
            from = last - (s.months as f64 * MONTH_DAYS) as i64;
        }
        let (mut last, mut q_last) = (h.last, h.q_last);
        let mut in_order = |i: usize, mut evs: Vec<Event>| -> Vec<Event> {
            if from > i64::MIN {
                evs.retain(|ev| ev.day >= from);
            }
            evs.sort_by_key(|ev| ev.day);
            if let Some(ev) = evs.last() {
                last = last.max(ev.day);
                if i as i64 == q.log {
                    q_last = q_last.max(ev.day);
                }
            }
            evs
        };
        let read = std::mem::take(&mut shared);
        let mut shared: Vec<Option<HashMap<String, Events>>> = Vec::with_capacity(nl);
        for (i, by) in read.into_iter().enumerate() {
            shared.push(by.map(|by| {
                by.into_iter()
                    .map(|(k, evs)| (k, Arc::new(in_order(i, evs))))
                    .collect()
            }));
        }
        let empty: Events = Arc::new(Vec::new());
        for (id, (who, logs)) in ents {
            let mut any = false;
            let mut first = i64::MAX;
            let mut out: Vec<Events> = Vec::with_capacity(nl);
            for (i, evs) in logs.into_iter().enumerate() {
                if !tbls[i].full {
                    let got = shared[i]
                        .as_ref()
                        .and_then(|by| by.get(&tbls[i].of(&who)))
                        .cloned()
                        .unwrap_or_else(|| empty.clone());
                    out.push(got);
                    continue;
                }
                let evs = in_order(i, evs);
                if let Some(ev) = evs.first() {
                    any = true;
                    first = first.min(ev.day);
                    h.first = h.first.min(ev.day);
                }
                out.push(Arc::new(evs));
            }
            if !any {
                continue;
            }
            h.ids.push(id.clone());
            h.ents.insert(
                id,
                Entity {
                    who,
                    logs: out,
                    first,
                    details: Vec::new(),
                },
            );
        }
        h.last = last;
        h.q_last = q_last;
        if h.ids.is_empty() {
            return Err(format!("no row is left in the last {} months", s.months));
        }
        if h.q_last == i64::MIN {
            h.q_last = h.last;
        }
        h.ids.sort();
        if let Some(d) = s.details.as_ref().filter(|_| !details.is_empty()) {
            let b = if s.reads >= PLAINLY {
                tidy::read(details, !d.query.is_empty(), &[]).csv
            } else {
                details.to_vec()
            };
            let (header, rows) = read_csv(&b).map_err(|e| format!("the details: {e}"))?;
            let tb = s.table_of(-1, &header, "details")?;
            let mut known: HashSet<String> = HashSet::new();
            let mut by: HashMap<String, Vec<String>> = HashMap::new();
            if !tb.full {
                for e in h.ents.values() {
                    known.insert(tb.of(&e.who));
                }
            }
            let mut at = Vec::with_capacity(d.columns.len());
            for c in &d.columns {
                match column_at(&header, c) {
                    Some(i) => at.push(Some(i)),
                    None => return Err(format!("the details have no column {c}")),
                }
            }
            for row in &rows {
                let id = tb.key(row);
                if id.is_empty() || (tb.full && !h.ents.contains_key(&id)) {
                    continue;
                }
                let vals: Vec<String> = at.iter().map(|&c| cell(row, c).to_owned()).collect();
                if tb.full {
                    if let Some(e) = h.ents.get_mut(&id) {
                        e.details = vals;
                    }
                    h.detail_rows += 1;
                    continue;
                }
                if known.contains(&id) {
                    h.detail_rows += 1;
                }
                by.insert(id, vals);
            }
            if !tb.full {
                for e in h.ents.values_mut() {
                    e.details = by.get(&tb.of(&e.who)).cloned().unwrap_or_default();
                }
                h.details_by = Some(by);
                h.details_table = tb;
            }
        }
        h.tables = tbls;
        h.shared = shared;
        Ok(h)
    }

    fn never(&self) -> f64 {
        365.max(self.spec.look.usual) as f64
    }

    /// An id's numbers on day, then its kept details and details as text.
    fn describe(&self, e: &Entity, day: i64) -> (Vec<f64>, Vec<String>) {
        let s = &self.spec;
        let l = &s.look;
        let mut nums = Vec::with_capacity(2 * s.measures.len() + 3 * s.logs.len() + 1);
        let mut texts = Vec::new();
        let logs =
            |i: i64| -> &[Event] { idx(i, e.logs.len()).map_or(&[][..], |i| e.logs[i].as_slice()) };
        for (k, m) in s.measures.iter().enumerate() {
            let at = self.measures[k];
            let evs = before(logs(m.log), day);
            for n in [l.recent, l.longer] {
                let (mut v, any) = aggregate(evs, day, n, &m.agg, at);
                if !any && s.reads >= PLAINLY && m.agg != COUNT && m.agg != SUM {
                    v = f64::NAN;
                }
                nums.push(v);
            }
        }
        for i in 0..s.logs.len() as i64 {
            let Some(k) = s.trended_at(i) else {
                continue;
            };
            let m = &s.measures[k];
            let at = self.measures[k];
            let evs = before(logs(i), day);
            let (now, _) = aggregate(evs, day, l.longer, &m.agg, at);
            let (both, _) = aggregate(evs, day, 2 * l.longer, &m.agg, at);
            let then = both - now;
            let mut trend = 0.0;
            if then > 0.0 {
                trend = crate::forecast::go_max(
                    -100.0,
                    crate::forecast::go_min(300.0, (now - then) / then * 100.0),
                );
            } else if now > 0.0 && evs.first().is_some_and(|ev| ev.day < day - l.longer) {
                trend = 100.0;
            }
            nums.push(trend);
        }
        let never = self.never();
        for i in 0..s.logs.len() as i64 {
            let evs = before(logs(i), day);
            let (mut since, mut gap) = (never, never);
            if let Some(lastev) = evs.last() {
                let n = evs.len();
                since = crate::forecast::go_min((day - lastev.day) as f64, never);
                let j = evs.partition_point(|ev| ev.day < day - l.usual);
                let c = n - j;
                if c >= 2 && lastev.day > evs[j].day {
                    gap = (lastev.day - evs[j].day) as f64 / (c - 1) as f64;
                }
            }
            nums.push(since);
            nums.push(gap);
        }
        nums.push(crate::forecast::go_min((day - e.first) as f64, never));
        nums.extend(s.question.period_clues(day));
        for &(li, slot) in &self.keep_at {
            let evs = before(e.logs[li].as_slice(), day);
            let v = evs
                .iter()
                .rev()
                .find_map(|ev| ev.keep.get(slot).filter(|v| !v.is_empty()).cloned())
                .unwrap_or_default();
            texts.push(v);
        }
        if let Some(d) = &s.details {
            for j in 0..d.columns.len() {
                texts.push(e.details.get(j).cloned().unwrap_or_default());
            }
        }
        (nums, texts)
    }

    /// What happened to e in the days the question asks about as of `day`:
    /// 1 or 0 for yes or no, else the count or total.
    fn answer(&self, e: &Entity, day: i64) -> f64 {
        let q = &self.spec.question;
        let (from, to) = q.window(day);
        let evs = idx(q.log, e.logs.len()).map_or(&[][..], |i| e.logs[i].as_slice());
        let i = evs.partition_point(|ev| ev.day < from);
        let (mut count, mut sum) = (0usize, 0.0);
        for ev in &evs[i..] {
            if ev.day >= to {
                break;
            }
            if let Some(c) = self.question.cond {
                if !ev.ok.get(c).copied().unwrap_or(false) {
                    continue;
                }
            }
            count += 1;
            if let Some(j) = self.question.num {
                let v = ev.nums.get(j).copied().unwrap_or(f64::NAN);
                if !v.is_nan() {
                    sum += v;
                }
            }
        }
        match q.kind.as_str() {
            NUMBER => sum,
            MANY => count as f64,
            _ => {
                if (count > 0) != q.none {
                    1.0
                } else {
                    0.0
                }
            }
        }
    }

    /// The id with the values `who`, in the order of the spec's. One with no
    /// rows of its own still has the rows and details of the tables that name
    /// only some of its columns.
    fn entity(&self, who: &[String], day: i64) -> Entity {
        let mut vals: Vec<String> = who.iter().map(|v| v.trim().to_owned()).collect();
        vals.resize(self.spec.who().len(), String::new());
        if !vals.contains(&String::new()) {
            if let Some(e) = self.ents.get(&vals.join(KEY_SEP)) {
                return e.clone();
            }
        }
        let logs = self
            .tables
            .iter()
            .zip(&self.shared)
            .map(|(table, by)| {
                by.as_ref()
                    .and_then(|by| by.get(&table.of(&vals)))
                    .cloned()
                    .unwrap_or_default()
            })
            .collect();
        let details = self
            .details_by
            .as_ref()
            .and_then(|by| by.get(&self.details_table.of(&vals)))
            .cloned()
            .unwrap_or_default();
        Entity {
            who: vals,
            logs,
            first: day,
            details,
        }
    }

    /// An id as of `day`, for asking a model: each column the model reads by
    /// name, as text, and why, in a few words for people. `who` are the id's
    /// values, in the order of `Spec::who`. An id with no rows is described as
    /// one never seen.
    pub fn at(&self, day: i64, who: &[String]) -> (HashMap<String, String>, String) {
        let e = self.entity(who, day);
        let (nums, texts) = self.describe(&e, day);
        let cells = nums.into_iter().map(num).chain(texts);
        let mut fields: HashMap<String, String> =
            self.spec.columns().into_iter().zip(cells).collect();
        fields.extend(self.spec.who().into_iter().zip(e.who.iter().cloned()));
        fields.insert(AS_OF.to_owned(), daysoff::date(day));
        let why = self.why(&e, day);
        (fields, why)
    }

    /// The rows of log i of an id before `day`.
    fn seen<'a>(&self, e: &'a Entity, i: usize, day: i64) -> &'a [Event] {
        before(e.logs.get(i).map_or(&[][..], |evs| evs.as_slice()), day)
    }

    /// What an id's recent past shows: the rows the question is about (only
    /// those it counts, when it has a condition), then each other log, with
    /// the rows its counted measures keep.
    fn why(&self, e: &Entity, day: i64) -> String {
        let s = &self.spec;
        let q = &s.question;
        let asked = idx(q.log, s.logs.len());
        let main = asked.unwrap_or(0);
        let words = s.log_name(main as i64).replace('_', " ");
        let mut at = NO_MEASURE;
        let mut wher = String::new();
        if asked.is_some() {
            at.cond = self.question.cond;
            if let Some(c) = &q.r#where {
                wher = format!(" {}", cond_words(c));
            }
        }
        let evs = self.seen(e, main, day);
        let last = evs
            .iter()
            .rev()
            .find(|ev| at.cond.is_none_or(|c| ev.ok.get(c) == Some(&true)));
        let mut out = match last {
            _ if evs.is_empty() => format!("No {words} yet."),
            None => format!("No {words}{wher} yet."),
            Some(last) => {
                let l = &s.look;
                let (recent, _) = aggregate(evs, day, l.recent, COUNT, at);
                let (longer, _) = aggregate(evs, day, l.longer, COUNT, at);
                format!(
                    "{}{wher} in the last {} days and {} in the last {}; the last one {}.",
                    counted(recent, &words),
                    l.recent,
                    num(longer),
                    l.longer,
                    ago(day - last.day)
                )
            }
        };
        for i in (0..s.logs.len()).filter(|&i| i != main) {
            out.push(' ');
            out.push_str(&self.log_why(e, day, i));
        }
        out
    }

    /// What log i shows of an id: how many rows lately, how many of them each
    /// counted measure with a condition keeps, and the last one.
    fn log_why(&self, e: &Entity, day: i64, i: usize) -> String {
        let s = &self.spec;
        let words = s.log_name(i as i64).replace('_', " ");
        let evs = self.seen(e, i, day);
        let Some(last) = evs.last() else {
            return format!("No {words} yet.");
        };
        let recent = s.look.recent;
        let (rows, _) = aggregate(evs, day, recent, COUNT, NO_MEASURE);
        let mut out = format!("{} in the last {recent} days", counted(rows, &words));
        if rows > 0.0 {
            let mut kept = Vec::new();
            for (m, &at) in s.measures.iter().zip(&self.measures) {
                let Some(c) = m.r#where.as_ref().filter(|_| m.log == i as i64) else {
                    continue;
                };
                if m.agg == COUNT {
                    let (n, _) = aggregate(evs, day, recent, COUNT, at);
                    kept.push(format!("{} {}", num(n), cond_words(c)));
                }
            }
            if !kept.is_empty() {
                out.push_str(&format!(" ({})", kept.join(", ")));
            }
        }
        out.push_str(&format!(", the last one {}.", ago(day - last.day)));
        out
    }

    /// What the history shows as of day `today`.
    pub fn find(&self, today: i64) -> Findings {
        let s = &self.spec;
        let end = (self.q_last + 1).min(today + 1);
        let mut f = Findings {
            from: daysoff::date(self.first),
            to: daysoff::date(self.last),
            days: end - self.first,
            entities: self.ids.len(),
            rows: self.rows.clone(),
            skipped: self.skipped.clone(),
            newest: self
                .newest
                .iter()
                .map(|&d| {
                    if d == i64::MIN {
                        String::new()
                    } else {
                        daysoff::date(d)
                    }
                })
                .collect(),
            detail_rows: self.detail_rows,
            need_days: s.need(),
            ..Findings::default()
        };
        let ahead = s.question.reach();
        if f.days < f.need_days {
            f.problem = format!(
                "The history covers {} days, from {} to {}. Looking back {} days and then {} days ahead needs {} days, and two more weeks of dates to learn from: {} days in all.",
                f.days,
                f.from,
                f.to,
                s.look.longer,
                ahead,
                s.look.longer + ahead,
                f.need_days
            );
            f.ready_on = daysoff::date(self.first + f.need_days);
            let mut l = f.days - ahead - LEARN_DAYS;
            if l > s.look.recent && l >= 14 {
                l = l / 7 * 7;
                if l > s.look.recent {
                    f.fixes.push(Fix {
                        kind: "longer".into(),
                        days: l,
                        dates: dates(f.days, l, ahead),
                    });
                }
            }
            let a = f.days - s.look.longer - LEARN_DAYS;
            if a >= 1 && s.question.period.is_empty() {
                f.fixes.push(Fix {
                    kind: "ahead".into(),
                    days: a,
                    dates: dates(f.days, s.look.longer, a),
                });
            }
        } else if self.ids.len() < MIN_ENTITIES {
            f.problem = format!(
                "The history names {} different ids; teaching needs at least {MIN_ENTITIES} to learn from.",
                self.ids.len()
            );
        }
        f
    }

    /// The table a model learns from. The error is for people, without
    /// "history: ".
    pub fn examples(&self, today: i64) -> Result<Examples, String> {
        self.make_examples(today, true)
    }

    /// The examples without their table, to show them or to tell whether
    /// they can be made.
    pub fn peek_examples(&self, today: i64) -> Result<Examples, String> {
        self.make_examples(today, false)
    }

    /// Every step days (a week, or more for large histories) from when
    /// the longer window fits, each id seen by then as on that day, and
    /// what happened in the days the question asks about. Dates whose answer
    /// would reach past the last row, or past today, are left out: what
    /// happens then isn't known yet.
    fn make_examples(&self, today: i64, keep: bool) -> Result<Examples, String> {
        let s = &self.spec;
        // The first day not known yet, and the first date asked too late to
        // have its answer known.
        let known = (self.q_last + 1).min(today + 1);
        let start = self.first + s.look.longer;
        let end = s.question.known_before(known, self.first);
        if end - start < 1 {
            return Err(format!(
                "too little history to learn from: it needs {} days",
                s.need()
            ));
        }
        let n_ids = self.ids.len() as i64;
        let mut step = 7;
        while (end - start + step - 1) / step * n_ids > MAX_EXAMPLES && step < 91 {
            step += 7;
        }
        let est = (end - start + step - 1) / step * n_ids;
        let stride = (est / 50_000).max(1) as usize;
        let cols = s.columns();
        let mut header = s.who();
        header.push(AS_OF.to_owned());
        header.extend(cols.iter().cloned());
        header.push(s.answer_column());
        let mut table = Csv::default();
        if keep {
            table.write(&header);
        }
        let mut show: HashMap<String, Vec<Vec<String>>> = HashMap::new();
        for k in 0..4 {
            if let Some(id) = self.ids.get(k * self.ids.len() / 4) {
                show.insert(id.clone(), Vec::new());
            }
        }
        let mut ex = Examples {
            step,
            ..Examples::default()
        };
        let yes_no = s.question.kind == YES_NO;
        let mut happened = 0usize;
        let mut leak_x: Vec<Vec<f64>> = Vec::new();
        let mut leak_y: Vec<bool> = Vec::new();
        let mut n_nums = 0;
        let mut day = start;
        while day < end {
            ex.dates += 1;
            for id in &self.ids {
                let Some(e) = self.ents.get(id) else {
                    continue;
                };
                if e.first >= day {
                    continue;
                }
                let (mut nums, texts) = self.describe(e, day);
                n_nums = nums.len();
                let a = self.answer(e, day);
                if a > 0.0 {
                    happened += 1;
                }
                let word = if a > 0.0 { "yes" } else { "no" };
                if keep {
                    for v in &e.who {
                        table.cell(v);
                    }
                    table.cell(&daysoff::date(day));
                    for &v in &nums {
                        if v.is_nan() {
                            table.cell("");
                        } else {
                            table.number(v);
                        }
                    }
                    for v in &texts {
                        table.cell(v);
                    }
                    if yes_no {
                        table.cell(word);
                    } else {
                        table.number(a);
                    }
                    table.end();
                }
                if let Some(rs) = show.get_mut(id) {
                    let mut row: Vec<String> = e.who.clone();
                    row.push(daysoff::date(day));
                    row.extend(nums.iter().map(|&v| num(v)));
                    row.extend(texts.iter().cloned());
                    row.push(if yes_no { word.to_owned() } else { num(a) });
                    rs.push(row);
                }
                if yes_no && ex.rows.is_multiple_of(stride) {
                    for v in nums.iter_mut() {
                        if v.is_nan() {
                            *v = f64::NEG_INFINITY;
                        }
                    }
                    leak_x.push(nums);
                    leak_y.push(a > 0.0);
                }
                ex.rows += 1;
            }
            day += step;
        }
        if ex.rows < MIN_EXAMPLES {
            return Err(format!(
                "only {} examples could be made; teaching needs at least {MIN_EXAMPLES}: more ids or a longer history",
                ex.rows
            ));
        }
        if yes_no && happened == 0 {
            return Err("the answer is no for every example, so there is nothing to tell apart; check the question and the dates".into());
        }
        if yes_no && happened == ex.rows {
            return Err("the answer is yes for every example, so there is nothing to tell apart; try a shorter time ahead or a narrower question".into());
        }
        if !yes_no && happened < MIN_HAPPENED {
            return Err(format!(
                "something happened in only {happened} examples; teaching needs at least {MIN_HAPPENED}"
            ));
        }
        ex.table = table.into_bytes();
        ex.happened = happened as f64 / ex.rows as f64;
        ex.sample = vec![header];
        let mut ids: Vec<&String> = show.keys().collect();
        ids.sort();
        for id in ids {
            let rs = &show[id];
            let Some(last) = rs.last() else {
                continue;
            };
            ex.sample.push(last.clone());
            if rs.len() > 8 {
                ex.sample.push(rs[rs.len() - 9].clone());
            }
        }
        for (j, c) in cols.iter().enumerate().take(n_nums) {
            if leaks(&leak_x, &leak_y, j) {
                ex.leaks.push(c.clone());
            }
        }
        Ok(ex)
    }
}

/// N rows of words: "1 visit", "3 visits".
fn counted(n: f64, words: &str) -> String {
    if n == 1.0 {
        return format!("1 {}", one(words));
    }
    format!("{} {words}", num(n))
}

/// "where outcome is no order".
fn cond_words(c: &Cond) -> String {
    let is = if c.not { "is not" } else { "is" };
    format!("where {} {is} {}", c.column, c.value)
}

fn ago(days: i64) -> String {
    match days {
        0 => "today".into(),
        1 => "1 day ago".into(),
        n => format!("{n} days ago"),
    }
}

impl Findings {
    /// The findings with a model, with what the last examples were; None
    /// before any were made.
    pub fn to_json(&self, ex: Option<&Examples>) -> Value {
        let mut m = serde_json::Map::new();
        let mut set = |k: &str, v: Value| m.insert(k.to_owned(), v);
        set("From", self.from.as_str().into());
        set("To", self.to.as_str().into());
        set("Days", self.days.into());
        set("Entities", self.entities.into());
        set("Rows", self.rows.clone().into());
        set("Skipped", self.skipped.clone().into());
        if self.newest.len() > 1 {
            set("Newest", self.newest.clone().into());
        }
        if self.detail_rows > 0 {
            set("DetailRows", self.detail_rows.into());
        }
        set("NeedDays", self.need_days.into());
        if !self.ready_on.is_empty() {
            set("ReadyOn", self.ready_on.as_str().into());
        }
        if !self.fixes.is_empty() {
            let fixes = self.fixes.iter();
            let fixes = fixes.map(|x| json!({"kind": x.kind, "days": x.days, "dates": x.dates}));
            set("Fixes", fixes.collect());
        }
        set("Problem", self.problem.as_str().into());
        if let Some(ex) = ex {
            set("examples", ex.rows.into());
            set("dates", ex.dates.into());
            set("step", ex.step.into());
            if ex.happened != 0.0 {
                set("happened", float_json(ex.happened));
            }
            if !ex.leaks.is_empty() {
                set("leaks", ex.leaks.clone().into());
            }
        }
        Value::Object(m)
    }
}

/// Whether column j alone gives the answer almost always.
fn leaks(xs: &[Vec<f64>], ys: &[bool], j: usize) -> bool {
    if xs
        .first()
        .is_none_or(|x| x.get(j).is_none_or(|v| v.is_nan()))
    {
        return false;
    }
    let col: Vec<f64> = xs
        .iter()
        .map(|x| x.get(j).copied().unwrap_or(f64::NAN))
        .collect();
    table::cut(&col, ys)
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::panic)]
mod tests {
    use super::*;
    use crate::history::{Log, Measure, Question};

    #[test]
    fn capital_as_expected() {
        assert_eq!(capital("the x"), "The x");
        assert_eq!(capital(""), "");
        assert_eq!(capital("é"), "\u{fffd}\u{fffd}");
        assert_eq!(num(f64::NAN), "");
        assert_eq!(num(1.005), "1");
        assert_eq!(num(-0.001), "-0");
        assert_eq!(num(2.5), "2.5");
        assert_eq!(words(&["a".into(), "b".into(), "c".into()]), "a, b and c");
    }

    /// A spec of invoices by day, asked `question`.
    fn invoices(question: Question) -> Spec {
        Spec {
            logs: vec![Log {
                name: "invoices".into(),
                who: "who".into(),
                when: "day".into(),
                ..Log::default()
            }],
            measures: vec![Measure {
                agg: COUNT.into(),
                ..Measure::default()
            }],
            question,
            ..Spec::default()
        }
        .normal()
    }

    fn asked(kind: &str, period: &str, count: i64) -> Question {
        Question {
            kind: kind.into(),
            period: period.into(),
            count,
            ..Question::default()
        }
    }

    fn day(s: &str) -> i64 {
        daysoff::parse_day(s).unwrap()
    }

    #[test]
    fn answers_for_calendar_periods() {
        let log = "who,day,amount\na,2026-01-05,10\na,2026-01-31,1\na,2026-02-01,7\na,2026-02-28,2\na,2026-03-01,100\n";
        let amount = |count: i64, rest: bool| Question {
            column: "amount".into(),
            rest,
            ..asked(NUMBER, "month", count)
        };
        // Asked on 20 January.
        let on = day("2026-01-20");
        for (count, rest, column, want) in [
            // All of February, not 1 March.
            (0, false, "amount_next_month", 9.0),
            (2, false, "amount_next_2_months", 109.0),
            // 31 January only.
            (0, true, "amount_rest_of_month", 1.0),
        ] {
            let s = invoices(amount(count, rest));
            s.check().unwrap();
            assert_eq!(s.answer_column(), column);
            assert_eq!(Spec::of(&s.to_json()), s);
            let h = History::read(&s, &[log.into()], b"", day("2026-07-01")).unwrap();
            assert_eq!(h.answer(&h.ents["a"], on), want, "{column}");
        }
        let s = invoices(amount(0, false));
        assert!(s
            .columns()
            .join(",")
            .contains("days_until_next_month,next_month_days"));
        let h = History::read(&s, &[log.into()], b"", day("2026-07-01")).unwrap();
        let (clues, _) = h.at(on, &["a".into()]);
        assert_eq!(clues["days_until_next_month"], "12");
        assert_eq!(clues["next_month_days"], "28");
    }

    #[test]
    fn says_what_is_wrong_with_a_period() {
        let month = |count, skip, rest| Question {
            skip,
            rest,
            ..asked(YES_NO, "month", count)
        };
        for (q, want) in [
            (asked(YES_NO, "fortnight", 0), "half year"),
            (month(20, 5, false), "at most 24"),
            (month(1, i64::MAX, false), "at most 24"),
            (month(0, 1, true), "can't skip"),
            (asked(YES_NO, "", 2), "pick a calendar period"),
        ] {
            let why = invoices(q.clone()).check().unwrap_err();
            assert!(why.contains(want), "{q:?}: {why}");
        }
        let s = invoices(Question {
            rest: true,
            ..asked(YES_NO, "quarter", 2)
        });
        s.check().unwrap();
        assert_eq!(s.answer_column(), "invoice_rest_of_quarter_and_1_more");
    }

    /// A date is an example only once its whole calendar window has passed.
    #[test]
    fn examples_end_when_their_period_is_known() {
        let (start, days) = (day("2025-01-01"), 500);
        let mut log = "who,day,amount\n".to_owned();
        for d in (start..start + days).step_by(3) {
            for (k, who) in ('a'..='j').enumerate() {
                if (d / 3 + k as i64) % 4 != 0 {
                    log.push_str(&format!("{who},{},5\n", daysoff::date(d)));
                }
            }
        }
        let s = invoices(asked(MANY, "quarter", 0));
        let end = start + days;
        let h = History::read(&s, &[log.into_bytes()], b"", end).unwrap();
        let table = String::from_utf8(h.examples(end).unwrap().table).unwrap();
        let dates = table.lines().skip(1).filter_map(|l| l.split(',').nth(1));
        let last = day(dates.max().unwrap());
        assert!(s.question.window(last).1 <= h.q_last + 1);
        // A week later it would have been whole too.
        assert!(s.question.window(last + 7).1 > h.q_last + 1);
        // More days ahead can't mend a history too short for a period.
        let few = h.find(start + 100);
        assert!(!few.problem.is_empty());
        assert!(few.fixes.iter().all(|f| f.kind != "ahead"));
    }
}
