// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! A table of examples: with package leak, which tells a number column that
//! gives the answer away.

use std::cmp::Ordering;
use std::collections::HashMap;
use std::sync::LazyLock;

use crate::csv;
use crate::dates;
use crate::many::Many;
use crate::schema::{self, Column, Detector};
use crate::text::go_quote;

pub const MAX_ROWS: usize = 1_000_000;
pub const MAX_FEATURES: usize = 1000;
pub const MAX_CLASSES: usize = 1000;
pub const MIN_ROWS: usize = 10;
pub const MAX_TABLE_BYTES: usize = 64 << 20;
pub const MAX_DISTINCT: usize = 1001;
const MIN_BLANK: usize = 5;
const LEAK_ROWS: usize = 50_000;

static TIME_WORDS: LazyLock<Option<regex::Regex>> = LazyLock::new(|| {
    regex::Regex::new(
        r"date|time|^day$|^week$|^month$|period|created|closed|ordered|_at$|tanggal|tgl",
    )
    .ok()
});

/// Whether a column's name says that it holds when each row happened.
pub fn names_a_time(column: &str) -> bool {
    let words = TIME_WORDS.as_ref();
    words.is_some_and(|r| r.is_match(&schema::go_lower(column)))
}

/// How full and readable one input column is.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Profile {
    pub empty: usize,
    pub unreadable: usize,
    pub words: f64,
    /// It is text, but of long codes that come back rather than of words.
    pub codes: bool,
    /// How many different values there are, counted up to MAX_DISTINCT.
    pub distinct: usize,
    /// About how many there are beyond that too.
    pub values: usize,
    pub tells_answer: bool,
    /// How much a number goes along with an answer that is one too, from 0 to 1
    /// for always in step, whichever way.
    pub follows: f64,
}

/// A table as [`read_table`] finds it. [`Table::numbers`] gives the numbers
/// its rows become.
#[derive(Debug, Default)]
pub struct Table {
    pub header: Vec<String>,
    pub target: String,
    pub columns: Vec<Column>,
    pub features: Vec<String>,
    /// The answer's values in order, or None when there are more than
    /// MAX_CLASSES of them.
    pub classes: Option<Vec<String>>,
    pub numeric: bool,
    /// The numbers of every row end to end, as many for each as `features`,
    /// when it was read with [`parse_table`]; else empty.
    pub x: Vec<f32>,
    pub y: Vec<i32>,
    pub v: Vec<f32>,
    pub photos: Vec<String>,
    pub rows: usize,
    pub profile: Vec<Profile>,
    pub answers: HashMap<String, usize>,
    pub skipped: usize,
    pub date_column: String,
    pub when: Vec<i64>,
    pub date_columns: Vec<String>,
    pub date_picked: String,
}

/// What a dataset row says about a parsed table.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Described {
    pub rows: i64,
    pub features: Vec<String>,
    pub labels: Vec<String>,
    pub target: String,
    pub input_shape: Vec<i64>,
    pub columns: Vec<Column>,
    pub number_target: bool,
    pub skipped: i64,
}

impl Table {
    pub fn describe(&self) -> Described {
        let n = i64::try_from(self.features.len()).unwrap_or(0);
        let input_shape = if schema::photo_column(&self.columns).is_some() {
            vec![schema::PHOTO_PIXELS + n]
        } else {
            vec![n]
        };
        Described {
            rows: i64::try_from(self.rows).unwrap_or(0),
            features: self.features.clone(),
            labels: self.classes.clone().unwrap_or_default(),
            target: self.target.clone(),
            input_shape,
            columns: self.columns.clone(),
            number_target: self.numeric,
            skipped: i64::try_from(self.skipped).unwrap_or(0),
        }
    }

    /// The numbers of the rows at these places among those with an answer,
    /// lowest first, end to end. b is the CSV the table was read from.
    ///
    /// They take four bytes for each feature of each row asked for. A column
    /// of text alone has a thousand features, so all the rows of a table of
    /// a few megabytes can be gigabytes: ask for no more rows than are
    /// needed, or than there is memory for.
    pub fn numbers(&self, b: &[u8], rows: impl ExactSizeIterator<Item = usize>) -> Vec<f32> {
        let many = rows.len().min(self.rows);
        let mut x = Vec::with_capacity(many * self.features.len());
        self.encode(b, rows, |columns, cells| {
            schema::encode_row(&mut x, columns, cells, |_| {});
        });
        x
    }

