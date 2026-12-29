// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! What a solution's standard API, under /api/v2/solutions, gives for each
//! column of a result: its key in camelCase, its type, read from the first
//! rows' values, where it comes from, and what is suggested for it. The
//! person picks which columns it gives, under what key and as what type.

use std::collections::HashMap;
use std::sync::LazyLock;

use kakarot::{Code, Error};
use regex::Regex;
use serde_json::Value;

use crate::datasets::gotime::{self, Tok, Tok::*};
use crate::settings::gojson::{quote, Obj};
use crate::solutions::cond::eq_fold;
use crate::solutions::lookup::cell;
use crate::solutions::plan::COL_PROBLEM;
use crate::solutions::steps::{arr, s};
use crate::text::go_quote;

/// How many rows of a result its fields' types are read from. Go's
/// `fieldSample`.
pub const SAMPLE: usize = 500;

/// The most fields one call sets.
const MAX_FIELDS: usize = 2000;

const TEXT: &str = "text";
const INTEGER: &str = "integer";
const NUMBER: &str = "number";
const BOOLEAN: &str = "boolean";
const DATE: &str = "date";
const DATE_TIME: &str = "datetime";

/// Go's `time.DateOnly`.
const DATE_ONLY: &[Tok] = &[LongYear, Lit("-"), ZeroMonth, Lit("-"), ZeroDay];

/// Go's `fieldTypes`.
const TYPES: [&str; 6] = [TEXT, INTEGER, NUMBER, BOOLEAN, DATE, DATE_TIME];

/// The columns a result's shape adds. Go's `shapeColumns`.
const SHAPE_COLUMNS: [&str; 11] = [
    "Rank",
    "Why",
    "Assigned to",
    "Person",
    "Day",
    "Stop",
    "Group",
    "All rows",
    "Arrive",
    "Leave",
    "Km",
];

const YES: [&str; 5] = ["true", "yes", "y", "ya", "1"];
const NO: [&str; 5] = ["false", "no", "n", "tidak", "0"];

/// A pattern of this file's own, all of which compile.
fn pattern(p: &str) -> Option<Regex> {
    Regex::new(p).ok()
}

fn matches(p: &LazyLock<Option<Regex>>, v: &str) -> bool {
    p.as_ref().is_some_and(|p| p.is_match(v))
}

/// An id, a code or a phone number reads as written, never a number.
static WRITTEN: LazyLock<Option<Regex>> =
    LazyLock::new(|| pattern(r"(?i)(^|[ _])(id|code|no|key|zip|phone|nik|npwp|sku)$"));

static FLAG: LazyLock<Option<Regex>> = LazyLock::new(|| {
    pattern(r"(?i)^(is|has|can|was|will|should)[ _]|[ _]flag$|^(active|enabled|flag)$")
});

/// What a person set for one column. Go's `store.SolutionAPIField`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Saved {
    pub column: String,
    pub key: String,
    pub kind: String,
    pub off: bool,
    pub kept: bool,
}

impl Saved {
    /// The list as the setting keeps it; `None` when it isn't one.
    pub fn list(json: &str) -> Option<Vec<Saved>> {
        let v: Value = serde_json::from_str(json).ok()?;
        if v.is_null() {
            return Some(Vec::new());
        }
        let b = |f: &Value, k: &str| f[k].as_bool().unwrap_or(false);
        Some(
            v.as_array()?
                .iter()
                .map(|f| Saved {
                    column: s(f, "column"),
                    key: s(f, "key"),
                    kind: s(f, "type"),
                    off: b(f, "off"),
                    kept: b(f, "kept"),
                })
                .collect(),
        )
    }

    /// The list as Go's encoding/json writes it.
    pub fn json(list: &[Saved]) -> String {
        let fields: Vec<String> = list
            .iter()
            .map(|f| {
                Obj::new()
                    .str("column", &f.column)
                    .str_omit("key", &f.key)
                    .str_omit("type", &f.kind)
                    .bool_omit("off", f.off)
                    .bool_omit("kept", f.kept)
                    .end()
            })
            .collect();
        format!("[{}]", fields.join(","))
    }

