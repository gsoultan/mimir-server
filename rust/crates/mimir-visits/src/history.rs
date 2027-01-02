// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! What a model from a history is taught by, as the API shows it: Go's
//! `history.Spec` as kept on the forecast row, its defaults (`Normal`), the id
//! columns (`Who`, `WhoAt`), the columns it makes (`Columns`, `AnswerColumn`)
//! and the columns each table is read for.

use std::collections::HashMap;

use mimir_data::schema::{self, Column};
use serde_json::{Map, Value};

/// Where one table of a history comes from when it isn't the request's own
/// upload or connection: a saved connection its query runs on (a database,
/// an app's web API, or storage, where the query is a file's path), or saved
/// data, whose rows are read as they are. Empty for a spec made before tables
/// had places of their own, which reads them as it always did.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Place {
    pub connection_id: String,
    pub dataset_id: String,
}

impl Place {
    pub fn is_empty(&self) -> bool {
        self.connection_id.is_empty() && self.dataset_id.is_empty()
    }

    fn of(v: &Value) -> Place {
        Place {
            connection_id: s(v, "connection_id"),
            dataset_id: s(v, "dataset_id"),
        }
    }

    fn put(&self, d: &mut Doc) {
        if self.is_empty() {
            return;
        }
        let mut p = Doc::default();
        p.some("connection_id", &self.connection_id);
        p.some("dataset_id", &self.dataset_id);
        d.set("from", Value::Object(p.0));
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Log {
    pub name: String,
    pub who: String,
    pub also: Vec<String>,
    pub when: String,
    pub query: String,
    pub from: Place,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Cond {
    pub column: String,
    pub value: String,
    pub not: bool,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Measure {
    pub log: i64,
    pub agg: String,
    pub column: String,
    pub from: String,
    pub r#where: Option<Cond>,
    pub name: String,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Keep {
    pub log: i64,
    pub column: String,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Details {
    pub who: String,
    pub also: Vec<String>,
    pub columns: Vec<String>,
    pub query: String,
    pub from: Place,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Question {
    pub kind: String,
    pub log: i64,
    pub column: String,
    pub r#where: Option<Cond>,
    pub none: bool,
    pub ahead: i64,
    pub name: String,
    /// A calendar period to answer for instead of the `ahead` days: "day",
    /// "week", "month", "quarter", "semester" or "year" (see
    /// [`window`](Question::window)).
    pub period: String,
    /// How many of them, 1 when 0.
    pub count: i64,
    /// How many to pass over first.
    pub skip: i64,
    /// Whether to answer for the rest of the one a date is in.
    pub rest: bool,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Look {
    pub recent: i64,
    pub longer: i64,
    pub usual: i64,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Spec {
    pub logs: Vec<Log>,
    pub measures: Vec<Measure>,
    pub keep: Vec<Keep>,
    pub details: Option<Details>,
    pub question: Question,
    pub look: Look,
    /// Only the last that many months of rows; 0 all.
    pub months: i64,
    /// `Plainly` (1) for tables put in plain form first.
    pub reads: i64,
}

// The kinds of question and of measure.
const YES_NO: &str = "yes_no";
const NUMBER: &str = "number";
const MANY: &str = "count";
const COUNT: &str = "count";
const SUM: &str = "sum";

fn s(v: &Value, k: &str) -> String {
    v[k].as_str().unwrap_or("").to_owned()
}

fn n(v: &Value, k: &str) -> i64 {
    v[k].as_i64().unwrap_or(0)
}

fn strs(v: &Value) -> Vec<String> {
    v.as_array()
        .map(|a| {
            a.iter()
                .filter_map(|x| x.as_str().map(str::to_owned))
                .collect()
        })
        .unwrap_or_default()
}

fn cond(v: &Value) -> Option<Cond> {
    v.is_object().then(|| Cond {
        column: s(v, "column"),
        value: s(v, "value"),
        not: v["not"].as_bool().unwrap_or(false),
    })
}

fn each<T>(v: &Value, f: impl Fn(&Value) -> T) -> Vec<T> {
    v.as_array()
        .map(|a| a.iter().map(f).collect())
        .unwrap_or_default()
}

/// A JSON object written as Go writes a struct, its empty fields left
/// out where the struct says so.
#[derive(Default)]
struct Doc(Map<String, Value>);

impl Doc {
    fn set(&mut self, k: &str, v: impl Into<Value>) {
        self.0.insert(k.to_owned(), v.into());
    }

    fn some(&mut self, k: &str, v: &str) {
        if !v.is_empty() {
            self.set(k, v);
        }
    }

    fn yes(&mut self, k: &str, v: bool) {
        if v {
            self.set(k, true);
        }
    }

    fn also(&mut self, v: &[String]) {
        if !v.is_empty() {
            self.set("also", v.to_vec());
        }
    }

    fn cond(&mut self, k: &str, c: &Option<Cond>) {
        if let Some(c) = c {
            let mut d = Doc::default();
            d.set("column", c.column.as_str());
            d.set("value", c.value.as_str());
            d.yes("not", c.not);
            self.set(k, Value::Object(d.0));
        }
    }
}

fn list<T>(v: &[T], f: impl Fn(&T) -> Value) -> Value {
    v.iter().map(f).collect()
}

impl Log {
    fn to_json(&self) -> Value {
        let mut d = Doc::default();
        d.set("name", self.name.as_str());
        d.set("who", self.who.as_str());
        d.also(&self.also);
        d.set("when", self.when.as_str());
        d.some("query", &self.query);
        self.from.put(&mut d);
        Value::Object(d.0)
    }
}

impl Measure {
    fn to_json(&self) -> Value {
        let mut d = Doc::default();
        d.set("log", self.log);
        d.set("agg", self.agg.as_str());
        d.some("column", &self.column);
        d.some("from", &self.from);
        d.cond("where", &self.r#where);
        d.some("name", &self.name);
        Value::Object(d.0)
    }
}

impl Keep {
    fn to_json(&self) -> Value {
        let mut d = Doc::default();
        d.set("log", self.log);
        d.set("column", self.column.as_str());
        Value::Object(d.0)
    }
}

impl Details {
    fn to_json(&self) -> Value {
        let mut d = Doc::default();
        d.set("who", self.who.as_str());
        d.also(&self.also);
        d.set("columns", self.columns.clone());
        d.some("query", &self.query);
        self.from.put(&mut d);
        Value::Object(d.0)
    }
}

impl Spec {
    /// The spec kept as JSON, with its defaults.
    pub fn of(v: &Value) -> Spec {
        let d = &v["details"];
        let q = &v["question"];
        Spec {
            logs: each(&v["logs"], |l| Log {
                name: s(l, "name"),
                who: s(l, "who"),
                also: strs(&l["also"]),
                when: s(l, "when"),
                query: s(l, "query"),
                from: Place::of(&l["from"]),
            }),
            measures: each(&v["measures"], |m| Measure {
                log: n(m, "log"),
                agg: s(m, "agg"),
                column: s(m, "column"),
                from: s(m, "from"),
                r#where: cond(&m["where"]),
                name: s(m, "name"),
            }),
            keep: each(&v["keep"], |k| Keep {
                log: n(k, "log"),
                column: s(k, "column"),
            }),
            details: d.is_object().then(|| Details {
                who: s(d, "who"),
                also: strs(&d["also"]),
                columns: strs(&d["columns"]),
                query: s(d, "query"),
                from: Place::of(&d["from"]),
            }),
            question: Question {
                kind: s(q, "kind"),
                log: n(q, "log"),
                column: s(q, "column"),
                r#where: cond(&q["where"]),
                none: q["none"].as_bool().unwrap_or(false),
                ahead: n(q, "ahead"),
                name: s(q, "name"),
                period: s(q, "period"),
                count: n(q, "count"),
                skip: n(q, "skip"),
                rest: q["rest"].as_bool().unwrap_or(false),
            },
            look: Look {
                recent: n(&v["look"], "recent"),
                longer: n(&v["look"], "longer"),
                usual: n(&v["look"], "usual"),
            },
            months: n(v, "months"),
            reads: n(v, "reads"),
        }
        .normal()
    }

    /// The spec in JSON.
    pub fn to_json(&self) -> Value {
        let q = &self.question;
        let mut question = Doc::default();
        question.set("kind", q.kind.as_str());
        question.set("log", q.log);
        question.some("column", &q.column);
        question.cond("where", &q.r#where);
        question.yes("none", q.none);
        question.set("ahead", q.ahead);
        question.some("period", &q.period);
        for (k, v) in [("count", q.count), ("skip", q.skip)] {
            if v != 0 {
                question.set(k, v);
            }
        }
        question.yes("rest", q.rest);
        question.some("name", &q.name);
        let mut look = Doc::default();
        look.set("recent", self.look.recent);
        look.set("longer", self.look.longer);
        look.set("usual", self.look.usual);
        let mut d = Doc::default();
        d.set("logs", list(&self.logs, Log::to_json));
        d.set("measures", list(&self.measures, Measure::to_json));
        if !self.keep.is_empty() {
            d.set("keep", list(&self.keep, Keep::to_json));
        }
        if let Some(details) = &self.details {
            d.set("details", details.to_json());
        }
        d.set("question", Value::Object(question.0));
        d.set("look", Value::Object(look.0));
        if self.months != 0 {
            d.set("months", self.months);
        }
        if self.reads != 0 {
            d.set("reads", self.reads);
        }
        Value::Object(d.0)
    }

    /// The columns of the examples as a table is told them: written plainly,
    /// or none for a spec made before that was kept.
    pub fn known(&self) -> Vec<Column> {
        match self.logs.first() {
            Some(l) if self.reads != 0 => vec![Column {
                name: l.who.clone(),
                reads: "usual".into(),
                ..Column::default()
            }],
            _ => Vec::new(),
        }
    }

    /// The examples' columns that say which row is which, not what is likely:
    /// the ids and the date they are described on. A model must not learn from
    /// them.
    pub fn kinds(&self) -> HashMap<String, String> {
        self.who()
            .into_iter()
            .chain([crate::records::AS_OF.to_owned()])
            .map(|c| (c, schema::ID.to_owned()))
            .collect()
    }

    /// Looking back 30, 90 and 365 days, answering for the next 30, unless
    /// said otherwise.
    pub fn normal(mut self) -> Spec {
        let or = |v: i64, d: i64| if v == 0 { d } else { v };
        self.look.recent = or(self.look.recent, 30);
        self.look.longer = or(self.look.longer, 90);
        self.look.usual = or(self.look.usual, 365);
        self.question.ahead = or(self.question.ahead, 30);
        self
    }

    /// The main log's id columns.
    pub fn who(&self) -> Vec<String> {
        self.logs
            .first()
            .map(|l| who_columns(&l.who, &l.also))
            .unwrap_or_default()
    }

    /// The column of log i (-1 the details table) holding the k-th of `who`,
    /// "" when it has none.
    pub fn who_at(&self, i: i64, k: usize) -> String {
        let cols = if i >= 0 {
            usize::try_from(i)
                .ok()
                .and_then(|i| self.logs.get(i))
                .map(|l| who_columns(&l.who, &l.also))
                .unwrap_or_default()
        } else {
            self.details
                .as_ref()
                .map(|d| who_columns(&d.who, &d.also))
                .unwrap_or_default()
        };
        cols.get(k).cloned().unwrap_or_default()
    }

    pub fn log_name(&self, i: i64) -> String {
        if let Some(l) = usize::try_from(i).ok().and_then(|i| self.logs.get(i)) {
            if !l.name.trim().is_empty() {
                return slug(&l.name);
            }
        }
        if i == 0 {
            "rows".into()
        } else {
            format!("rows_{}", i + 1)
        }
    }

    fn base(&self, m: &Measure) -> String {
        if !m.name.trim().is_empty() {
            return slug(&m.name);
        }
        let mut col = slug(&m.column);
        if !m.from.is_empty() {
            col = format!("days_{}_to_{col}", slug(&m.from));
        }
        let mut b = match m.agg.as_str() {
            COUNT => self.log_name(m.log),
            SUM => col,
            agg => format!("{agg}_{col}"),
        };
        if let Some(w) = &m.r#where {
            let mut v = slug(&w.value);
            if w.not {
                v = format!("not_{v}");
            }
            b = format!("{b}_{v}");
        }
        b
    }

    fn trended(&self, i: i64) -> Option<&Measure> {
        self.measures
            .iter()
            .find(|m| m.log == i && (m.agg == COUNT || m.agg == SUM && m.from.is_empty()))
    }

    /// The columns an id is described by, in order.
    pub fn columns(&self) -> Vec<String> {
        let s = self.clone().normal();
        let l = &s.look;
        let mut cols = Vec::new();
        for m in &s.measures {
            let b = s.base(m);
            cols.push(format!("{b}_last_{}d", l.recent));
            cols.push(format!("{b}_last_{}d", l.longer));
        }
        for i in 0..s.logs.len() as i64 {
            if let Some(m) = s.trended(i) {
                cols.push(format!("{}_trend_{}d", s.base(m), l.longer));
            }
        }
        for i in 0..s.logs.len() as i64 {
            let r = one(&s.log_name(i));
            cols.push(format!("days_since_last_{r}"));
            cols.push(format!("avg_days_between_{r}"));
        }
        cols.push(format!("days_since_first_{}", one(&s.log_name(0))));
        cols.extend(s.question.period_columns());
        for k in &s.keep {
            cols.push(slug(&k.column));
        }
        if let Some(d) = &s.details {
            for c in &d.columns {
                cols.push(slug(c));
            }
        }
        cols
    }

    /// Which list each of [`columns`](Spec::columns) comes from, in the
    /// same order: its place among the logs, -1 the details, -2 none (the
    /// calendar).
    pub fn column_lists(&self) -> Vec<i64> {
        let s = self.clone().normal();
        let mut out = Vec::new();
        for m in &s.measures {
            out.extend([m.log, m.log]);
        }
        for i in 0..s.logs.len() as i64 {
            if s.trended(i).is_some() {
                out.push(i);
            }
        }
        for i in 0..s.logs.len() as i64 {
            out.extend([i, i]);
        }
        out.push(0);
        out.extend(s.question.period_columns().iter().map(|_| -2));
        out.extend(s.keep.iter().map(|k| k.log));
        if let Some(d) = &s.details {
            out.extend(d.columns.iter().map(|_| -1));
        }
        out
    }

    pub fn answer_column(&self) -> String {
        let s = self.clone().normal();
        let q = &s.question;
        if !q.name.trim().is_empty() {
            return slug(&q.name);
        }
        let mut b = match q.kind.as_str() {
            NUMBER => slug(&q.column),
            MANY => s.log_name(q.log),
            _ => one(&s.log_name(q.log)),
        };
        if let Some(w) = &q.r#where {
            let mut v = slug(&w.value);
            if w.not {
                v = format!("not_{v}");
            }
            b = format!("{b}_{v}");
        }
        if q.kind == YES_NO && q.none {
            b = format!("no_{b}");
        }
        match q.span() {
            Some(span) => format!("{b}_{span}"),
            None => format!("{b}_next_{}d", q.ahead),
        }
    }

    /// internal/api's `historyColumns`: the columns the spec reads from
    /// log i, or from the details table when i is -1.
    pub fn read_columns(&self, i: i64) -> Vec<String> {
        let mut out: Vec<String> = Vec::new();
        let mut add = |names: &[&str]| {
            for n in names {
                if !n.is_empty() && !out.iter().any(|o| o == n) {
                    out.push((*n).to_owned());
                }
            }
        };
        for k in 0..self.who().len() {
            add(&[&self.who_at(i, k)]);
        }
        if i < 0 {
            if let Some(d) = &self.details {
                let cols: Vec<&str> = d.columns.iter().map(String::as_str).collect();
                add(&cols);
            }
            return out;
        }
        if let Some(l) = usize::try_from(i).ok().and_then(|i| self.logs.get(i)) {
            add(&[&l.when]);
        }
        for m in &self.measures {
            if m.log == i {
                add(&[&m.column, &m.from]);
                if let Some(c) = &m.r#where {
                    add(&[&c.column]);
                }
            }
        }
        for k in &self.keep {
            if k.log == i {
                add(&[&k.column]);
            }
        }
        let q = &self.question;
        if q.log == i {
            add(&[&q.column]);
            if let Some(c) = &q.r#where {
                add(&[&c.column]);
            }
        }
        out
    }
}

/// Who and also, each trimmed.
pub fn who_columns(who: &str, also: &[String]) -> Vec<String> {
    std::iter::once(who)
        .chain(also.iter().map(String::as_str))
        .map(|c| c.trim().to_owned())
        .collect()
}

/// Lower case, runs of anything but a-z and 0-9 as one _, none at the ends;
/// "rows" when nothing is left.
pub fn slug(s: &str) -> String {
    let mut out = String::new();
    let mut gap = false;
    for c in s.trim().to_lowercase().chars() {
        if c.is_ascii_lowercase() || c.is_ascii_digit() {
            if gap && !out.is_empty() {
                out.push('_');
            }
            gap = false;
            out.push(c);
        } else {
            gap = true;
        }
    }
    if out.is_empty() {
        "rows".into()
    } else {
        out
    }
}

/// The singular of a plural name, roughly.
pub(crate) fn one(s: &str) -> String {
    let n = s.len();
    if s.ends_with("ies") && n > 4 {
        return format!("{}y", s.get(..n - 3).unwrap_or(""));
    }
    if s.ends_with("ss") {
        return s.to_owned();
    }
    if s.ends_with('s') && n > 3 {
        return s.get(..n - 1).unwrap_or("").to_owned();
    }
    s.to_owned()
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::panic)]
mod tests {
    use super::*;

    #[test]
    fn slugs() {
        assert_eq!(slug(" Total Amount (IDR) "), "total_amount_idr");
        assert_eq!(slug("__x__"), "x");
        assert_eq!(slug("!!"), "rows");
        assert_eq!(slug("Désember"), "d_sember");
        assert_eq!(one("invoices"), "invoice");
        assert_eq!(one("companies"), "company");
        assert_eq!(one("class"), "class");
        assert_eq!(one("bus"), "bus");
    }

    #[test]
    fn a_list_keeps_its_place() {
        let old = serde_json::json!({"logs": [{"name": "a", "who": "id", "when": "day", "query": "SELECT 1"}],
            "measures": [{"log": 0, "agg": "count"}], "question": {"kind": "yes_no", "log": 0, "ahead": 30},
            "look": {"recent": 30, "longer": 90, "usual": 365}});
        let s = Spec::of(&old);
        assert!(s.logs[0].from.is_empty());
        assert_eq!(
            s.to_json(),
            old,
            "a spec made before places is kept as it was"
        );
        let placed = serde_json::json!({"logs": [
                {"name": "a", "who": "id", "when": "day", "query": "SELECT 1", "from": {"connection_id": "c1"}},
                {"name": "b", "who": "id", "when": "day", "from": {"dataset_id": "d1"}}],
            "measures": [{"log": 0, "agg": "count"}], "details": {"who": "id", "columns": ["x"], "from": {"dataset_id": "d2"}},
            "question": {"kind": "yes_no", "log": 0, "ahead": 30},
            "look": {"recent": 30, "longer": 90, "usual": 365}});
        let s = Spec::of(&placed);
        assert_eq!(s.logs[0].from.connection_id, "c1");
        assert_eq!(s.logs[1].from.dataset_id, "d1");
        assert_eq!(s.details.as_ref().unwrap().from.dataset_id, "d2");
        assert_eq!(s.to_json(), placed);
    }

    #[test]
    fn names_the_columns() {
        let v: Value = serde_json::from_str(
            r#"{"logs":[{"name":"invoices","who":"customer_id","when":"date","query":"select 1"},
                {"name":"visits","who":"cust","when":"day"}],
               "measures":[{"log":0,"agg":"count"},{"log":0,"agg":"sum","column":"Amount"},
                {"log":1,"agg":"avg","column":"minutes","where":{"column":"kind","value":"Cold call","not":true}}],
               "keep":[{"log":0,"column":"Segment"}],
               "details":{"who":"id","columns":["City","size"]},
               "question":{"kind":"yes_no","log":0,"none":true},"look":{"recent":0,"longer":60,"usual":0}}"#,
        )
        .unwrap();
        let s = Spec::of(&v);
        assert_eq!(
            s.look,
            Look {
                recent: 30,
                longer: 60,
                usual: 365
            }
        );
        assert_eq!(
            s.columns(),
            vec![
                "invoices_last_30d",
                "invoices_last_60d",
                "amount_last_30d",
                "amount_last_60d",
                "avg_minutes_not_cold_call_last_30d",
                "avg_minutes_not_cold_call_last_60d",
                "invoices_trend_60d",
                "days_since_last_invoice",
                "avg_days_between_invoice",
                "days_since_last_visit",
                "avg_days_between_visit",
                "days_since_first_invoice",
                "segment",
                "city",
                "size",
            ]
        );
        assert_eq!(
            s.column_lists(),
            vec![0, 0, 0, 0, 1, 1, 0, 0, 0, 1, 1, 0, 0, -1, -1]
        );
        assert_eq!(s.column_lists().len(), s.columns().len());
        assert_eq!(s.answer_column(), "no_invoice_next_30d");
        assert_eq!(
            s.read_columns(0),
            vec!["customer_id", "date", "Amount", "Segment"]
        );
        assert_eq!(s.read_columns(1), vec!["cust", "day", "minutes", "kind"]);
        assert_eq!(s.read_columns(-1), vec!["id", "City", "size"]);
    }
}
