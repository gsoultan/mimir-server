// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! The fixes people pick for a table's rows: one value written several ways
//! read as one, a code such as -999 read as empty, exact copies of a row left
//! out, a column's empty cells filled in or the column left out; and the rows
//! behind something a profile found.

use std::collections::hash_map::Entry;
use std::collections::{HashMap, HashSet};

use serde_json::{json, Map, Value};

use crate::csv;
use crate::grid::{Grid, Span};
use crate::keys::{Key, Keys};
use crate::plain;
use crate::schema::{go_float, go_lower};
use crate::table::MAX_TABLE_BYTES;
use crate::text::go_quote;

/// Go's `cleanup.ErrBad` text, which every error about a fix starts with.
pub const ERR_BAD: &str = "cleanup: bad fix";

/// One fix a person picked.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Fix {
    pub kind: String,
    pub column: String,
    /// The numbers that stand for no value, or what empty cells are filled in
    /// with. That was the usual value when the fix was made, and it stays the
    /// same: otherwise the rows there are would change each time others come.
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

    /// The fix, with its omitempty fields.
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

/// Whether fixes can be made on a table with these columns, whose answer is
/// answer, in words for people.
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

/// The largest table fixes may make. Filling in empty cells makes one larger,
/// and a long text in a million of them would make it endless.
const MAX_FIXED_BYTES: usize = 2 * MAX_TABLE_BYTES;

/// The most cells that filling in short rows may add to a table: 128 MB of
/// them.
const MORE_CELLS: usize = 16 << 20;

/// The longest text a fix keeps to fill in empty cells with, in bytes. A
/// longer one is found again each time.
const MOST_KEPT: usize = 256;

/// The fixes made on the CSV b, in order, and the fixes with what each
/// changed and filled in. No fixes, or a table that can't be read, gives b back
/// as it is.
/// The error says that the fixes would make the table too large.
///
/// It holds the table as a [`Grid`], its text and eight bytes for each cell,
/// and what it makes of it, at most [`MAX_FIXED_BYTES`].
pub fn apply(b: &[u8], fixes: &[Fix]) -> Result<(Vec<u8>, Vec<Fix>), String> {
    let mut out = fixes.to_vec();
    if fixes.is_empty() {
        return Ok((b.to_vec(), out));
    }
    let mut r = csv::Reader::new(b);
    r.lazy_quotes = true;
    // As the table is read everywhere else: its columns and cells may have
    // spaces beside them in the file.
    r.trim_leading_space = true;
    let Some(mut t) = Grid::read(r).ok().filter(|t| !t.is_empty()) else {
        return Ok((b.to_vec(), out));
    };
    let most = t.cells() + MORE_CELLS;
    for f in &mut out {
        let col = t.row(HEADER).position(|h| h.trim() == f.column);
        f.changed = match (f.kind.as_str(), col) {
            ("duplicates", _) => dedupe(&mut t),
            ("spellings", Some(col)) => spellings(&mut t, col),
            ("code", Some(col)) => codes(&mut t, col, &f.values),
            ("fill", Some(col)) => {
                let known = f.values.first().filter(|v| filled(v)).cloned();
                let (with, changed) = fill(&mut t, col, known, most).ok_or_else(too_large)?;
                f.values = with.filter(|v| v.len() <= MOST_KEPT).into_iter().collect();
                changed
            }
            ("drop", Some(col)) => {
                t.drop_column(col);
                count(rows_of(&t).len())
            }
            _ => 0,
        };
    }
    let mut csv = String::with_capacity(b.len() + b.len() / 16);
    for row in 0..t.len() {
        for (n, v) in t.row(row).enumerate() {
            csv::write_cell(&mut csv, n, v);
            if csv.len() > MAX_FIXED_BYTES {
                return Err(too_large());
            }
        }
        csv.push('\n');
    }
    Ok((csv.into_bytes(), out))
}