    /// Gives f the numbers of each of these rows in turn, as
    /// [`Table::numbers`] would, holding one row's at a time.
    pub fn each_numbers(
        &self,
        b: &[u8],
        rows: impl Iterator<Item = usize>,
        mut f: impl FnMut(&[f32]),
    ) {
        let mut x = Vec::with_capacity(self.features.len());
        self.encode(b, rows, |columns, cells| {
            x.clear();
            schema::encode_row(&mut x, columns, cells, |_| {});
            f(&x);
        });
    }

    /// Gives f the columns and the cells of each of these rows.
    fn encode(
        &self,
        b: &[u8],
        rows: impl Iterator<Item = usize>,
        mut f: impl FnMut(&[Column], &[String]),
    ) {
        let mut rows = rows.peekable();
        let width = self.header.len();
        let ti = self.header.iter().position(|h| *h == self.target);
        let (mut row, mut skipped) = (0, 0);
        // Reading the table went through all of b, so nothing here breaks.
        let _ = each_row(b, width, ti.unwrap_or(width), &mut skipped, |cells, _| {
            if rows.next_if_eq(&row).is_some() {
                f(&self.columns, cells);
            }
            row += 1;
            Ok(())
        });
    }

    /// The input column that says when each row happened, and the ones a
    /// person may pick from.
    fn pick_date(&mut self, known: &[Column]) -> Option<usize> {
        let named = |c: &Column| names_a_time(&c.name);
        let mut dates = 0;
        for c in &self.columns {
            if c.kind == schema::DATE || c.kind != schema::NUMBER && named(c) {
                self.date_columns.push(c.name.clone());
            }
            if c.kind == schema::DATE {
                dates += 1;
            }
        }
        if let Some(c) = known.iter().find(|c| c.when) {
            self.date_picked = c.name.clone();
            if let Some(j) = self.columns.iter().position(|x| x.name == c.name) {
                if let Some(col) = self.columns.get_mut(j) {
                    col.when = true;
                }
                if !self.date_columns.contains(&c.name) {
                    self.date_columns.push(c.name.clone());
                }
                return Some(j);
            }
        }
        let date = self
            .columns
            .iter()
            .position(|c| c.kind == schema::DATE && named(c))
            .or_else(|| {
                self.columns
                    .iter()
                    .position(|c| c.kind != schema::NUMBER && named(c))
            });
        if date.is_none() && dates == 1 {
            return self.columns.iter().position(|c| c.kind == schema::DATE);
        }
        date
    }

    fn number_leaks(&mut self, nums: &[Option<Vec<f32>>], rows: &[usize]) {
        let classes = self.classes.as_ref().map_or(0, Vec::len);
        let two = !self.y.is_empty() && classes == 2;
        let ys: Option<Vec<f64>> = (self.numeric && !self.v.is_empty()).then(|| {
            rows.iter()
                .map(|&i| f64::from(self.v.get(i).copied().unwrap_or(0.0)))
                .collect()
        });
        for (j, xs) in nums.iter().enumerate() {
            let Some(xs) = xs else { continue };
            let Some(p) = self.profile.get(j) else {
                continue;
            };
            if p.tells_answer {
                continue;
            }
            let xs: Vec<f64> = xs.iter().map(|&x| f64::from(x)).collect();
            let (mut tells, mut follows) = (false, 0.0);
            if two {
                let is: Vec<bool> = rows
                    .iter()
                    .map(|&i| self.y.get(i).copied() == Some(1))
                    .collect();
                tells = cut(&xs, &is);
            }
            if !tells {
                if let Some(ys) = &ys {
                    follows = in_step(&xs, ys);
                    tells = follows >= STEPS;
                }
            }
            if let Some(p) = self.profile.get_mut(j) {
                p.tells_answer = tells;
                p.follows = follows;
            }
        }
    }
}