    /// What a person sent, checked: `{"fields": [{"column", "key", "type",
    /// "on", "kept"}]}`. Go's `saveFields`.
    pub fn sent(body: &[u8]) -> Result<Vec<Saved>, Error> {
        let invalid = |m: String| Error::new(Code::INVALID, m);
        let unread = || {
            invalid(
                "Send the fields as JSON: {\"fields\": [{\"column\", \"key\", \"type\", \"on\"}]}."
                    .into(),
            )
        };
        let read = first_json(body).ok_or_else(unread)?;
        let fields = match &read["fields"] {
            Value::Null => &[][..],
            Value::Array(a) => a.as_slice(),
            _ => return Err(unread()),
        };
        if !read.is_object() && !read.is_null() {
            return Err(unread());
        }
        if fields.len() > MAX_FIELDS {
            return Err(invalid(format!("Send up to {MAX_FIELDS} fields.")));
        }
        let mut keys: HashMap<String, String> = HashMap::new();
        let mut out = Vec::with_capacity(fields.len());
        for f in fields {
            let text = |k: &str| match &f[k] {
                Value::Null => Ok(String::new()),
                Value::String(s) => Ok(s.clone()),
                _ => Err(unread()),
            };
            let truth = |k: &str| match &f[k] {
                Value::Null => Ok(None),
                Value::Bool(b) => Ok(Some(*b)),
                _ => Err(unread()),
            };
            if !f.is_object() && !f.is_null() {
                return Err(unread());
            }
            let (column, key, kind) = (text("column")?, text("key")?, text("type")?);
            let (on, kept) = (truth("on")?, truth("kept")?);
            let column = column.trim().to_owned();
            if column.is_empty() {
                return Err(invalid("Each field needs the column it is for.".into()));
            }
            let key = key.trim().to_owned();
            if !key.is_empty() && !valid_key(&key) {
                return Err(invalid(format!(
                    "{} can't be a key. Use letters and digits in camelCase, starting with a lowercase letter, such as nextOrderAmount.",
                    go_quote(&key)
                )));
            }
            if !key.is_empty() {
                if let Some(other) = keys.get(&key).filter(|o| **o != column) {
                    return Err(invalid(format!(
                        "{other} and {column} both use the key {}. Give each its own.",
                        go_quote(&key)
                    )));
                }
                keys.insert(key.clone(), column.clone());
            }
            if !kind.is_empty() && !TYPES.contains(&kind.as_str()) {
                return Err(invalid(format!(
                    "{} isn't a type. Use one of {}.",
                    go_quote(&kind),
                    TYPES.join(", ")
                )));
            }
            out.push(Saved {
                column,
                key,
                kind,
                off: on == Some(false),
                kept: kept.unwrap_or(false),
            });
        }
        Ok(out)
    }
}

/// The first JSON value of `body`, as Go's `json.Decoder` reads one.
pub fn first_json(body: &[u8]) -> Option<Value> {
    serde_json::Deserializer::from_slice(body)
        .into_iter::<Value>()
        .next()?
        .ok()
}

/// Go's `validKey`: up to 64 letters and digits after a small letter.
fn valid_key(k: &str) -> bool {
    k.len() <= 64
        && k.starts_with(|c: char| c.is_ascii_lowercase())
        && k.bytes().all(|b| b.is_ascii_alphanumeric())
}

/// What is suggested for a field: leaving it out, as it repeats another
/// column, or giving it as another type, and why.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Suggestion {
    Repeats(String),
    Boolean(&'static str),
}

/// One column of a result, as the API gives it and as it could. Go's
/// `fieldSetting`.
#[derive(Clone, Debug)]
pub struct Field {
    pub column: String,
    pub key: String,
    default_key: String,
    from: &'static str,
    question: String,
    pub kind: String,
    detected: &'static str,
    pub on: bool,
    main: bool,
    values: Vec<String>,
    suggestion: Option<Suggestion>,
}

impl Field {
    /// The field with all that is found and suggested, for the person who
    /// sets it.
    pub fn setting_json(&self) -> String {
        let values: Vec<String> = self.values.iter().map(|v| quote(v)).collect();
        let mut o = Obj::new()
            .str("column", &self.column)
            .str("key", &self.key)
            .str("defaultKey", &self.default_key)
            .str("label", &self.column)
            .str("from", self.from)
            .str_omit("question", &self.question)
            .str("type", &self.kind)
            .str("detectedType", self.detected)
            .bool("on", self.on)
            .bool_omit("main", self.main)
            .raw("values", &format!("[{}]", values.join(",")));
        if let Some(s) = &self.suggestion {
            let s = match s {
                Suggestion::Repeats(column) => Obj::new()
                    .str("kind", "repeats")
                    .str_omit("column", column)
                    .end(),
                Suggestion::Boolean(why) => Obj::new()
                    .str("kind", "type")
                    .str("type", BOOLEAN)
                    .str("reason", why)
                    .end(),
            };
            o = o.raw("suggestion", &s);
        }
        o.end()
    }

