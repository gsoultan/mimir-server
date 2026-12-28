// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! The fixes people pick for a table's rows, made as Go's package cleanup
//! makes them: one value written several ways read as one, a code such as
//! -999 read as empty, exact copies of a row left out, a column's empty
//! cells filled in or the column left out; and the rows behind something
//! a profile found.

use std::collections::{HashMap, HashSet};

use serde_json::{json, Map, Value};

use super::schema::{go_float, go_lower};
use crate::csv;
use crate::plain;
use crate::text::go_quote;

/// Go's `cleanup.ErrBad` text, which every error here starts with.
pub const ERR_BAD: &str = "cleanup: bad fix";

/// One fix a person picked: Go's `cleanup.Fix`.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Fix {
    pub kind: String,
    pub column: String,
    pub values: Vec<String>,
    /// The cells (or, for duplicates, the rows) the fix changed the last
    /// time the rows were read.
    pub changed: i64,
}

impl Fix {
    /// A fix as Go's JSON gives it.
    pub fn from_json(v: &Value) -> Fix {
        Fix {
            kind: v["kind"].as_str().unwrap_or_default().to_owned(),
            column: v["column"].as_str().unwrap_or_default().to_owned(),
            values: v["values"]
                .as_array()
                .map(|a| {
                    a.iter()
                        .filter_map(|s| s.as_str().map(str::to_owned))
                        .collect()
                })
                .unwrap_or_default(),
            changed: v["changed"].as_i64().unwrap_or(0),
        }
    }

    /// The fix as Go writes it, with its omitempty fields.
    pub fn to_json(&self) -> Value {
        let mut m = Map::new();
        m.insert("kind".into(), json!(self.kind));
        if !self.column.is_empty() {
            m.insert("column".into(), json!(self.column));
        }
        if !self.values.is_empty() {
            m.insert("values".into(), json!(self.values));
        }
        if self.changed != 0 {
            m.insert("changed".into(), json!(self.changed));
        }
        Value::Object(m)
    }
}

/// Fixes as Go stores them: a JSON array, `[]` when there are none.
pub fn fixes_json(fixes: &[Fix]) -> Value {
    Value::Array(fixes.iter().map(Fix::to_json).collect())
}

/// The fixes a dataset keeps, from its JSON.
pub fn fixes_of(v: &Value) -> Vec<Fix> {
    v.as_array()
        .map(|a| a.iter().map(Fix::from_json).collect())
        .unwrap_or_default()
}

fn bad(why: &str) -> String {
    format!("{ERR_BAD}: {why}")
}

/// Go's `strconv.ParseFloat(strings.TrimSpace(v), 64)` when it gives no
/// error.
fn number(v: &str) -> Option<f64> {
    go_float(v.trim())
}

/// Go's `cleanup.Check`: whether fixes can be made on a table with these
/// columns, whose answer is answer, in words for people.
pub fn check(fixes: &[Fix], header: &[String], answer: &str) -> Result<(), String> {
    let mut seen = HashSet::new();
    let mut dropped = HashSet::new();
    for f in fixes {
        if !seen.insert(format!("{}\0{}", f.kind, f.column)) {
            return Err(bad("that fix is there already"));
        }
        match f.kind.as_str() {
            "duplicates" => {
                if !f.column.is_empty() || !f.values.is_empty() {
                    return Err(bad("leaving out repeated rows takes no column"));
                }
                continue;
            }
            "spellings" | "fill" | "drop" => {}
            "code" => {
                if f.values.is_empty() {
                    return Err(bad(&format!(
                        "say which values in {} mean no value",
                        f.column
                    )));
                }
                for v in &f.values {
                    if number(v).is_none() {
                        return Err(bad(&format!("{} isn't a number", go_quote(v))));
                    }
                }
            }
            k => return Err(bad(&format!("mimir doesn't know the fix {}", go_quote(k)))),
        }
        if !header.contains(&f.column) {
            return Err(bad(&format!("there's no {} column", go_quote(&f.column))));
        }
        if dropped.contains(&f.column) {
            return Err(bad(&format!("{} is left out already", f.column)));
        }
        if f.kind == "drop" {
            if f.column == answer && !answer.is_empty() {
                return Err(bad(&format!(
                    "{} is the answer, so it can't be left out",
                    f.column
                )));
            }
            dropped.insert(f.column.clone());
        }
    }
    Ok(())
}