/// The rows of a CSV after its header, as ParseTable reads them: each
/// with an answer gives its input cells and the answer; one without is
/// skipped and counted. It holds one row at a time.
fn each_row(
    b: &[u8],
    width: usize,
    ti: usize,
    skipped: &mut usize,
    mut f: impl FnMut(&[String], &str) -> Result<(), String>,
) -> Result<(), String> {
    let mut r = csv::Reader::new(b);
    r.trim_leading_space = true;
    r.fields_per_record = 0;
    if r.read_each(|_, _| {}) != csv::Step::Record {
        return Ok(());
    }
    // A record with more or fewer cells than the header is broken, so every
    // row fills all of these again.
    let mut cells = vec![String::new(); width.saturating_sub(1)];
    let mut answer = String::new();
    let mut line = 2;
    loop {
        let step = r.read_each(|i, field| {
            let cell = match i.cmp(&ti) {
                Ordering::Less => cells.get_mut(i),
                Ordering::Equal => Some(&mut answer),
                Ordering::Greater => cells.get_mut(i - 1),
            };
            if let Some(cell) = cell {
                field.trim().clone_into(cell);
            }
        });
        match step {
            csv::Step::End => return Ok(()),
            csv::Step::Broken(e) => return Err(format!("line {line}: {e}")),
            csv::Step::Record => {}
        }
        line += 1;
        if answer.is_empty() {
            *skipped += 1;
            continue;
        }
        f(&cells, &answer)?;
    }
}

/// [`read_table`] with the numbers of every row, for a table known to be
/// small: they can take many times the memory of the file (see
/// [`Table::numbers`]).
pub fn parse_table(
    b: &[u8],
    target: &str,
    hints: &HashMap<String, String>,
    known: &[Column],
) -> Result<Table, String> {
    let mut t = read_table(b, target, hints, known)?;
    t.x = t.numbers(b, 0..t.rows);
    Ok(t)
}