    /// The field as a result's `fields` describe it. Go's `apiField`.
    fn json(&self) -> String {
        Obj::new()
            .str("key", &self.key)
            .str("label", &self.column)
            .str("from", self.from)
            .str_omit("question", &self.question)
            .str("type", &self.kind)
            .bool_omit("main", self.main)
            .end()
    }
}

/// The fields of a result that are switched on, as its `fields` lists them.
pub fn fields_json(all: &[Field]) -> String {
    let on: Vec<String> = all.iter().filter(|f| f.on).map(Field::json).collect();
    format!("[{}]", on.join(","))
}

/// Adds a result's row as a JSON object: each switched-on field, typed.
/// Go's `apiRow`.
pub fn row_json(all: &[Field], row: &[String], out: &mut String) {
    out.push('{');
    let mut first = true;
    for (i, f) in all.iter().enumerate().filter(|(_, f)| f.on) {
        if !std::mem::take(&mut first) {
            out.push(',');
        }
        out.push_str(&quote(&f.key));
        out.push(':');
        out.push_str(&typed(&cell(row, i), &f.kind));
    }
    out.push('}');
}

/// A cell as JSON of its field's type: null when empty, and as it is
/// written when it isn't of that type. Go's `typedValue`.
fn typed(v: &str, kind: &str) -> String {
    let t = v.trim();
    if t.is_empty() {
        return "null".into();
    }
    match kind {
        INTEGER | NUMBER if json_number(t) && t.parse::<f64>().is_ok_and(f64::is_finite) => {
            t.into()
        }
        BOOLEAN if is(t, &YES) => "true".into(),
        BOOLEAN if is(t, &NO) => "false".into(),
        _ => quote(v),
    }
}

/// Whether a cell is one of `words`.
fn is(v: &str, words: &[&str]) -> bool {
    words.contains(&v.trim().to_lowercase().as_str())
}

/// Go's `jsonNumber`: digits as JSON writes a number.
fn json_number(v: &str) -> bool {
    let digits = |s: &str| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit());
    let v = v.strip_prefix('-').unwrap_or(v);
    let (v, power) = match v.find(['e', 'E']) {
        Some(i) => (v.get(..i).unwrap_or(""), v.get(i + 1..)),
        None => (v, None),
    };
    let (whole, part) = match v.split_once('.') {
        Some((whole, part)) => (whole, Some(part)),
        None => (v, None),
    };
    digits(whole)
        && (whole == "0" || !whole.starts_with('0'))
        && part.is_none_or(digits)
        && power.is_none_or(|p| digits(p.strip_prefix(['-', '+']).unwrap_or(p)))
}

/// Go's `plainInteger`: up to 15 digits, without leading zeros.
fn plain_integer(v: &str) -> bool {
    let d = v.strip_prefix('-').unwrap_or(v);
    (1..=15).contains(&d.len())
        && d.bytes().all(|b| b.is_ascii_digit())
        && (d == "0" || !d.starts_with('0'))
}

/// Go's `camelKey`: a column's name as a key, as the rest of the APIs
/// write them: "Next Order amount" is nextOrderAmount.
pub fn camel_key(name: &str) -> String {
    let mut key = String::new();
    for word in name
        .split(|c: char| !c.is_ascii_alphanumeric())
        .filter(|w| !w.is_empty())
    {
        let mut word = word.to_ascii_lowercase();
        if !key.is_empty() {
            if let Some(first) = word.get_mut(..1) {
                first.make_ascii_uppercase();
            }
        }
        key.push_str(&word);
    }
    if key.is_empty() {
        return "field".into();
    }
    if key.starts_with(|c: char| c.is_ascii_digit()) {
        key.insert(0, 'f');
    }
    key.truncate(64);
    key
}

/// Where a result's column comes from, and for a question's answer which
/// question. Go's `fromOf`.
fn from_of(steps: &Value, column: &str) -> (&'static str, String) {
    for q in arr(steps, "questions") {
        let label = s(q, "label");
        if column == label
            || column
                .strip_prefix(label.as_str())
                .is_some_and(|rest| rest.starts_with(' '))
        {
            return ("question", label);
        }
    }
    let combined = arr(steps, "combines")
        .iter()
        .any(|c| s(c, "kind") != "keep" && s(c, "name") == column);
    let from = if combined {
        "combined"
    } else if SHAPE_COLUMNS.contains(&column) {
        "result"
    } else if column == COL_PROBLEM {
        "mimir"
    } else {
        "list"
    };
    (from, String::new())
}