/// Go's `cleanup.Apply`: the fixes made on the CSV b, in order, and the
/// fixes with what each changed. No fixes, or a table that can't be
/// read, gives b back as it is.
pub fn apply(b: &[u8], fixes: &[Fix]) -> (Vec<u8>, Vec<Fix>) {
    let mut out = fixes.to_vec();
    if fixes.is_empty() {
        return (b.to_vec(), out);
    }
    let mut r = csv::Reader::new(b);
    r.lazy_quotes = true;
    let Ok(mut recs) = r.read_all() else {
        return (b.to_vec(), out);
    };
    if recs.is_empty() {
        return (b.to_vec(), out);
    }
    let mut rows = recs.split_off(1);
    let mut header = recs.into_iter().next().unwrap_or_default();
    for f in &mut out {
        f.changed = 0;
        let col = header.iter().position(|h| *h == f.column);
        match (f.kind.as_str(), col) {
            ("duplicates", _) => f.changed = dedupe(&mut rows),
            ("spellings", Some(col)) => f.changed = spellings(&mut rows, col),
            ("code", Some(col)) => f.changed = codes(&mut rows, col, &f.values),
            ("fill", Some(col)) => f.changed = fill(&mut rows, col),
            ("drop", Some(col)) => {
                header.remove(col);
                for row in &mut rows {
                    if col < row.len() {
                        row.remove(col);
                    }
                }
                f.changed = count(rows.len());
            }
            _ => {}
        }
    }
    (csv::write_all(&header, &rows).into_bytes(), out)
}

fn count(n: usize) -> i64 {
    i64::try_from(n).unwrap_or(i64::MAX)
}

/// A row's cell col, or "" when the row is short.
fn cell(row: &[String], col: usize) -> &str {
    row.get(col).map_or("", String::as_str)
}

/// Go's `strings.TrimSpace(v) != ""`.
fn filled(v: &str) -> bool {
    !v.trim().is_empty()
}

/// Go's `cleanup.Key`: how spellings tell values apart, without case and
/// with the spaces evened out.
pub fn key(v: &str) -> String {
    go_lower(v).split_whitespace().collect::<Vec<_>>().join(" ")
}

/// Go's `strings.Join(row, "\x1f")`, which tells copies of a row.
fn row_key(row: &[String]) -> String {
    row.join("\u{1f}")
}

fn dedupe(rows: &mut Vec<Vec<String>>) -> i64 {
    let mut seen = HashSet::with_capacity(rows.len());
    let before = rows.len();
    rows.retain(|row| seen.insert(row_key(row)));
    count(before - rows.len())
}

/// The value that most often wins among counts, a tie going to the one
/// that sorts first: Go's loops over a map with that rule.
fn most<'a>(counts: &HashMap<&'a str, usize>, v: &'a str, n: usize, best: Option<&'a str>) -> bool {
    match best {
        None => true,
        Some(b) => {
            let bn = counts.get(b).copied().unwrap_or(0);
            n > bn || n == bn && v < b
        }
    }
}

fn spellings(rows: &mut [Vec<String>], col: usize) -> i64 {
    let mut counts: HashMap<&str, usize> = HashMap::new();
    for row in rows.iter() {
        let v = cell(row, col);
        if filled(v) {
            *counts.entry(v).or_default() += 1;
        }
    }
    let mut best: HashMap<String, &str> = HashMap::new();
    for (&v, &n) in &counts {
        let k = key(v);
        let b = best.get(&k).copied();
        if most(&counts, v, n, b) {
            best.insert(k, v);
        }
    }
    let best: HashMap<String, String> = best.into_iter().map(|(k, v)| (k, v.to_owned())).collect();
    let mut changed = 0;
    for row in rows.iter_mut() {
        let v = cell(row, col);
        if !filled(v) {
            continue;
        }
        let b = best.get(&key(v)).cloned().unwrap_or_default();
        if b != v {
            if let Some(c) = row.get_mut(col) {
                *c = b;
            }
            changed += 1;
        }
    }
    changed
}

fn wanted(values: &[String]) -> Vec<f64> {
    values.iter().filter_map(|v| number(v)).collect()
}

fn codes(rows: &mut [Vec<String>], col: usize, values: &[String]) -> i64 {
    let want = wanted(values);
    let mut changed = 0;
    for row in rows.iter_mut() {
        if number(cell(row, col)).is_some_and(|x| want.contains(&x)) {
            if let Some(c) = row.get_mut(col) {
                c.clear();
            }
            changed += 1;
        }
    }
    changed
}

/// Go's `cmp.Less` order for floats, which slices.Sort uses: a NaN
/// before any other number.
fn go_cmp(a: &f64, b: &f64) -> std::cmp::Ordering {
    use std::cmp::Ordering;
    match (a.is_nan(), b.is_nan()) {
        (true, true) => Ordering::Equal,
        (true, false) => Ordering::Less,
        (false, true) => Ordering::Greater,
        (false, false) => a.partial_cmp(b).unwrap_or(Ordering::Equal),
    }
}

/// Go's `strconv.FormatFloat(x, 'f', -1, 64)`.
pub fn format_f(x: f64) -> String {
    if x.is_nan() {
        "NaN".to_owned()
    } else if x == f64::INFINITY {
        "+Inf".to_owned()
    } else if x == f64::NEG_INFINITY {
        "-Inf".to_owned()
    } else {
        format!("{x}")
    }
}