/// A CSV with a header row, `target` naming the answer column (the last when
/// empty), `hints` giving a column's kind, `known` the columns as tidy or an
/// earlier read found them. The error is what follows Go's "training: bad
/// table: ".
///
/// It makes no row's numbers. What it takes beside the file is some different
/// cells of each column, [`MAX_DISTINCT`] or so of at most [`MAX_FEATURES`],
/// their numbers in up to [`LEAK_ROWS`] rows, and the answer of every row.
pub fn read_table(
    b: &[u8],
    target: &str,
    hints: &HashMap<String, String>,
    known: &[Column],
) -> Result<Table, String> {
    let mut r = csv::Reader::new(b);
    r.trim_leading_space = true;
    let header: Vec<String> = match r.read_most(MAX_FEATURES + 2) {
        csv::Read::Record(h) => h.iter().map(|h| h.trim().to_owned()).collect(),
        _ => return Err("the first row must name the columns".into()),
    };
    if header.len() < 2 {
        return Err("a table needs at least one column to read and one answer column".into());
    }
    if header.len() > MAX_FEATURES + 1 {
        return Err(format!("at most {} columns", MAX_FEATURES + 1));
    }
    let mut seen = std::collections::HashSet::new();
    for h in &header {
        if h.is_empty() {
            return Err("every column needs a name in the first row".into());
        }
        if !seen.insert(h.as_str()) {
            return Err(format!("two columns are called {}", go_quote(h)));
        }
    }
    let ti = if target.is_empty() {
        header.len() - 1
    } else {
        header
            .iter()
            .position(|h| h == target)
            .ok_or_else(|| format!("there is no column called {}", go_quote(target)))?
    };
    let mut t = Table {
        target: header.get(ti).cloned().unwrap_or_default(),
        header: header.clone(),
        ..Table::default()
    };
    let mut inputs = header.clone();
    inputs.remove(ti);
    let width = header.len();

    // First pass: the columns, and the answers.
    let mut detect = Detector::new(&inputs, hints);
    let reads: HashMap<&str, &Column> = known
        .iter()
        .filter(|c| !c.reads.is_empty())
        .map(|c| (c.name.as_str(), c))
        .collect();
    let mut empty = vec![0usize; inputs.len()];
    t.numeric = true;
    let mut class_of: Option<HashMap<String, i32>> = Some(HashMap::new());
    let mut first: Vec<String> = Vec::new();
    let mut ids: Vec<i32> = Vec::new();
    let mut skipped = 0;
    {
        let (rows, numeric, v, answers) = (&mut t.rows, &mut t.numeric, &mut t.v, &mut t.answers);
        each_row(b, width, ti, &mut skipped, |cells, answer| {
            if *rows >= MAX_ROWS {
                return Err(format!("at most {MAX_ROWS} rows"));
            }
            *rows += 1;
            for (j, c) in cells.iter().enumerate() {
                detect.add(j, c);
                if c.is_empty() {
                    if let Some(e) = empty.get_mut(j) {
                        *e += 1;
                    }
                }
            }
            if *numeric {
                match schema::parse_number(answer) {
                    Some(f) => v.push(f as f32),
                    None => {
                        *numeric = false;
                        v.clear();
                    }
                }
            }
            if let Some(n) = answers.get_mut(answer) {
                *n += 1;
            } else if answers.len() <= MAX_CLASSES {
                answers.insert(answer.to_owned(), 1);
            }
            if let Some(co) = &mut class_of {
                let c = match co.get(answer) {
                    Some(&c) => c,
                    None if co.len() == MAX_CLASSES => {
                        class_of = None;
                        first.clear();
                        ids.clear();
                        return Ok(());
                    }
                    None => {
                        let c = i32::try_from(first.len()).unwrap_or(i32::MAX);
                        first.push(answer.to_owned());
                        co.insert(answer.to_owned(), c);
                        c
                    }
                };
                ids.push(c);
            }
            Ok(())
        })?;
    }
    if t.rows < MIN_ROWS {
        return Err(format!(
            "at least {MIN_ROWS} rows with an answer are needed to learn anything"
        ));
    }
    t.columns = detect.columns(|add| {
        let mut s = 0;
        let _ = each_row(b, width, ti, &mut s, |cells, _| {
            for (j, c) in cells.iter().enumerate() {
                add(j, c);
            }
            Ok(())
        });
    });
    let codes = detect.codes();
    drop(detect);
    if !reads.is_empty() {
        for (j, c) in t.columns.iter_mut().enumerate() {
            let k = reads.get(c.name.as_str());
            c.reads = k
                .map(|k| k.reads.clone())
                .filter(|r| !r.is_empty())
                .unwrap_or_else(|| "usual".to_owned());
            let e = empty.get(j).copied().unwrap_or(0);
            c.blank = (c.kind == schema::NUMBER || c.kind == schema::YES_NO)
                && e < t.rows
                && (k.is_some_and(|k| k.blank) || e >= MIN_BLANK && e * 100 >= t.rows);
        }
    }
    let photos = schema::photo_column(&t.columns);
    if let Some(p) = photos {
        if t.columns
            .iter()
            .skip(p + 1)
            .any(|c| c.kind == schema::PHOTO)
        {
            return Err("only one photo column per row works here".into());
        }
    }
    t.features = schema::features(&t.columns);
    if t.features.len() > schema::MAX_WIDTH {
        return Err(format!(
            "the columns make {} numbers per row; at most {}. Leave out some text or category columns",
            t.features.len(),
            schema::MAX_WIDTH
        ));
    }

    // The answer: a class, a number, or both.
    if t.answers.len() < 2 {
        return Err(format!(
            "the {} column has only one value, so there is nothing to tell apart",
            go_quote(&t.target)
        ));
    }
    if t.answers.len() <= MAX_CLASSES {
        let mut classes: Vec<String> = t.answers.keys().cloned().collect();
        classes.sort();
        let rank: Vec<i32> = first
            .iter()
            .map(|a| {
                classes
                    .binary_search(a)
                    .map_or(0, |i| i32::try_from(i).unwrap_or(0))
            })
            .collect();
        t.y = ids
            .iter()
            .map(|&c| {
                usize::try_from(c)
                    .ok()
                    .and_then(|c| rank.get(c))
                    .copied()
                    .unwrap_or(0)
            })
            .collect();
        t.classes = Some(classes);
    }

    // Second pass: how full each column is, and what its numbers say.
    let ncols = t.columns.len();
    t.profile = vec![Profile::default(); ncols];
    for ((p, c), codes) in t.profile.iter_mut().zip(&t.columns).zip(codes) {
        p.codes = codes && c.kind == schema::TEXT;
    }
    let mut words = vec![0usize; ncols];
    let has_y = !t.y.is_empty();
    let mut distinct: Vec<Option<HashMap<String, i32>>> = Vec::with_capacity(ncols);
    for (j, c) in t.columns.iter().enumerate() {
        distinct.push(Some(HashMap::new()));
        if has_y && (c.kind == schema::CATEGORY || c.kind == schema::YES_NO) {
            if let Some(p) = t.profile.get_mut(j) {
                p.tells_answer = true;
            }
        }
    }
    let mut many: Vec<Option<Many>> = (0..ncols).map(|_| None).collect();
    let date = t.pick_date(known);
    let stride = 1.max(t.rows.div_ceil(LEAK_ROWS));
    let kept = t.rows.div_ceil(stride);
    let mut nums: Vec<Option<Vec<f32>>> = t
        .columns
        .iter()
        .map(|c| {
            let look = c.kind == schema::NUMBER && (has_y || t.numeric);
            look.then(|| Vec::with_capacity(kept))
        })
        .collect();
    let mut leak_rows = Vec::with_capacity(kept);
    let mut one = Vec::with_capacity(2);
    let (mut dated, mut filled) = (0usize, 0usize);
    let mut row = 0usize;
    let mut skipped2 = 0;
    {
        let Table {
            columns,
            profile,
            y,
            photos: photo_cells,
            when,
            ..
        } = &mut t;
        each_row(b, width, ti, &mut skipped2, |cells, _| {
            if let Some(d) = date {
                let mut at = 0;
                let v = cells.get(d).map(|v| v.trim()).unwrap_or("");
                if !v.is_empty() {
                    filled += 1;
                    if let Some(t) = dates::parse_date(v) {
                        at = t.unix();
                        dated += 1;
                    }
                }
                when.push(at);
            }
            for (j, v) in cells.iter().enumerate() {
                let Some(p) = profile.get_mut(j) else {
                    continue;
                };
                if v.is_empty() {
                    p.empty += 1;
                } else if columns.get(j).is_some_and(|c| c.kind == schema::TEXT) {
                    words[j] += schema::count_words(v);
                }
                if v.is_empty() {
                    continue;
                }
                let Some(seen) = distinct.get_mut(j).and_then(Option::as_mut) else {
                    if let Some(many) = many.get_mut(j).and_then(Option::as_mut) {
                        many.add(v);
                    }
                    continue;
                };
                let yr = y.get(row).copied().unwrap_or(-1);
                match seen.get(v.as_str()).copied() {
                    None if seen.len() >= MAX_DISTINCT => {
                        let all = many[j].insert(Many::default());
                        seen.keys().for_each(|v| all.add(v));
                        all.add(v);
                        distinct[j] = None;
                        p.tells_answer = false;
                    }
                    None => {
                        let class = if p.tells_answer { yr } else { -1 };
                        seen.insert(v.clone(), class);
                    }
                    Some(class) if p.tells_answer && class != yr => {
                        seen.insert(v.clone(), -1);
                        p.tells_answer = false;
                    }
                    Some(_) => {}
                }
            }
            if let Some(p) = photos {
                photo_cells.push(cells.get(p).cloned().unwrap_or_default());
            }
            let kept = row.is_multiple_of(stride);
            if kept {
                leak_rows.push(row);
            }
            // Only the number columns are read as numbers here, one at a time:
            // a row of text or categories would make thousands.
            let each = columns.iter().zip(cells).zip(profile.iter_mut());
            for (((c, v), p), nums) in each.zip(&mut nums) {
                if c.kind != schema::NUMBER {
                    continue;
                }
                one.clear();
                let mut unread = false;
                let (c, cell) = (std::slice::from_ref(c), std::slice::from_ref(v));
                schema::encode_row(&mut one, c, cell, |_| unread = true);
                p.unreadable += usize::from(unread);
                if let Some(nums) = nums.as_mut().filter(|_| kept) {
                    let number = one.first().filter(|_| !v.is_empty() && !unread);
                    nums.push(number.copied().unwrap_or(f32::NAN));
                }
            }
            row += 1;
            Ok(())
        })?;
    }
    t.skipped = skipped2;
    for (j, c) in t.columns.iter().enumerate() {
        let Some(p) = t.profile.get_mut(j) else {
            continue;
        };
        let n = t.rows - p.empty;
        if c.kind == schema::TEXT && n > 0 {
            p.words = words[j] as f64 / n as f64;
        }
        p.distinct = distinct[j].as_ref().map_or(MAX_DISTINCT, HashMap::len);
        let all = many[j].as_ref().map_or(0, Many::count);
        p.values = all.max(p.distinct);
        if p.tells_answer && (p.distinct < 2 || p.distinct * 2 > n || n < 20) {
            p.tells_answer = false;
        }
    }
    t.number_leaks(&nums, &leak_rows);
    match date {
        Some(d) if filled > 0 && dated * 10 >= filled * 9 && dated * 2 >= t.rows => {
            t.date_column = t.columns.get(d).map(|c| c.name.clone()).unwrap_or_default();
        }
        _ => t.when.clear(),
    }
    Ok(t)
}