/// The type a column's values show, and up to five different ones of them.
/// Go's `detectType`.
fn detect(name: &str, values: &[String]) -> (&'static str, Vec<String>) {
    let mut seen: Vec<String> = Vec::new();
    let (mut ints, mut nums, mut dates, mut times, mut truths) = (true, true, true, true, true);
    let mut any = false;
    for v in values.iter().filter(|v| !v.is_empty()) {
        any = true;
        if seen.len() < 5 && !seen.contains(v) {
            seen.push(v.clone());
        }
        ints = ints && plain_integer(v);
        nums = nums && json_number(v);
        dates = dates && gotime::parse(DATE_ONLY, v).is_some();
        times = times && gotime::parse(gotime::RFC3339, v).is_some();
        truths = truths && (v.eq_ignore_ascii_case("true") || v.eq_ignore_ascii_case("false"));
    }
    let kind = if !any || matches(&WRITTEN, name.trim()) {
        TEXT
    } else if truths {
        BOOLEAN
    } else if ints {
        INTEGER
    } else if nums {
        NUMBER
    } else if dates {
        DATE
    } else if times {
        DATE_TIME
    } else {
        TEXT
    };
    (kind, seen)
}

/// Whether every value that isn't empty is one of `words`, and there is
/// one.
fn only(values: &[String], words: impl Fn(&str) -> bool) -> bool {
    let mut some = values.iter().filter(|v| !v.is_empty()).peekable();
    some.peek().is_some() && some.all(|v| words(v))
}

/// Whether two columns hold the same value in every row, and more than one
/// value in all. Go's `sameValues`.
fn same(a: &[String], b: &[String]) -> bool {
    let (mut first, mut more) = ("", false);
    for (x, y) in a.iter().zip(b) {
        if x != y {
            return false;
        }
        if first.is_empty() {
            first = x;
        } else if !x.is_empty() && x != first {
            more = true;
        }
    }
    more
}

/// The columns that repeat another, by index: a plan's or an assignment's
/// person when the people come from the rows, and any whose every value is
/// an earlier one's.
fn repeats(result: &Value, header: &[String], cols: &[Vec<String>]) -> HashMap<usize, usize> {
    let mut out = HashMap::new();
    let find = |name: &str| header.iter().position(|h| eq_fold(h.trim(), name.trim()));
    let who = match s(result, "shape").as_str() {
        "plan" => Some("Person"),
        "assign" => Some("Assigned to"),
        _ => None,
    };
    if let Some(who) = who.filter(|_| result["people_from_rows"].as_bool() == Some(true)) {
        let mut of = s(result, "people_name");
        if of.is_empty() {
            of = s(result, "match_column");
        }
        if let (Some(p), Some(of)) = (find(who), find(&of)) {
            if p != of {
                out.insert(p, of);
            }
        }
    }
    for (i, a) in cols.iter().enumerate() {
        if out.contains_key(&i) {
            continue;
        }
        let of = cols
            .iter()
            .take(i)
            .enumerate()
            .find(|(j, b)| !out.contains_key(j) && same(a, b));
        if let Some((j, _)) = of {
            out.insert(i, j);
        }
    }
    out
}