fn fill(rows: &mut [Vec<String>], col: usize) -> i64 {
    let mut nums = Vec::new();
    let mut counts: HashMap<&str, usize> = HashMap::new();
    let mut numbers = true;
    for row in rows.iter() {
        let v = cell(row, col).trim();
        if v.is_empty() {
            continue;
        }
        *counts.entry(v).or_default() += 1;
        match go_float(v) {
            Some(x) => nums.push(x),
            None => numbers = false,
        }
    }
    if counts.is_empty() {
        return 0;
    }
    let usual = if numbers {
        nums.sort_by(go_cmp);
        let h = nums.len() / 2;
        let m = if nums.len() % 2 == 0 {
            (nums.get(h - 1).copied().unwrap_or(0.0) + nums.get(h).copied().unwrap_or(0.0)) / 2.0
        } else {
            nums.get(h).copied().unwrap_or(0.0)
        };
        format_f(m)
    } else {
        let mut usual: Option<&str> = None;
        for (&v, &n) in &counts {
            if most(&counts, v, n, usual) {
                usual = Some(v);
            }
        }
        usual.unwrap_or_default().to_owned()
    };
    let mut changed = 0;
    for row in rows.iter_mut() {
        if filled(cell(row, col)) {
            continue;
        }
        while row.len() <= col {
            row.push(String::new());
        }
        if let Some(c) = row.get_mut(col) {
            c.clone_from(&usual);
        }
        changed += 1;
    }
    changed
}

/// What a profile found, whose rows people want to see: Go's
/// `cleanup.Match`.
#[derive(Clone, Debug, Default)]
pub struct Match {
    pub kind: String,
    pub column: String,
    pub values: Vec<String>,
}

/// Go's `cleanup.Matchable`.
pub fn matchable(kind: &str) -> bool {
    matches!(
        kind,
        "duplicates" | "empty" | "code" | "variants" | "future"
    )
}

/// Go's `cleanup.Rows`: the rows of a table that m picks, in order. A
/// date after today (as "2006-01-02") is in the future.
pub fn rows(
    header: &[String],
    rows: &[Vec<String>],
    m: &Match,
    today: &str,
) -> Result<Vec<Vec<String>>, String> {
    if !matchable(&m.kind) {
        return Err(bad(&format!(
            "mimir can't pick the rows for {}",
            go_quote(&m.kind)
        )));
    }
    let mut col = 0;
    if m.kind != "duplicates" {
        col = header
            .iter()
            .position(|h| *h == m.column)
            .ok_or_else(|| bad(&format!("there's no {} column", go_quote(&m.column))))?;
    }
    let mut out = Vec::new();
    match m.kind.as_str() {
        "duplicates" => {
            let mut seen = HashSet::with_capacity(rows.len());
            for row in rows {
                if !seen.insert(row_key(row)) {
                    out.push(row.clone());
                }
            }
        }
        "empty" => out.extend(rows.iter().filter(|r| plain::empty(cell(r, col))).cloned()),
        "code" => {
            let want = wanted(&m.values);
            out.extend(
                rows.iter()
                    .filter(|r| number(cell(r, col)).is_some_and(|x| want.contains(&x)))
                    .cloned(),
            );
        }
        "variants" => {
            let mut ways: HashMap<String, HashSet<&str>> = HashMap::new();
            for row in rows {
                let v = cell(row, col);
                if filled(v) {
                    ways.entry(key(v)).or_default().insert(v);
                }
            }
            out.extend(
                rows.iter()
                    .filter(|r| {
                        let v = cell(r, col);
                        filled(v) && ways.get(&key(v)).is_some_and(|w| w.len() > 1)
                    })
                    .cloned(),
            );
        }
        _ => {
            let day = today.as_bytes();
            out.extend(
                rows.iter()
                    .filter(|r| {
                        let v = cell(r, col).trim().as_bytes();
                        v.len() >= 10
                            && v.get(..10).is_some_and(|d| d > day)
                            && v.get(4) == Some(&b'-')
                    })
                    .cloned(),
            );
        }
    }
    Ok(out)
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::panic)]
mod tests {
    use super::*;

    fn hash(s: &[u8]) -> String {
        let mut h: u64 = 0xcbf2_9ce4_8422_2325;
        for &b in s {
            h ^= u64::from(b);
            h = h.wrapping_mul(0x0100_0000_01b3);
        }
        format!("{h:016x}")
    }

    fn fixes(v: &Value) -> Vec<Fix> {
        fixes_of(v)
    }

    fn text_of<'a>(all: &'a Value, c: &'a Value) -> &'a str {
        match c["T"].as_i64().unwrap() {
            -1 => c["CSV"].as_str().unwrap(),
            t => all["tables"][t as usize]["CSV"].as_str().unwrap(),
        }
    }