/// One cut-off of xs splits ys right for 99.5% of the rows, while both answers
/// are common.
pub fn cut(xs: &[f64], ys: &[bool]) -> bool {
    let mut idx = Vec::with_capacity(xs.len());
    let mut yes = 0usize;
    for (i, &x) in xs.iter().enumerate() {
        if i >= ys.len() || x.is_nan() {
            continue;
        }
        idx.push(i);
        if ys[i] {
            yes += 1;
        }
    }
    let n = idx.len();
    if n < 200 || (yes as f64) < 0.05 * n as f64 || ((n - yes) as f64) < 0.05 * n as f64 {
        return false;
    }
    idx.sort_by(|&a, &b| xs[a].total_cmp(&xs[b]));
    let (mut best, mut below_yes) = (0usize, 0usize);
    for k in 0..n {
        if ys[idx[k]] {
            below_yes += 1;
        }
        if k + 1 < n && xs[idx[k + 1]] == xs[idx[k]] {
            continue;
        }
        let below = k + 1;
        let right = (below - below_yes) + (yes - below_yes);
        best = best.max(right).max(n - right);
    }
    best as f64 >= 0.995 * n as f64
}

/// How much in step two numbers are when they lie almost on a straight line.
const STEPS: f64 = 0.995;

/// Xs and ys lie almost on a straight line.
pub fn line(xs: &[f64], ys: &[f64]) -> bool {
    in_step(xs, ys) >= STEPS
}