/// A result's fields, from its header, a sample of its rows, the
/// solution's steps and what the person set; `main` names the column that
/// is the answer. Go's `buildFields`.
pub fn build(
    steps: &Value,
    header: &[String],
    sample: &[Vec<String>],
    saved: &[Saved],
    main: &str,
) -> Vec<Field> {
    let cols: Vec<Vec<String>> = (0..header.len())
        .map(|i| sample.iter().map(|row| cell(row, i)).collect())
        .collect();
    let repeats = repeats(&steps["result"], header, &cols);
    let mut used: HashMap<String, usize> = HashMap::new();
    let mut out = Vec::with_capacity(header.len());
    for (i, (h, values)) in header.iter().zip(&cols).enumerate() {
        let (from, question) = from_of(steps, h);
        let (mut kind, seen) = detect(h, values);
        let yes_or_no = |v: &str| is(v, &YES) || is(v, &NO);
        let mut suggestion = None;
        if from == "question" && kind != INTEGER && only(values, yes_or_no) {
            // A yes or no question answers true or false.
            kind = BOOLEAN;
        } else if kind == INTEGER && matches(&FLAG, h) && only(values, |v| v == "0" || v == "1") {
            suggestion = Some(Suggestion::Boolean("only_0_1"));
        } else if kind == TEXT && only(values, yes_or_no) {
            suggestion = Some(Suggestion::Boolean("only_yes_no"));
        }
        if let Some(of) = repeats.get(&i).and_then(|&of| header.get(of)) {
            suggestion = Some(Suggestion::Repeats(of.clone()));
        }
        let mut key = camel_key(h);
        if let Some(n) = used.get_mut(&key).filter(|n| **n > 0) {
            *n += 1;
            key = format!("{key}{n}");
        }
        *used.entry(key.clone()).or_default() += 1;
        let mut f = Field {
            column: h.clone(),
            default_key: key.clone(),
            key,
            from,
            question,
            kind: kind.to_owned(),
            detected: kind,
            on: true,
            main: !main.is_empty() && h == main,
            values: seen,
            suggestion,
        };
        // Go keeps the last of a column set twice.
        if let Some(set) = saved.iter().rev().find(|s| s.column == *h) {
            f.set(set);
        }
        out.push(f);
    }
    out
}

impl Field {
    /// Applies what the person set; a suggestion they decided on is gone.
    fn set(&mut self, set: &Saved) {
        if !set.key.is_empty() {
            self.key.clone_from(&set.key);
        }
        if !set.kind.is_empty() {
            self.kind.clone_from(&set.kind);
        }
        self.on = !set.off;
        let decided = match &self.suggestion {
            Some(Suggestion::Boolean(_)) => !set.kind.is_empty(),
            Some(Suggestion::Repeats(_)) => set.off,
            None => false,
        };
        if set.kept || decided {
            self.suggestion = None;
        }
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::panic)]
mod tests {
    use super::*;

    fn strs(v: &[&str]) -> Vec<String> {
        v.iter().map(|s| (*s).to_owned()).collect()
    }

    /// Go's `TestBuildFieldsPlan`.
    #[test]
    fn a_plan_s_fields() {
        let steps = serde_json::json!({
            "questions": [{"label": "Next Order"}],
            "result": {"shape": "plan", "people_from_rows": true, "match_column": "sales_person_id",
                "people_name": "sales_person_name", "main": "Next Order"},
        });
        let header = strs(&[
            "Person",
            "Day",
            "Stop",
            "sales_person_id",
            "sales_person_name",
            "customer_id",
            "Rank",
            "Next Order",
            "Next Order amount",
            "Next Order why",
            "Will order",
        ]);
        let sample = [
            strs(&[
                "AMIRUDIN",
                "2026-12-22",
                "1",
                "76b1",
                "AMIRUDIN",
                "4bad",
                "1",
                "77.56",
                "96170512",
                "0 orders in the last 30 days.",
                "yes",
            ]),
            strs(&[
                "AMIRUDIN",
                "2026-12-22",
                "2",
                "76b1",
                "AMIRUDIN",
                "9c1e",
                "2",
                "41.3",
                "12850000",
                "2 orders in the last 30 days.",
                "no",
            ]),
        ];
        let fields = build(&steps, &header, &sample, &[], "Next Order");
        let of = |c: &str| fields.iter().find(|f| f.column == c).unwrap();
        for (column, key, kind, from) in [
            ("Person", "person", TEXT, "result"),
            ("Day", "day", DATE, "result"),
            ("Stop", "stop", INTEGER, "result"),
            ("sales_person_id", "salesPersonId", TEXT, "list"),
            ("customer_id", "customerId", TEXT, "list"),
            ("Next Order", "nextOrder", NUMBER, "question"),
            ("Next Order amount", "nextOrderAmount", INTEGER, "question"),
            ("Next Order why", "nextOrderWhy", TEXT, "question"),
            ("Rank", "rank", INTEGER, "result"),
        ] {
            let f = of(column);
            assert_eq!(
                (f.key.as_str(), f.kind.as_str(), f.from, f.on),
                (key, kind, from, true)
            );
        }
        assert_eq!(
            of("Person").suggestion,
            Some(Suggestion::Repeats("sales_person_name".into()))
        );
        assert_eq!(of("sales_person_name").suggestion, None);
        assert_eq!(
            of("Will order").suggestion,
            Some(Suggestion::Boolean("only_yes_no"))
        );
        assert!(of("Next Order").main);
        assert!(of("Next Order").setting_json().starts_with(
            r#"{"column":"Next Order","key":"nextOrder","defaultKey":"nextOrder","label":"Next Order","from":"question","question":"Next Order","type":"number","detectedType":"number","on":true,"main":true,"values":["77.56","41.3"]}"#
        ));
        let off = Saved {
            column: "Person".into(),
            off: true,
            ..Saved::default()
        };
        let fields = build(&steps, &header, &sample, &[off], "Next Order");
        assert!(!fields[0].on && fields[0].suggestion.is_none());
        let mut row = String::new();
        row_json(&fields, &sample[0], &mut row);
        assert_eq!(
            row,
            r#"{"day":"2026-12-22","stop":1,"salesPersonId":"76b1","salesPersonName":"AMIRUDIN","customerId":"4bad","rank":1,"nextOrder":77.56,"nextOrderAmount":96170512,"nextOrderWhy":"0 orders in the last 30 days.","willOrder":"yes"}"#
        );
    }