    /// testdata/tables.json holds Go's own checks and fixes of 264 sets
    /// of fixes on the tables there.
    #[test]
    fn fixes_are_made_as_go_makes_them() {
        let all: Value = serde_json::from_str(include_str!("../../testdata/tables.json")).unwrap();
        let mut bad = Vec::new();
        for (n, c) in all["fixes"].as_array().unwrap().iter().enumerate() {
            let text = text_of(&all, c);
            let fs = fixes(&c["Fixes"]);
            let header = sample_header(text);
            let got = check(&fs, &header, c["Answer"].as_str().unwrap())
                .err()
                .unwrap_or_default();
            if got != c["Check"].as_str().unwrap() {
                bad.push(format!("#{n}: check {got:?} want {:?}", c["Check"]));
            }
            let (out, done) = apply(text.as_bytes(), &fs);
            if hash(&out) != c["OutHash"].as_str().unwrap() {
                bad.push(format!(
                    "#{n}: out {:?}\n   want {:?}",
                    String::from_utf8_lossy(&out),
                    c["Out"]
                ));
            }
            let want = fixes(&c["Done"]);
            if done != want {
                bad.push(format!("#{n}: done {done:?} want {want:?}"));
            }
        }
        assert!(bad.is_empty(), "{} differ:\n{}", bad.len(), bad.join("\n"));
    }

    fn sample_header(text: &str) -> Vec<String> {
        let mut r = csv::Reader::new(text.as_bytes());
        r.trim_leading_space = true;
        match r.read() {
            csv::Read::Record(rec) => rec.into_iter().map(|c| c.trim().to_owned()).collect(),
            _ => Vec::new(),
        }
    }

    /// And Go's own picks of the rows behind 528 findings.
    #[test]
    fn rows_are_picked_as_go_picks_them() {
        let all: Value = serde_json::from_str(include_str!("../../testdata/tables.json")).unwrap();
        let mut bad = Vec::new();
        for (n, c) in all["rows"].as_array().unwrap().iter().enumerate() {
            let text = text_of(&all, c);
            let mut r = csv::Reader::new(text.as_bytes());
            r.trim_leading_space = true;
            r.lazy_quotes = true;
            let mut header: Option<Vec<String>> = None;
            let mut body = Vec::new();
            loop {
                let rec = match r.read() {
                    csv::Read::Record(rec) => rec,
                    csv::Read::Broken(_) => continue,
                    csv::Read::End => break,
                };
                let rec: Vec<String> = rec.into_iter().map(|c| c.trim().to_owned()).collect();
                if header.is_none() {
                    header = Some(rec);
                } else {
                    body.push(rec);
                }
            }
            let m = &c["Match"];
            let m = Match {
                kind: m["Kind"].as_str().unwrap().to_owned(),
                column: m["Column"].as_str().unwrap().to_owned(),
                values: m["Values"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .map(|s| s.as_str().unwrap().to_owned())
                    .collect(),
            };
            let header = header.unwrap_or_default();
            let (got, err) = match rows(&header, &body, &m, c["Today"].as_str().unwrap()) {
                Ok(g) => (g, String::new()),
                Err(e) => (Vec::new(), e),
            };
            if err != c["Err"].as_str().unwrap() {
                bad.push(format!("#{n}: error {err:?} want {:?}", c["Err"]));
            }
            let mut joined = String::new();
            for row in &got {
                joined.push_str(&row_key(row));
                joined.push('\n');
            }
            if got.len() as u64 != c["N"].as_u64().unwrap()
                || hash(joined.as_bytes()) != c["Hash"].as_str().unwrap()
            {
                bad.push(format!("#{n}: {} rows {:?} want {}", got.len(), m, c["N"]));
            }
        }
        assert!(bad.is_empty(), "{} differ:\n{}", bad.len(), bad.join("\n"));
    }

    #[test]
    fn fixes_keep_go_json() {
        let f = Fix {
            kind: "code".into(),
            column: "n".into(),
            values: vec!["-999".into()],
            changed: 2,
        };
        let want: Value = serde_json::from_str(
            r#"[{"kind":"code","column":"n","values":["-999"],"changed":2},{"kind":"duplicates"}]"#,
        )
        .unwrap();
        assert_eq!(
            fixes_json(&[
                f.clone(),
                Fix {
                    kind: "duplicates".into(),
                    ..Fix::default()
                }
            ]),
            want
        );
        assert_eq!(fixes_of(&fixes_json(std::slice::from_ref(&f))), vec![f]);
        assert_eq!(format_f(1e21), "1000000000000000000000");
        assert_eq!(format_f(0.000_001_5), "0.0000015");
        assert_eq!(format_f(-2.5), "-2.5");
    }
}