/// How much xs and ys go along with each other, whichever way: 0 when they
/// don't or are too few to tell, 1 when they lie on a straight line.
fn in_step(xs: &[f64], ys: &[f64]) -> f64 {
    let (mut n, mut sx, mut sy, mut sxx, mut syy, mut sxy) = (0f64, 0f64, 0f64, 0f64, 0f64, 0f64);
    for (i, &x) in xs.iter().enumerate() {
        let Some(&y) = ys.get(i) else { continue };
        if x.is_nan() || y.is_nan() {
            continue;
        }
        n += 1.0;
        sx += x;
        sy += y;
        sxx += x * x;
        syy += y * y;
        sxy += x * y;
    }
    if n < 50.0 {
        return 0.0;
    }
    let (vx, vy) = (sxx - sx * sx / n, syy - sy * sy / n);
    if vx <= 0.0 || vy <= 0.0 {
        return 0.0;
    }
    ((sxy - sx * sy / n) / (vx * vy).sqrt()).abs()
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::panic)]
mod tests {
    use super::*;
    use serde_json::Value;

    fn hash(s: &str) -> String {
        let mut h: u64 = 0xcbf2_9ce4_8422_2325;
        for b in s.bytes() {
            h ^= u64::from(b);
            h = h.wrapping_mul(0x0100_0000_01b3);
        }
        format!("{h:016x}")
    }