    /// Go's `TestTypedValue`.
    #[test]
    fn values_take_their_type() {
        for (v, kind, want) in [
            ("", TEXT, "null"),
            ("  ", INTEGER, "null"),
            ("12", INTEGER, "12"),
            ("oops", NUMBER, "\"oops\""),
            ("1e999", NUMBER, "\"1e999\""),
            ("1.5E+3", NUMBER, "1.5E+3"),
            ("Yes", BOOLEAN, "true"),
            ("tidak", BOOLEAN, "false"),
            ("0", BOOLEAN, "false"),
            ("maybe", BOOLEAN, "\"maybe\""),
        ] {
            assert_eq!(typed(v, kind), want, "{v}");
        }
        for (name, key) in [
            ("Next Order likely why", "nextOrderLikelyWhy"),
            ("sales_person_id", "salesPersonId"),
            ("2nd  Visit %", "f2ndVisit"),
            ("URL", "url"),
            ("%%", "field"),
        ] {
            assert_eq!(camel_key(name), key);
        }
    }

    #[test]
    fn what_a_person_sets_is_checked_and_kept() {
        let read = |s: &str| Saved::sent(s.as_bytes());
        let why = |s: &str| read(s).unwrap_err().message;
        let set = read(r#"{"fields":[{"column":" a ","key":"one","type":"number","on":false},{"column":"b","kept":true}]} x"#).unwrap();
        assert_eq!(
            Saved::json(&set),
            r#"[{"column":"a","key":"one","type":"number","off":true},{"column":"b","kept":true}]"#
        );
        assert_eq!(Saved::list(&Saved::json(&set)).unwrap(), set);
        assert!(why("[").starts_with("Send the fields as JSON"));
        assert!(why(r#"{"fields":[{"column":1}]}"#).starts_with("Send the fields as JSON"));
        assert_eq!(
            why(r#"{"fields":[{"key":"a"}]}"#),
            "Each field needs the column it is for."
        );
        assert_eq!(
            why(r#"{"fields":[{"column":"a","key":"A b"}]}"#),
            "\"A b\" can't be a key. Use letters and digits in camelCase, starting with a lowercase letter, such as nextOrderAmount."
        );
        assert_eq!(
            why(r#"{"fields":[{"column":"a","key":"x"},{"column":"b","key":"x"}]}"#),
            "a and b both use the key \"x\". Give each its own."
        );
        assert_eq!(
            why(r#"{"fields":[{"column":"a","type":"money"}]}"#),
            "\"money\" isn't a type. Use one of text, integer, number, boolean, date, datetime."
        );
        assert!(read("{}").unwrap().is_empty());
    }

    #[test]
    fn repeated_names_get_their_own_keys() {
        let header = strs(&["a b", "A_B", "a-b", "is_open"]);
        let sample = [strs(&["1", "x", "", "1"]), strs(&["2", "y", "", "0"])];
        let fields = build(&Value::Null, &header, &sample, &[], "");
        let keys: Vec<&str> = fields.iter().map(|f| f.key.as_str()).collect();
        assert_eq!(keys, ["aB", "aB2", "aB3", "isOpen"]);
        assert_eq!(fields[3].suggestion, Some(Suggestion::Boolean("only_0_1")));
    }
}