/// Why a table can't have its fixes. It is about what comes of them and not
/// about one of them, and is said of rows read again too, so it has no
/// [`ERR_BAD`] before it.
fn too_large() -> String {
    "filling in the empty cells would make the table too large. Leave out a column instead, or fill in fewer".to_owned()
}

/// The row of a [`Grid`] read from a CSV that names its columns.
const HEADER: usize = 0;

/// The rows after the header.
fn rows_of(t: &Grid) -> std::ops::Range<usize> {
    HEADER + 1..t.len()
}

fn count(n: usize) -> i64 {
    i64::try_from(n).unwrap_or(i64::MAX)
}

/// A row's cell col, or "" when the row is short.
fn cell(row: &[String], col: usize) -> &str {
    row.get(col).map_or("", String::as_str)
}

fn filled(v: &str) -> bool {
    !v.trim().is_empty()
}

/// How spellings tell values apart, without case and with the spaces evened
/// out.
pub fn key(v: &str) -> String {
    go_lower(v).split_whitespace().collect::<Vec<_>>().join(" ")
}

/// Tells copies of a row, keeping the [`Key`] of each.
#[derive(Default)]
struct Copies {
    keys: Keys,
    seen: HashSet<Key>,
}

impl Copies {
    /// Whether no row shown before is the same.
    fn first<'a>(&mut self, row: impl Iterator<Item = &'a str>) -> bool {
        self.seen.insert(self.keys.of(row))
    }
}

fn dedupe(t: &mut Grid) -> i64 {
    let mut copies = Copies::default();
    let before = t.len();
    t.retain(|t, row| row == HEADER || copies.first(t.row(row)));
    count(before - t.len())
}

/// Whether a value that n cells have wins over the best one so far: the one
/// that more have, a tie going to the one that sorts first. That is Go's loops
/// over a map with that rule.
fn wins(v: &str, n: usize, best: Option<(&str, usize)>) -> bool {
    best.is_none_or(|(b, bn)| n > bn || n == bn && v < b)
}

fn spellings(t: &mut Grid, col: usize) -> i64 {
    // How many cells have each value, and where its text is.
    let mut counts: HashMap<&str, (usize, Span)> = HashMap::new();
    for row in rows_of(t) {
        let at = t.at(row, col);
        let v = t.text(at);
        if filled(v) {
            counts.entry(v).or_insert((0, at)).0 += 1;
        }
    }
    let mut best: HashMap<String, (usize, Span)> = HashMap::new();
    for (v, &(n, at)) in &counts {
        let k = key(v);
        let b = best.get(&k).map(|&(n, at)| (t.text(at), n));
        if wins(v, n, b) {
            best.insert(k, (n, at));
        }
    }
    let to: HashMap<&str, Span> = counts
        .keys()
        .filter_map(|&v| {
            let (_, at) = best.get(&key(v))?;
            (t.text(*at) != v).then_some((v, *at))
        })
        .collect();
    let changes: Vec<(usize, Span)> = rows_of(t)
        .filter_map(|row| Some((row, *to.get(t.cell(row, col))?)))
        .collect();
    for &(row, to) in &changes {
        t.put(row, col, to);
    }
    count(changes.len())
}

fn wanted(values: &[String]) -> Vec<f64> {
    values.iter().filter_map(|v| number(v)).collect()
}