    fn go_list<T: std::fmt::Display>(v: &[T]) -> String {
        let parts: Vec<String> = v.iter().map(ToString::to_string).collect();
        format!("[{}]", parts.join(" "))
    }

    /// [`read_table`] or [`parse_table`].
    type Reads = fn(&[u8], &str, &HashMap<String, String>, &[Column]) -> Result<Table, String>;

    /// A table of testdata/tables.json read as Go's test read it.
    fn read(c: &Value, how: Reads) -> Result<Table, String> {
        let hints: HashMap<String, String> = c["Hints"]
            .as_object()
            .map(|m| {
                m.iter()
                    .map(|(k, v)| (k.clone(), v.as_str().unwrap().to_owned()))
                    .collect()
            })
            .unwrap_or_default();
        let known: Vec<Column> = c["Known"]
            .as_array()
            .map(|a| a.iter().map(Column::from_json).collect())
            .unwrap_or_default();
        let csv = c["CSV"].as_str().unwrap();
        how(
            csv.as_bytes(),
            c["Target"].as_str().unwrap(),
            &hints,
            &known,
        )
    }

    /// Reading a table makes no numbers, and those of some of its rows are the
    /// ones they have among all.
    #[test]
    fn numbers_are_made_for_the_rows_asked_for() {
        let all: Value = serde_json::from_str(include_str!("../testdata/tables.json")).unwrap();
        let mut numbered = 0;
        for c in all["tables"].as_array().unwrap() {
            let (Ok(mut whole), Ok(t)) = (read(c, parse_table), read(c, read_table)) else {
                continue;
            };
            let b = c["CSV"].as_str().unwrap().as_bytes();
            let rows = || (1..t.rows).step_by(3);
            let wide = t.features.len();
            let some: Vec<f32> = rows()
                .flat_map(|i| &whole.x[i * wide..][..wide])
                .copied()
                .collect();
            let bits = |x: &[f32]| x.iter().map(|x| x.to_bits()).collect::<Vec<_>>();
            assert_eq!(bits(&t.numbers(b, rows())), bits(&some));
            let mut one_by_one = Vec::new();
            t.each_numbers(b, rows(), |x| one_by_one.extend_from_slice(x));
            assert_eq!(bits(&one_by_one), bits(&some));
            assert_eq!((t.x.capacity(), t.numbers(b, 0..0).len()), (0, 0));
            numbered += some.len();
            whole.x = Vec::new();
            let answers = std::mem::take(&mut whole.answers);
            assert_eq!(answers, t.answers);
            let t = Table {
                answers: HashMap::new(),
                ..t
            };
            assert_eq!(format!("{whole:?}"), format!("{t:?}"));
        }
        assert!(numbered > 10_000, "{numbered}");
    }