fn codes(t: &mut Grid, col: usize, values: &[String]) -> i64 {
    let want = wanted(values);
    let mut changed = 0;
    for row in rows_of(t) {
        if number(t.cell(row, col)).is_some_and(|x| want.contains(&x)) {
            t.put(row, col, Span::default());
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

/// The usual value of a column: the middle one of its numbers, or what most of
/// its cells have. None when they are all empty.
fn usual(t: &Grid, col: usize) -> Option<String> {
    let mut nums = Vec::new();
    let mut counts: HashMap<&str, usize> = HashMap::new();
    let mut numbers = true;
    for row in rows_of(t) {
        let v = t.cell(row, col).trim();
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
        return None;
    }
    if numbers {
        nums.sort_by(go_cmp);
        let h = nums.len() / 2;
        let m = if nums.len() % 2 == 0 {
            (nums.get(h - 1).copied().unwrap_or(0.0) + nums.get(h).copied().unwrap_or(0.0)) / 2.0
        } else {
            nums.get(h).copied().unwrap_or(0.0)
        };
        return Some(format_f(m));
    }
    let mut usual: Option<(&str, usize)> = None;
    for (&v, &n) in &counts {
        if wins(v, n, usual) {
            usual = Some((v, n));
        }
    }
    usual.map(|(v, _)| v.to_owned())
}

/// Fills in the empty cells of a column, with its usual value unless one is
/// known. Gives that value and how many cells got it, and None when it would
/// take the table past `most` cells, for rows too short to have one get those
/// before it too.
fn fill(
    t: &mut Grid,
    col: usize,
    known: Option<String>,
    most: usize,
) -> Option<(Option<String>, i64)> {
    let Some(with) = known.or_else(|| usual(t, col)) else {
        return Some((None, 0));
    };
    let at = t.add(&with)?;
    let mut changed = 0;
    for row in rows_of(t) {
        if filled(t.cell(row, col)) {
            continue;
        }
        t.widen(row, col + 1, most)?;
        t.put(row, col, at);
        changed += 1;
    }
    Some((Some(with), changed))
}

/// What a profile found, whose rows people want to see.
#[derive(Clone, Debug, Default)]
pub struct Match {
    pub kind: String,
    pub column: String,
    pub values: Vec<String>,
}

pub fn matchable(kind: &str) -> bool {
    matches!(
        kind,
        "duplicates" | "empty" | "code" | "variants" | "future"
    )
}

/// Picks the rows of a table that a [`Match`] is about, shown to it one at a
/// time, so nobody has to hold them all.
pub struct Picker {
    col: usize,
    by: By,
}

/// What a row is picked for.
enum By {
    /// It is the same as one before it.
    Copies(Copies),
    /// It has no value in the column.
    Empty,
    /// It has one of these numbers there.
    Codes(Vec<f64>),
    /// Its value there is written in more than one way: the first way each
    /// was, None once there is another.
    Variants(HashMap<String, Option<String>>),
    /// Its date there is after this one.
    Future(String),
}

impl Picker {
    /// A date after today (as "2006-01-02") is in the future.
    pub fn new(header: &[String], m: &Match, today: &str) -> Result<Picker, String> {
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
        let by = match m.kind.as_str() {
            "duplicates" => By::Copies(Copies::default()),
            "empty" => By::Empty,
            "code" => By::Codes(wanted(&m.values)),
            "variants" => By::Variants(HashMap::new()),
            _ => By::Future(today.to_owned()),
        };
        Ok(Picker { col, by })
    }

    /// Whether every row has to be [seen](Picker::see) before the first can be
    /// picked.
    pub fn looks_first(&self) -> bool {
        matches!(self.by, By::Variants(_))
    }

    /// Looks at a row before any is picked. It keeps each different value of
    /// the column once.
    pub fn see(&mut self, row: &[String]) {
        let By::Variants(ways) = &mut self.by else {
            return;
        };
        let v = cell(row, self.col);
        if !filled(v) {
            return;
        }
        match ways.entry(key(v)) {
            Entry::Vacant(way) => {
                way.insert(Some(v.to_owned()));
            }
            Entry::Occupied(mut way) => {
                if way.get().as_deref().is_some_and(|w| w != v) {
                    way.insert(None);
                }
            }
        }
    }

    /// Whether the next row, in the table's order, is one of them.
    pub fn picks(&mut self, row: &[String]) -> bool {
        let v = cell(row, self.col);
        match &mut self.by {
            By::Copies(copies) => !copies.first(row.iter().map(String::as_str)),
            By::Empty => plain::empty(v),
            By::Codes(want) => number(v).is_some_and(|x| want.contains(&x)),
            By::Variants(ways) => filled(v) && ways.get(&key(v)).is_some_and(Option::is_none),
            By::Future(today) => {
                let v = v.trim().as_bytes();
                v.len() >= 10
                    && v.get(..10).is_some_and(|d| d > today.as_bytes())
                    && v.get(4) == Some(&b'-')
            }
        }
    }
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

    /// Whether a table has what Go's fixes took for a part of its names and
    /// cells, though everything else that read the table did not: a byte order
    /// mark, or a space before a cell.
    fn spaced(text: &str) -> bool {
        text.starts_with(['\u{feff}', ' ']) || text.contains(", ") || text.contains("\n ")
    }

    /// testdata/tables.json holds Go's own checks and fixes of 264 sets
    /// of fixes on the tables there.
    #[test]
    fn fixes_are_made() {
        // Go filled in the usual value anew each time, whatever it was told.
        let forget = |fixes: &mut [Fix]| {
            let fills = fixes.iter_mut().filter(|f| f.kind == "fill");
            fills.for_each(|f| f.values.clear());
        };
        let all: Value = serde_json::from_str(include_str!("../testdata/tables.json")).unwrap();
        let mut bad = Vec::new();
        for (n, c) in all["fixes"].as_array().unwrap().iter().enumerate() {
            let text = text_of(&all, c);
            if spaced(text) {
                continue;
            }
            let mut fs = fixes(&c["Fixes"]);
            let header = sample_header(text);
            let got = check(&fs, &header, c["Answer"].as_str().unwrap())
                .err()
                .unwrap_or_default();
            if got != c["Check"].as_str().unwrap() {
                bad.push(format!("#{n}: check {got:?} want {:?}", c["Check"]));
            }
            forget(&mut fs);
            let (out, mut done) = apply(text.as_bytes(), &fs).unwrap();
            forget(&mut done);
            if hash(&out) != c["OutHash"].as_str().unwrap() {
                bad.push(format!(
                    "#{n}: out {:?}\n   want {:?}",
                    String::from_utf8_lossy(&out),
                    c["Out"]
                ));
            }
            let mut want = fixes(&c["Done"]);
            forget(&mut want);
            if done != want {
                bad.push(format!("#{n}: done {done:?} want {want:?}"));
            }
        }
        assert!(bad.is_empty(), "{} differ:\n{}", bad.len(), bad.join("\n"));
    }

    /// A name is found, and a cell read, as the page shows them: a fix that
    /// changes nothing while the page says it was made would leave the column
    /// that gives the answer away in what models learn from.
    #[test]
    fn fixes_find_what_the_table_is_read_as() {
        let fix = |kind: &str, column: &str, values: &[&str]| Fix {
            kind: kind.into(),
            column: column.into(),
            values: values.iter().map(|v| (*v).to_owned()).collect(),
            changed: 0,
        };
        let plain = "name,age,city,ok\nAnn,-999,\"Paris, FR\",y\nBo,,Rome,n\n";
        let ways = [
            plain.to_owned(),
            "name, age, city , ok\nAnn, -999, \"Paris, FR\", y\nBo, , Rome, n\n".to_owned(),
            format!("\u{feff}{plain}"),
            format!("\u{feff}{}", plain.replacen("name", "\"name\"", 1)),
        ];
        for text in &ways {
            let made = |f: Fix| {
                check(std::slice::from_ref(&f), &sample_header(text), "ok").unwrap();
                let (out, done) = apply(text.as_bytes(), &[f]).unwrap();
                let mut out = String::from_utf8(out).unwrap();
                if text.contains("city ") {
                    out = out.replace("city ", "city");
                }
                (out, done[0].changed)
            };
            let want = "name,city,ok\nAnn,\"Paris, FR\",y\nBo,Rome,n\n";
            assert_eq!(
                made(fix("drop", "age", &[])),
                (want.to_owned(), 2),
                "{text}"
            );
            let want = plain.replace("-999", "");
            assert_eq!(made(fix("code", "age", &["-999"])), (want, 1), "{text}");
            let want = plain.replace("Bo,,", "Bo,-999,");
            assert_eq!(made(fix("fill", "age", &[])), (want, 1), "{text}");
            let want = "age,city,ok\n-999,\"Paris, FR\",y\n,Rome,n\n";
            assert_eq!(
                made(fix("drop", "name", &[])),
                (want.to_owned(), 2),
                "{text}"
            );
        }
    }

    /// The usual value of a column may be as long as the file: put in every
    /// empty cell, it would be gigabytes.
    #[test]
    fn filling_in_more_than_a_table_may_hold_is_refused() {
        let fill = [Fix {
            kind: "fill".into(),
            column: "a".into(),
            ..Fix::default()
        }];
        let long = "x".repeat(1 << 20);
        let table = |empty: usize| format!("a,b\n{long},1\n{}", ",2\n".repeat(empty));
        let (out, done) = apply(table(3).as_bytes(), &fill).unwrap();
        assert_eq!((out.len() >> 20, done[0].changed), (4, 3));
        assert!(done[0].values.is_empty());
        let e = apply(table(150).as_bytes(), &fill).unwrap_err();
        assert_eq!(e, too_large());
    }

    /// A row too short for the cell filled in gets those before it too.
    #[test]
    fn short_rows_get_only_so_many_cells() {
        let table = || Grid::read(csv::Reader::new(b"a,b,c\n1,2,3\n4\n5\n")).unwrap();
        let cells = table().cells();
        let with = Some("3".to_owned());
        assert_eq!(fill(&mut table(), 2, None, cells + 6), Some((with, 2)));
        assert_eq!(fill(&mut table(), 2, None, cells + 5), None);
    }

    /// Rows that come later move the usual value, but not the rows there are:
    /// which of them a model learned from is told by what they hold.
    #[test]
    fn what_is_filled_in_stays_when_more_rows_come() {
        let fill = |column: &str| Fix {
            kind: "fill".into(),
            column: column.into(),
            ..Fix::default()
        };
        let text = |b: Vec<u8>| String::from_utf8(b).unwrap();
        let came = "width,kind\n1,pear\n,\n3,pear\n";
        let more = format!("{came}9,fig\n8,fig\n7,fig\n,\n");
        let new = [fill("width"), fill("kind")];
        let (first, made) = apply(came.as_bytes(), &new).unwrap();
        let first = text(first);
        assert_eq!(first, "width,kind\n1,pear\n2,pear\n3,pear\n");
        assert_eq!(
            (&*made[0].values, &*made[1].values),
            (&["2".to_owned()][..], &["pear".to_owned()][..])
        );
        // As the database keeps them.
        let kept = fixes_of(&fixes_json(&made));
        let (then, again) = apply(more.as_bytes(), &kept).unwrap();
        assert_eq!(text(then), format!("{first}9,fig\n8,fig\n7,fig\n2,pear\n"));
        assert_eq!((again[0].changed, &again[0].values), (2, &made[0].values));
        // Made anew, it is the usual value there is now.
        let (anew, _) = apply(more.as_bytes(), &new).unwrap();
        assert!(text(anew).contains("\n7,fig\n7,fig\n"));
    }

    /// Every row that m picks of these.
    fn rows(
        header: &[String],
        rows: &[Vec<String>],
        m: &Match,
        today: &str,
    ) -> Result<Vec<Vec<String>>, String> {
        let mut picker = Picker::new(header, m, today)?;
        if picker.looks_first() {
            rows.iter().for_each(|r| picker.see(r));
        }
        let picked = rows.iter().filter(|r| picker.picks(r));
        Ok(picked.cloned().collect())
    }

    /// Go's `strings.Join(row, "\x1f")`.
    fn row_key(row: &[String]) -> String {
        row.join("\u{1f}")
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
    fn rows_are_picked() {
        let all: Value = serde_json::from_str(include_str!("../testdata/tables.json")).unwrap();
        let mut bad = Vec::new();
        for (n, c) in all["rows"].as_array().unwrap().iter().enumerate() {
            let text = text_of(&all, c);
            if text.starts_with('\u{feff}') {
                // Go kept the mark as part of the first name.
                continue;
            }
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