    /// testdata/tables.json holds the Go code's own reading of 317
    /// tables: what each describes, or why it can't be read.
    #[test]
    fn tables_read() {
        let all: Value = serde_json::from_str(include_str!("../testdata/tables.json")).unwrap();
        let mut bad = Vec::new();
        for (n, c) in all["tables"].as_array().unwrap().iter().enumerate() {
            let t = match (read(c, parse_table), c["Err"].as_str()) {
                (Err(e), Some(want)) => {
                    if format!("training: bad table: {e}") != want {
                        bad.push(format!("#{n}: error {e:?}, want {want:?}"));
                    }
                    continue;
                }
                (Err(e), None) => {
                    bad.push(format!("#{n}: error {e:?}"));
                    continue;
                }
                (Ok(_), Some(want)) => {
                    bad.push(format!("#{n}: read, want {want:?}"));
                    continue;
                }
                (Ok(t), None) => t,
            };
            let d = t.describe();
            let w = &c["Dataset"];
            let want_cols: Vec<Column> = w["Columns"]
                .as_array()
                .map(|a| a.iter().map(Column::from_json).collect())
                .unwrap_or_default();
            if d.columns != want_cols {
                bad.push(format!(
                    "#{n}: columns {:?}\n   want {want_cols:?}",
                    d.columns
                ));
            }
            let feats = if c["FeaturesHash"].is_string() {
                c["FeaturesHash"].as_str().unwrap().to_owned()
            } else {
                w["Features"].clone().to_string()
            };
            let got_feats = if c["FeaturesHash"].is_string() {
                hash(&d.features.join("\n"))
            } else if d.features.is_empty() {
                "null".to_owned()
            } else {
                Value::from(d.features.clone()).to_string()
            };
            if feats != got_feats {
                bad.push(format!("#{n}: features {got_feats} want {feats}"));
            }
            let labels = if d.labels.is_empty() {
                Value::Null
            } else {
                Value::from(d.labels.clone())
            };
            let checks = [
                ("Rows", Value::from(d.rows), w["Rows"].clone()),
                ("Labels", labels, w["Labels"].clone()),
                ("Target", Value::from(d.target.clone()), w["Target"].clone()),
                (
                    "InputShape",
                    Value::from(d.input_shape.clone()),
                    w["InputShape"].clone(),
                ),
                (
                    "NumberTarget",
                    Value::from(d.number_target),
                    w["NumberTarget"].clone(),
                ),
                ("Skipped", Value::from(d.skipped), w["Skipped"].clone()),
            ];
            for (name, got, want) in checks {
                if got != want {
                    bad.push(format!("#{n}: {name} {got} want {want}"));
                }
            }
            let tw = &c["Table"];
            let want_profile: Vec<Profile> = tw["Profile"]
                .as_array()
                .map(|a| {
                    a.iter()
                        .map(|p| Profile {
                            empty: p["Empty"].as_u64().unwrap() as usize,
                            unreadable: p["Unreadable"].as_u64().unwrap() as usize,
                            words: p["Words"].as_f64().unwrap(),
                            distinct: p["Distinct"].as_u64().unwrap() as usize,
                            tells_answer: p["TellsAnswer"].as_bool().unwrap(),
                            // Go's didn't have these.
                            codes: false,
                            values: 0,
                            follows: 0.0,
                        })
                        .collect()
                })
                .unwrap_or_default();
            let mut profile = t.profile.clone();
            for p in &mut profile {
                assert!(p.values >= p.distinct);
                (p.codes, p.values, p.follows) = (false, 0, 0.0);
            }
            if profile != want_profile {
                bad.push(format!(
                    "#{n}: profile {profile:?}\n   want {want_profile:?}"
                ));
            }
            let opt = |v: &[String]| {
                if v.is_empty() {
                    Value::Null
                } else {
                    Value::from(v.to_vec())
                }
            };
            let mut xh: u64 = 0xcbf2_9ce4_8422_2325;
            for x in &t.x {
                for b in format!("{:08x}", x.to_bits()).bytes() {
                    xh ^= u64::from(b);
                    xh = xh.wrapping_mul(0x0100_0000_01b3);
                }
            }
            let checks = [
                ("Numeric", Value::from(t.numeric), tw["Numeric"].clone()),
                (
                    "DateColumn",
                    Value::from(t.date_column.clone()),
                    tw["DateColumn"].clone(),
                ),
                (
                    "DateColumns",
                    opt(&t.date_columns),
                    tw["DateColumns"].clone(),
                ),
                (
                    "DatePicked",
                    Value::from(t.date_picked.clone()),
                    tw["DatePicked"].clone(),
                ),
                (
                    "When",
                    Value::from(hash(&go_list(&t.when))),
                    tw["When"].clone(),
                ),
                (
                    "Photos",
                    Value::from(hash(&t.photos.join("\n"))),
                    tw["Photos"].clone(),
                ),
                (
                    "Answers",
                    Value::from(t.answers.len()),
                    tw["Answers"].clone(),
                ),
                (
                    "XHash",
                    Value::from(format!("{xh:016x}")),
                    tw["XHash"].clone(),
                ),
                ("Y", Value::from(hash(&go_list(&t.y))), tw["Y"].clone()),
            ];
            for (name, got, want) in checks {
                if got != want {
                    bad.push(format!("#{n}: {name} {got} want {want}"));
                }
            }
        }
        assert!(bad.is_empty(), "{} differ:\n{}", bad.len(), bad.join("\n"));
    }
}
