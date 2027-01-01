// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! What is in a table: each column, how full it is, what's odd about it, how
//! the rows move over time and what goes with the answer, from one pass over
//! the CSV, or a few when it has many columns.

use std::collections::{HashMap, HashSet};
use std::sync::LazyLock;

use mimir_api::mimir::v1 as pb;

use super::gosort::sort_by;
use super::gotime::{self, from_unix, GoTime, Tok, Tok::*};
use super::schema::{go_float, go_lower};
use super::table::{self, MAX_FEATURES};
use super::tidy::{TidyColumn, THOUSANDS};
use crate::csv;
use crate::visits::gorand::{Pcg, Rand};
use mimir_data::grid::Grid;

/// Rows looked at; the rest are only counted.
const MAX_READ: i64 = 2_000_000;
/// Different values counted for a column.
const MAX_DISTINCT: usize = 10_000;
/// Values of a number column kept to find its middle and spread.
const KEEP_NUMBERS: usize = 200_000;
/// Whole rows kept to compare columns with the answer.
const KEEP_ROWS: usize = 50_000;
/// Columns looked at in one pass over the table, beside the answer. What is
/// kept of one can take three megabytes: its different values, its numbers and
/// its cells in the rows kept. A thousand at once would take gigabytes.
const AT_ONCE: usize = 64;
/// Values on each side taken for codes for "no value".
const MAX_CODES: usize = 3;
/// Days with no rows that make a gap serious.
pub const LONG_GAP: i32 = 28;
/// Percent of copied rows that is serious.
pub const MANY_COPIES: i64 = 10;
const DAY: i64 = 86_400;

/// What the profile is told about the table.
#[derive(Default)]
pub struct Options<'a> {
    pub answer: &'a str,
    /// Today as seconds since 1970, for dates in the future.
    pub now: i64,
    /// How package tidy read each column.
    pub read: &'a [TidyColumn],
}

/// A float as a map key, Go's way: -0 is 0.
fn fk(f: f64) -> u64 {
    if f == 0.0 {
        0
    } else {
        f.to_bits()
    }
}

#[derive(Default)]
struct Col {
    filled: i64,
    counts: HashMap<String, i64>,
    more: bool,
    numbers: i64,
    dates: i64,
    nums: Vec<f64>,
    num_seen: i64,
    times: bool,
    first: Option<GoTime>,
    last: Option<GoTime>,
    words: i64,
}

/// Plain digits, a point and a sign; finite.
fn number(v: &str) -> Option<f64> {
    go_float(v).filter(|f| f.is_finite())
}

const L_DATE: &[Tok] = &[LongYear, Lit("-"), ZeroMonth, Lit("-"), ZeroDay];
const L_DATE_HM: &[Tok] = &[
    LongYear,
    Lit("-"),
    ZeroMonth,
    Lit("-"),
    ZeroDay,
    Lit(" "),
    Hour,
    Lit(":"),
    ZeroMinute,
];
const L_DATE_HMS: &[Tok] = &[
    LongYear,
    Lit("-"),
    ZeroMonth,
    Lit("-"),
    ZeroDay,
    Lit(" "),
    Hour,
    Lit(":"),
    ZeroMinute,
    Lit(":"),
    ZeroSecond,
];
const L_T_HMS: &[Tok] = &[
    LongYear,
    Lit("-"),
    ZeroMonth,
    Lit("-"),
    ZeroDay,
    Lit("T"),
    Hour,
    Lit(":"),
    ZeroMinute,
    Lit(":"),
    ZeroSecond,
];
const L_T_HM: &[Tok] = &[
    LongYear,
    Lit("-"),
    ZeroMonth,
    Lit("-"),
    ZeroDay,
    Lit("T"),
    Hour,
    Lit(":"),
    ZeroMinute,
];
const L_SLASH: &[Tok] = &[LongYear, Lit("/"), ZeroMonth, Lit("/"), ZeroDay];
const L_DMY: &[Tok] = &[ZeroDay, Lit("/"), ZeroMonth, Lit("/"), LongYear];
const L_DMY_DASH: &[Tok] = &[ZeroDay, Lit("-"), ZeroMonth, Lit("-"), LongYear];
const L_DMY_HM: &[Tok] = &[
    ZeroDay,
    Lit("/"),
    ZeroMonth,
    Lit("/"),
    LongYear,
    Lit(" "),
    Hour,
    Lit(":"),
    ZeroMinute,
];

/// Its last, "2006-01-02 15:04:05.000", reads nothing the one with seconds
/// doesn't: Go reads a fraction after the seconds of any layout.
const LAYOUTS: [&[Tok]; 10] = [
    L_DATE,
    L_DATE_HM,
    L_DATE_HMS,
    gotime::RFC3339,
    L_T_HMS,
    L_T_HM,
    L_SLASH,
    L_DMY,
    L_DMY_DASH,
    L_DMY_HM,
];

/// A cell read as a date, day first when ambiguous.
fn date(v: &str) -> Option<GoTime> {
    if v.len() < 8 || v.len() > 35 {
        return None;
    }
    LAYOUTS.iter().find_map(|l| gotime::parse(l, v))
}

/// Go's zero time, January 1 of year 1, as seconds since 1970.
const ZERO: (i64, u32) = (-62_135_596_800, 0);

fn is_zero(t: &GoTime) -> bool {
    instant(t) == ZERO
}

fn instant(t: &GoTime) -> (i64, u32) {
    (t.unix(), t.nsec)
}

impl Col {
    fn add(&mut self, v: &str, rng: &mut Rand) {
        self.filled += 1;
        if let Some(n) = self.counts.get_mut(v) {
            *n += 1;
        } else if self.counts.len() < MAX_DISTINCT {
            self.counts.insert(v.to_owned(), 1);
        } else {
            self.more = true;
        }
        if let Some(f) = number(v) {
            self.numbers += 1;
            match self.place(rng) {
                None => self.nums.push(f),
                Some(j) => {
                    if let Some(slot) = self.nums.get_mut(j) {
                        *slot = f;
                    }
                }
            }
        } else if let Some(t) = date(v) {
            self.dates += 1;
            if t.hour != 0 || t.min != 0 {
                self.times = true;
            }
            if self
                .first
                .is_none_or(|f| is_zero(&f) || instant(&t) < instant(&f))
            {
                self.first = Some(t);
            }
            // Go's last starts as the zero time: a date before year 1
            // never passes it.
            if self
                .last
                .map_or(instant(&t) > ZERO, |l| instant(&t) > instant(&l))
            {
                self.last = Some(t);
            }
        }
        self.words += i64::try_from(v.split_whitespace().count()).unwrap_or(0);
    }

    /// Which of the numbers kept the next one takes the place of, if it is
    /// one of them; None while there is room for it too.
    fn place(&mut self, rng: &mut Rand) -> Option<usize> {
        self.num_seen += 1;
        let seen = usize::try_from(self.num_seen).unwrap_or(0);
        (seen > KEEP_NUMBERS).then(|| rng.int_n(seen))
    }

    /// Draws from rng for a cell as [`Col::add`] does, and keeps nothing.
    fn pass_by(&mut self, v: &str, rng: &mut Rand) {
        if number(v).is_some() {
            self.place(rng);
        }
    }

    /// What there is to say of the column, called name, of a table of this
    /// many rows, once every cell was added.
    fn said(&self, name: &str, rows: i64) -> Said {
        let kind = self.kind(rows);
        let mut cp = pb::ColumnProfile {
            name: name.to_owned(),
            kind: kind.to_owned(),
            filled: self.filled,
            distinct: self.counts.len() as i64,
            distinct_more: self.more,
            ..pb::ColumnProfile::default()
        };
        if kind != "id" {
            cp.top = top(&self.counts, 8);
        }
        let (mut codes, mut odd) = (HashSet::new(), None);
        match kind {
            "number" => {
                codes = self.codes();
                self.number_stats(&mut cp, &codes);
                odd = code_finding(&cp, self, &codes);
            }
            "category" | "yesno" => odd = variants(&cp, self),
            "date" => self.date_stats(&mut cp),
            "text" if self.filled > 0 => {
                cp.words = (self.words as f64 / self.filled as f64).round() as i32;
            }
            _ => {}
        }
        Said {
            profile: cp,
            codes,
            odd,
        }
    }

    fn kind(&self, rows: i64) -> &'static str {
        if self.filled == 0 || self.counts.len() == 1 && self.filled == rows {
            return "same";
        }
        if self.counts.len() == 2
            && !self.more
            && self.counts.keys().all(|v| {
                matches!(
                    go_lower(v).as_str(),
                    "yes"
                        | "no"
                        | "true"
                        | "false"
                        | "y"
                        | "n"
                        | "0"
                        | "1"
                        | "ya"
                        | "tidak"
                        | "t"
                        | "f"
                )
            })
        {
            return "yesno";
        }
        let filled = self.filled as f64;
        if self.numbers as f64 >= 0.95 * filled {
            return "number";
        }
        if self.dates as f64 >= 0.95 * filled {
            return "date";
        }
        let distinct = self.counts.len() as f64;
        if self.filled >= 20 && (self.more || distinct >= 0.98 * filled) {
            if self.words as f64 / filled >= 3.0 {
                return "text";
            }
            return "id";
        }
        if self.filled > 0 && self.words as f64 / filled >= 4.0 && distinct > 0.5 * filled {
            return "text";
        }
        "category"
    }

    /// Values that look like codes for "no value".
    fn codes(&self) -> HashSet<u64> {
        let mut out = HashSet::new();
        if self.nums.len() < 20 {
            return out;
        }
        let mut s = self.nums.clone();
        s.sort_by(f64::total_cmp);
        let (q1, q3) = (quantile(&s, 0.25), quantile(&s, 0.75));
        let iqr = q3 - q1;
        if iqr <= 0.0 {
            return out;
        }
        let mut rows: HashMap<u64, (f64, i64)> = HashMap::new();
        for (v, &n) in &self.counts {
            if let Some(f) = number(v) {
                rows.entry(fk(f)).or_insert((f, 0)).1 += n;
            }
        }
        for &f in &s {
            rows.entry(fk(f)).or_insert((f, 0));
        }
        let mut values: Vec<f64> = rows.values().map(|&(f, _)| f).collect();
        values.sort_by(f64::total_cmp);
        let far = |f: f64| {
            rows.get(&fk(f)).map_or(0, |r| r.1) >= 3 && (f < q1 - 10.0 * iqr || f > q3 + 10.0 * iqr)
        };
        for &f in &values {
            if far(f) && is_nines(&format_f(f)) {
                out.insert(fk(f));
            }
        }
        if values.is_empty() {
            return out;
        }
        let (mut lo, mut hi) = (0usize, values.len() - 1);
        let at = |i: usize| values.get(i).copied().unwrap_or(0.0);
        for _ in 0..MAX_CODES {
            if hi >= lo + 2 && far(at(hi)) && at(hi) - at(hi - 1) > at(hi - 1) - at(lo) {
                out.insert(fk(at(hi)));
                hi -= 1;
            }
            if hi >= lo + 2 && far(at(lo)) && at(lo + 1) - at(lo) > at(hi) - at(lo + 1) {
                out.insert(fk(at(lo)));
                lo += 1;
            }
        }
        out
    }

    fn number_stats(&self, cp: &mut pb::ColumnProfile, codes: &HashSet<u64>) {
        let mut s = Vec::with_capacity(self.nums.len());
        let mut sum = 0.0;
        for &f in &self.nums {
            if !codes.contains(&fk(f)) {
                s.push(f);
                sum += f;
            }
        }
        if s.is_empty() {
            return;
        }
        s.sort_by(f64::total_cmp);
        cp.min = s.first().copied().unwrap_or(0.0);
        cp.max = s.last().copied().unwrap_or(0.0);
        cp.mean = sum / s.len() as f64;
        cp.median = quantile(&s, 0.5);
        cp.p95 = quantile(&s, 0.95);
        let from = cp.min;
        let mut to = cp.max;
        let p99 = quantile(&s, 0.99);
        if to > from && p99 < from + (to - from) * 0.5 {
            to = p99;
            cp.bins_clipped = true;
        }
        cp.bins_from = from;
        cp.bins_to = to;
        cp.bins = vec![0; 20];
        for &f in &s {
            let i = if to > from {
                ((f - from) / (to - from) * 20.0) as i64
            } else {
                0
            };
            if let Some(b) = cp.bins.get_mut(i.clamp(0, 19) as usize) {
                *b += 1;
            }
        }
        // The kept values may be a sample: bring the bins up to every row.
        let n = self.num_seen - self.count_codes(codes);
        if (s.len() as i64) < n {
            let k = n as f64 / s.len() as f64;
            for b in &mut cp.bins {
                *b = (*b as f64 * k).round() as i64;
            }
        }
    }

    fn count_codes(&self, codes: &HashSet<u64>) -> i64 {
        self.counts
            .iter()
            .filter(|(v, _)| number(v).is_some_and(|f| codes.contains(&fk(f))))
            .map(|(_, &k)| k)
            .sum()
    }

    fn date_stats(&self, cp: &mut pb::ColumnProfile) {
        if let Some(f) = self.first.filter(|f| !is_zero(f)) {
            cp.first = f.date_only();
            cp.last = self
                .last
                .map_or_else(|| "0001-01-01".to_owned(), |l| l.date_only());
        }
        cp.has_time = self.times;
    }
}

fn is_nines(s: &str) -> bool {
    let d = s.strip_prefix('-').unwrap_or(s);
    d.len() >= 3 && d.bytes().all(|c| c == b'9')
}

/// Go's `strconv.FormatFloat(f, 'f', -1, 64)` for a finite f.
fn format_f(f: f64) -> String {
    super::cleanup::format_f(f)
}

fn quantile(sorted: &[f64], q: f64) -> f64 {
    if sorted.is_empty() {
        return 0.0;
    }
    let i = q * (sorted.len() - 1) as f64;
    let lo = i.floor() as usize;
    let hi = (lo + 1).min(sorted.len() - 1);
    let (a, b) = (
        sorted.get(lo).copied().unwrap_or(0.0),
        sorted.get(hi).copied().unwrap_or(0.0),
    );
    a + (b - a) * (i - lo as f64)
}

fn top(counts: &HashMap<String, i64>, n: usize) -> Vec<pb::ValueCount> {
    let mut out: Vec<pb::ValueCount> = counts
        .iter()
        .map(|(v, &c)| pb::ValueCount {
            value: v.clone(),
            count: c,
        })
        .collect();
    out.sort_by(|a, b| b.count.cmp(&a.count).then_with(|| a.value.cmp(&b.value)));
    out.truncate(n);
    out
}

fn hash_row(row: &[String]) -> u64 {
    let mut h: u64 = 14_695_981_039_346_656_037;
    for v in row {
        for &b in v.as_bytes() {
            h ^= u64::from(b);
            h = h.wrapping_mul(1_099_511_628_211);
        }
        h ^= 0xff;
        h = h.wrapping_mul(1_099_511_628_211);
    }
    h
}

fn reader(b: &[u8]) -> csv::Reader<'_> {
    let mut r = csv::Reader::new(b);
    r.trim_leading_space = true;
    r
}

/// What is said of a column.
struct Said {
    profile: pb::ColumnProfile,
    /// The numbers in it that stand for "no value".
    codes: HashSet<u64>,
    /// What is odd about its values: such codes, or one value written several
    /// ways.
    odd: Option<pb::ProfileFinding>,
}

/// What one pass over a table sees.
struct Pass {
    /// Rows there are, and how many of them were looked at.
    rows: i64,
    read: i64,
    duplicates: i64,
    /// Cells that have something in them.
    filled: i64,
    /// Which of the table's columns are looked at.
    places: Vec<usize>,
    cols: Vec<Col>,
    /// The cells of some whole rows in those columns.
    kept: Grid,
}

/// The columns each pass looks at: the answer, which the others are compared
/// with, and at_once of those.
fn parts(width: usize, answer: Option<usize>, at_once: usize) -> Vec<Vec<usize>> {
    let others: Vec<usize> = (0..width).filter(|&i| Some(i) != answer).collect();
    let with_answer = |part: &[usize]| answer.iter().chain(part).copied().collect();
    if others.is_empty() {
        return vec![with_answer(&[])];
    }
    others.chunks(at_once).map(with_answer).collect()
}

impl Pass {
    /// Looks at the columns in these places of a table of `width` columns.
    /// The rows and numbers kept of a long table are picked at random, the
    /// same ones whichever columns go together: `draws` says that a column
    /// may have more numbers than are kept.
    fn over(b: &[u8], width: usize, places: Vec<usize>, draws: bool) -> Pass {
        // Where each column of the table is among those looked at.
        let mut at: Vec<Option<usize>> = vec![None; width];
        for (k, &place) in places.iter().enumerate() {
            if let Some(at) = at.get_mut(place) {
                *at = Some(k);
            }
        }
        let mut pass = Pass {
            rows: 0,
            read: 0,
            duplicates: 0,
            filled: 0,
            cols: places.iter().map(|_| Col::default()).collect(),
            places,
            kept: Grid::default(),
        };
        let mut others: Vec<Col> = (0..width).map(|_| Col::default()).collect();
        let mut rng = Rand::new(Pcg::new(7, 11));
        let mut seen = HashSet::new();
        let mut row = vec![String::new(); width];
        let mut r = reader(b);
        r.read_each(|_, _| {}); // the header
        loop {
            row.iter_mut().for_each(String::clear);
            let step = r.read_each(|i, v| {
                if let Some(cell) = row.get_mut(i) {
                    cell.push_str(v.trim());
                }
            });
            match step {
                csv::Step::Record => {}
                csv::Step::Broken(_) => continue,
                csv::Step::End => return pass,
            }
            pass.rows += 1;
            if pass.read >= MAX_READ {
                continue;
            }
            pass.read += 1;
            if !seen.insert(hash_row(&row)) {
                pass.duplicates += 1;
            }
            for ((v, at), other) in row.iter().zip(&at).zip(&mut others) {
                if v.is_empty() {
                    continue;
                }
                pass.filled += 1;
                match at.and_then(|k| pass.cols.get_mut(k)) {
                    Some(c) => c.add(v, &mut rng),
                    None if draws => other.pass_by(v, &mut rng),
                    None => {}
                }
            }
            let cells = pass.places.iter().filter_map(|&i| row.get(i));
            let cells = cells.map(String::as_str);
            // They are part of a file far smaller than a Grid can hold.
            let _ = if pass.kept.len() < KEEP_ROWS {
                pass.kept.push(cells)
            } else {
                let j = rng.int_n(usize::try_from(pass.read).unwrap_or(0));
                pass.kept.replace(j, cells)
            };
        }
    }

    /// What there is to say of each column looked at, with its place, and what
    /// it says about the answer, when that is the first of them.
    fn said(&self, header: &[String], answer: bool) -> Vec<(usize, Said, Option<Told>)> {
        let name = |i: usize| header.get(i).map_or("", String::as_str);
        let each = self.places.iter().zip(&self.cols);
        let said: Vec<Said> = each.map(|(&i, c)| c.said(name(i), self.read)).collect();
        let answer = said.first().filter(|_| answer);
        let answer = answer.map(|a| Compared::with(a, &self.kept));
        let tells = |(k, c): (usize, &Said)| answer.as_ref().and_then(|a| a.told_by(k, c));
        let told: Vec<Option<Told>> = said.iter().enumerate().map(tells).collect();
        let each = self.places.iter().zip(said).zip(told);
        each.map(|((&i, c), told)| (i, c, told)).collect()
    }
}

/// A CSV table with a header row profiled. The error is Go's text for a header
/// that can't be read, or says that it has too many columns.
///
/// It takes a few hundred megabytes at most, for the largest table: what is
/// kept of [`AT_ONCE`] columns, and eight bytes for each row.
pub fn of(b: &[u8], o: &Options) -> Result<pb::DataProfile, String> {
    in_parts(b, o, AT_ONCE)
}

/// [`of`], looking at so many columns at once.
fn in_parts(b: &[u8], o: &Options, at_once: usize) -> Result<pb::DataProfile, String> {
    let header: Vec<String> = match reader(b).read_most(MAX_FEATURES + 2) {
        csv::Read::End => return Ok(pb::DataProfile::default()),
        csv::Read::Broken(e) => return Err(e.to_string()),
        csv::Read::Record(h) => h
            .iter()
            .map(|h| h.strip_prefix('\u{feff}').unwrap_or(h).trim().to_owned())
            .collect(),
    };
    if header.len() > MAX_FEATURES + 1 {
        return Err(format!("at most {} columns", MAX_FEATURES + 1));
    }
    let answer = header
        .iter()
        .rposition(|h| !o.answer.is_empty() && h == o.answer);
    let lines = b.iter().filter(|&&c| c == b'\n').count() + 1;

    let mut p = pb::DataProfile::default();
    let mut said = Vec::with_capacity(header.len());
    for places in parts(header.len(), answer, at_once) {
        let pass = Pass::over(b, header.len(), places, lines > KEEP_NUMBERS);
        (p.rows, p.read, p.duplicates) = (pass.rows, pass.read, pass.duplicates);
        let cells = pass.read * header.len() as i64;
        if cells > 0 {
            p.filled = pass.filled as f64 / cells as f64;
        }
        said.extend(pass.said(&header, answer.is_some()));
    }
    // The answer was in every part, and said the same each time.
    said.sort_by_key(|&(i, ..)| i);
    said.dedup_by_key(|&mut (i, ..)| i);
    let (mut odd, mut told) = (Vec::new(), Vec::new());
    for (_, c, about) in said {
        p.columns.push(c.profile);
        odd.extend(c.odd);
        told.push(about);
    }

    for cp in &mut p.columns {
        if !o.answer.is_empty() && cp.name == o.answer {
            cp.role = "answer".into();
        }
    }
    let who = find_who(&p.columns, answer);
    let when = find_when(&p.columns, answer);
    p.shape = pb::DataShape::Table;
    if let Some(w) = when {
        p.when = header.get(w).cloned().unwrap_or_default();
        if let Some(cp) = p.columns.get_mut(w) {
            cp.role = "when".into();
        }
        if let Some(h) = who {
            p.shape = pb::DataShape::History;
            p.who = header.get(h).cloned().unwrap_or_default();
            if let Some(cp) = p.columns.get_mut(h) {
                cp.role = "who".into();
            }
        }
        p.time = time_profile(b, w, who, o.now);
    }
    if let Some(cp) = answer.and_then(|a| p.columns.get(a)) {
        p.answer = Some(answer_profile(cp, told, &header, who));
    }
    p.findings = findings(&p, odd, o.read);
    Ok(p)
}

static WHO_NAME: LazyLock<Option<regex::Regex>> = LazyLock::new(|| {
    // RE2's \s is ASCII space only.
    regex::Regex::new(r"(?i)(^|[_\t\n\f\r -])(id|code|no|number|nr|key)$|^(customer|client|machine|device|account|user|member|store|outlet|shop|patient|employee|sensor|meter|vehicle|asset|site|branch|company|supplier|vendor|product|sku|item|tenant|student)s?([_\t\n\f\r -]|$)|(customer|client|machine|device|account|user|member|patient|employee|sensor|vehicle|company)").ok()
});

/// The column a history's rows are about.
fn find_who(cols: &[pb::ColumnProfile], answer: Option<usize>) -> Option<usize> {
    let (mut best, mut best_score) = (None, 0);
    for (i, c) in cols.iter().enumerate() {
        if Some(i) == answer || c.filled < 20 {
            continue;
        }
        if !matches!(c.kind.as_str(), "category" | "number" | "id") {
            continue;
        }
        if c.kind == "number" && c.min != c.min.trunc() {
            continue;
        }
        if !WHO_NAME.as_ref().is_some_and(|r| r.is_match(&c.name))
            || c.distinct_more
            || c.distinct < 2
            || c.distinct as f64 > 0.5 * c.filled as f64
        {
            continue;
        }
        let mut score = 1;
        if go_lower(&c.name).ends_with("id") {
            score += 1;
        }
        if score > best_score {
            best = Some(i);
            best_score = score;
        }
    }
    best
}

fn find_when(cols: &[pb::ColumnProfile], answer: Option<usize>) -> Option<usize> {
    let mut best: Option<usize> = None;
    for (i, c) in cols.iter().enumerate() {
        if Some(i) == answer || c.kind != "date" {
            continue;
        }
        if best.is_none_or(|b| cols.get(b).is_some_and(|bc| c.filled > bc.filled)) {
            best = Some(i);
        }
    }
    best
}

/// Midnight UTC of the day secs is in.
/// Go's `int(a.Sub(b) / day)` for times in whole seconds: a `Duration`
/// stops at about 292 years either way.
fn days_between(a: i64, b: i64) -> i64 {
    let ns = (i128::from(a) - i128::from(b)) * 1_000_000_000;
    let ns = ns.clamp(i128::from(i64::MIN), i128::from(i64::MAX));
    i64::try_from(ns / 86_400_000_000_000).unwrap_or(0)
}

fn day_of(secs: i64) -> i64 {
    secs.div_euclid(DAY) * DAY
}

fn date_at(secs: i64) -> String {
    from_unix(secs, 0).date_only()
}

/// Go's `AddDate(0, months, days)` on a UTC midnight.
fn add_date(secs: i64, months: i64, days: i64) -> i64 {
    let t = from_unix(secs, 0);
    let m0 = i64::from(t.month) - 1 + months;
    let y = t.year + m0.div_euclid(12);
    let m = u32::try_from(m0.rem_euclid(12) + 1).unwrap_or(1);
    // Go normalizes a day past the month's end into the next month.
    (gotime::days_from_civil(y, m, 1) + i64::from(t.day) - 1 + days) * DAY + secs.rem_euclid(DAY)
}

/// How the rows spread over time.
fn time_profile(b: &[u8], when: usize, who: Option<usize>, now: i64) -> Option<pb::TimeProfile> {
    let mut r = reader(b);
    if r.read_each(|_, _| {}) != csv::Step::Record {
        return None;
    }
    let mut stamps: Vec<i64> = Vec::new();
    let mut things: HashMap<String, Vec<i64>> = HashMap::new();
    let mut order: Vec<String> = Vec::new();
    let mut has_time = false;
    let (mut read, mut cell, mut id) = (0, String::new(), String::new());
    while read < MAX_READ {
        let mut long = false; // enough to have the cell
        id.clear();
        let step = r.read_each(|i, v| {
            if i == when {
                long = true;
                v.trim().clone_into(&mut cell);
            } else if Some(i) == who {
                v.trim().clone_into(&mut id);
            }
        });
        match step {
            csv::Step::Record if long => {}
            csv::Step::End => break,
            _ => continue,
        }
        read += 1;
        let Some(t) = date(&cell) else { continue };
        if t.hour != 0 || t.min != 0 {
            has_time = true;
        }
        let s = t.unix();
        stamps.push(s);
        if id.is_empty() {
            continue;
        }
        if let Some(times) = things.get_mut(&id) {
            times.push(s);
        } else {
            order.push(id.clone());
            things.insert(id.clone(), vec![s]);
        }
    }
    if stamps.is_empty() {
        return None;
    }
    stamps.sort_unstable();
    let (first, last) = (stamps.first().copied()?, stamps.last().copied()?);
    let (first_day, last_day) = (day_of(first), day_of(last));
    let days = days_between(last_day, first_day) + 1;
    let mut tp = pb::TimeProfile {
        from: date_at(first_day),
        to: date_at(last_day),
        days: i32::try_from(days).unwrap_or(i32::MAX),
        ..pb::TimeProfile::default()
    };
    // Steps start on the Monday on or before the first day.
    let wd = i64::from(from_unix(first_day, 0).weekday());
    let start = first_day - ((wd + 6) % 7) * DAY;
    let step: i64 = if days > 730 { 30 } else { 7 };
    let n = days_between(last_day, start) / step + 1;
    tp.bucket_start = date_at(start);
    tp.bucket_days = step as i32;
    tp.buckets = vec![0; usize::try_from(n).unwrap_or(0)];
    tp.weekdays = vec![0; 7];
    if has_time {
        tp.hours = vec![0; 24];
    }
    let mut per_day: HashMap<i64, i64> = HashMap::new();
    let today = day_of(now) + DAY;
    for &s in &stamps {
        let t = from_unix(s, 0);
        let d = days_between(day_of(s), start);
        if let Some(b) = usize::try_from(d / step)
            .ok()
            .and_then(|i| tp.buckets.get_mut(i))
        {
            *b += 1;
        }
        if let Some(w) = tp.weekdays.get_mut(((t.weekday() + 6) % 7) as usize) {
            *w += 1;
        }
        if has_time {
            if let Some(h) = tp.hours.get_mut(t.hour as usize) {
                *h += 1;
            }
        }
        *per_day.entry(d).or_default() += 1;
        if s >= today {
            tp.future += 1;
        }
    }
    let last_end = start + (n * step - 1) * DAY;
    tp.last_partial = last_end > last_day;
    tp.gaps = gaps(&per_day, start);
    let (months, seen) = seasons(&per_day, start, first_day, last_day);
    tp.months = months;
    tp.months_seen = seen;
    if who.is_some() {
        history(&mut tp, things, &order, last);
    }
    Some(tp)
}

/// Stretches with no rows much longer than the usual gap.
fn gaps(per_day: &HashMap<i64, i64>, start: i64) -> Vec<pb::TimeGap> {
    let mut ds: Vec<i64> = per_day.keys().copied().collect();
    ds.sort_unstable();
    if ds.len() < 10 {
        return Vec::new();
    }
    let mut s: Vec<f64> = ds.windows(2).map(|w| (w[1] - w[0]) as f64).collect();
    s.sort_by(f64::total_cmp);
    let usual = quantile(&s, 0.9);
    let limit = 3.max((4.0 * usual).ceil() as i64);
    let mut out = Vec::new();
    for w in ds.windows(2) {
        let missing = w[1] - w[0] - 1;
        if missing >= limit {
            out.push(pb::TimeGap {
                from: date_at(start + (w[0] + 1) * DAY),
                to: date_at(start + (w[1] - 1) * DAY),
                days: i32::try_from(missing).unwrap_or(i32::MAX),
            });
        }
    }
    out.sort_by_key(|g| std::cmp::Reverse(g.days));
    out.truncate(5);
    out
}

struct Thing {
    id: String,
    rows: usize,
    gap: f64,
    s: Vec<i64>,
}

fn thing_proto(t: &Thing) -> pb::ThingProfile {
    pb::ThingProfile {
        id: t.id.clone(),
        rows: t.rows as i64,
        gap_days: t.gap,
        first: t.s.first().map(|&s| date_at(s)).unwrap_or_default(),
        last: t.s.last().map(|&s| date_at(s)).unwrap_or_default(),
    }
}

/// How often each thing has a row, which have the most, and which have gone
/// quiet.
fn history(
    tp: &mut pb::TimeProfile,
    mut things: HashMap<String, Vec<i64>>,
    order: &[String],
    last: i64,
) {
    tp.things = things.len() as i64;
    let mut all: Vec<Thing> = Vec::with_capacity(things.len());
    let mut first = last;
    let (mut usual, mut every) = (Vec::new(), Vec::new());
    for id in order {
        let Some(mut s) = things.remove(id) else {
            continue;
        };
        s.sort_unstable();
        first = first.min(s.first().copied().unwrap_or(first));
        let mut u = s.clone();
        u.dedup();
        let mut th = Thing {
            id: id.clone(),
            rows: s.len(),
            gap: 0.0,
            s,
        };
        if u.len() >= 3 {
            let mut g: Vec<f64> = u
                .windows(2)
                .map(|w| (w[1] - w[0]) as f64 / 86400.0)
                .collect();
            every.extend_from_slice(&g);
            g.sort_by(f64::total_cmp);
            th.gap = quantile(&g, 0.5);
            usual.push(th.gap);
        }
        all.push(th);
    }
    if !usual.is_empty() {
        usual.sort_by(f64::total_cmp);
        tp.gap_days = quantile(&usual, 0.5);
        tp.gap_low = quantile(&usual, 0.25);
        tp.gap_high = quantile(&usual, 0.75);
    }
    all.sort_by(|a, b| b.rows.cmp(&a.rows).then_with(|| a.id.cmp(&b.id)));
    tp.busiest = all.iter().take(10).map(thing_proto).collect();
    let end = last;
    let mut quiet: Vec<&Thing> = Vec::new();
    let mut st = pb::CycleStages::default();
    let mut months = Months::new(first, last);
    for t in &all {
        let t_last = t.s.last().copied().unwrap_or(end);
        let since = (end - t_last) as f64 / 86400.0;
        let mut gone = false;
        if t.gap <= 0.0 {
            st.unknown += 1;
        } else if since > (2.0 * t.gap).max(7.0) {
            gone = true;
            quiet.push(t);
        } else if since < 0.75 * t.gap {
            st.early += 1;
        } else if since <= 1.25 * t.gap {
            st.due += 1;
        } else {
            st.late += 1;
        }
        months.add(&t.s, gone);
    }
    st.quiet = quiet.len() as i64;
    tp.stages = Some(st);
    let (steps, most) = returns(&mut every);
    tp.returns = steps;
    tp.return_most = most;
    tp.active = months.list;
    // Longest quiet first.
    sort_by(&mut quiet, |a, b| a.s.last() < b.s.last());
    tp.quiet_count = quiet.len() as i64;
    tp.quiet = quiet.iter().take(10).map(|t| thing_proto(t)).collect();
}

const RETURN_STEPS: usize = 14;
const RETURN_WIDTHS: [f64; 15] = [
    1. / 24.,
    2. / 24.,
    3. / 24.,
    6. / 24.,
    12. / 24.,
    1.,
    2.,
    3.,
    7.,
    14.,
    30.,
    60.,
    90.,
    180.,
    365.,
];

/// The times between rows counted in even steps.
fn returns(every: &mut [f64]) -> (Vec<pb::ReturnStep>, f64) {
    if every.is_empty() {
        return (Vec::new(), 0.0);
    }
    every.sort_by(f64::total_cmp);
    let far = quantile(every, 0.95);
    let width = RETURN_WIDTHS
        .iter()
        .copied()
        .find(|w| far / w < (RETURN_STEPS - 1) as f64)
        .unwrap_or(365.0);
    let n = RETURN_STEPS.min((far / width) as usize + 2);
    let mut out: Vec<pb::ReturnStep> = (0..n)
        .map(|i| pb::ReturnStep {
            from_days: i as f64 * width,
            to_days: (i + 1) as f64 * width,
            count: 0,
        })
        .collect();
    if let Some(l) = out.last_mut() {
        l.to_days = 0.0;
    }
    for &g in every.iter() {
        let i = ((g / width + 1e-9) as usize).min(n - 1);
        if let Some(s) = out.get_mut(i) {
            s.count += 1;
        }
    }
    (out, quantile(every, 0.8))
}

const MAX_MONTHS: usize = 36;

fn month_of(secs: i64) -> i64 {
    let t = from_unix(secs, 0);
    t.year * 12 + i64::from(t.month) - 1
}

fn month_start(m: i64) -> i64 {
    let y = m.div_euclid(12);
    let mo = u32::try_from(m.rem_euclid(12) + 1).unwrap_or(1);
    gotime::days_from_civil(y, mo, 1) * DAY
}

/// How many things have a row in each month.
struct Months {
    from: i64,
    start: i64,
    list: Vec<pb::ActiveMonth>,
}

impl Months {
    fn new(first: i64, last: i64) -> Months {
        if last - first < 90 * DAY {
            return Months {
                from: 0,
                start: 0,
                list: Vec::new(),
            };
        }
        let (from, to) = (month_of(first), month_of(last));
        let mut list = Vec::new();
        for k in from..=to {
            let start = month_start(k);
            let t = from_unix(start, 0);
            list.push(pb::ActiveMonth {
                month: t.date_only().get(..7).unwrap_or_default().to_owned(),
                partial: day_of(first) > start || day_of(last) < add_date(start, 1, -1),
                ..pb::ActiveMonth::default()
            });
        }
        let mut m = Months {
            from,
            start: from,
            list,
        };
        if m.list.len() > MAX_MONTHS {
            let cut = m.list.len() - MAX_MONTHS;
            m.from += cut as i64;
            m.list.drain(..cut);
        }
        m
    }

    fn add(&mut self, s: &[i64], gone: bool) {
        if self.list.is_empty() {
            return;
        }
        let mut was = -1;
        for &sec in s {
            let k = month_of(sec);
            if k != was && k >= self.from {
                if let Some(m) = self.list.get_mut((k - self.from) as usize) {
                    m.active += 1;
                }
            }
            was = k;
        }
        if let Some(&f) = s.first() {
            let k = month_of(f);
            if k >= self.from && k > self.start {
                if let Some(m) = self.list.get_mut((k - self.from) as usize) {
                    m.fresh += 1;
                }
            }
        }
        if let Some(&l) = s.last() {
            let k = month_of(l);
            if gone && k >= self.from {
                if let Some(m) = self.list.get_mut((k - self.from) as usize) {
                    m.quiet += 1;
                }
            }
        }
    }
}

/// The months of the year compared by rows a day.
fn seasons(per_day: &HashMap<i64, i64>, start: i64, first: i64, last: i64) -> (Vec<f64>, i32) {
    let mut sum = [0f64; 12];
    let mut seen = [0i32; 12];
    for k in month_of(first)..=month_of(last) {
        let from = month_start(k);
        let to = add_date(from, 1, 0);
        if from < first || to - DAY > last {
            continue;
        }
        let mut rows = 0;
        let mut d = from;
        while d < to {
            rows += per_day.get(&days_between(d, start)).copied().unwrap_or(0);
            d += DAY;
        }
        let i = k.rem_euclid(12) as usize;
        if let (Some(s), Some(n)) = (sum.get_mut(i), seen.get_mut(i)) {
            *s += rows as f64 / ((to - from) / DAY) as f64;
            *n += 1;
        }
    }
    let least = seen.iter().copied().min().unwrap_or(0);
    if least == 0 {
        return (Vec::new(), 0);
    }
    let mut out = vec![0f64; 12];
    let mut mean = 0.0;
    for (i, o) in out.iter_mut().enumerate() {
        *o = sum[i] / f64::from(seen[i]);
        mean += *o / 12.0;
    }
    if mean == 0.0 {
        return (Vec::new(), 0);
    }
    for o in &mut out {
        *o = (*o / mean * 1000.0).round() / 1000.0;
    }
    (out, least)
}

fn positive(v: &str) -> bool {
    matches!(
        go_lower(v).as_str(),
        "yes" | "true" | "1" | "y" | "ya" | "t"
    )
}

/// What a column says about the answer on its own.
enum Told {
    /// It gives the answer away.
    All,
    Link(pb::AnswerLink),
}

/// The answer, as the other columns are compared with it in the rows kept.
struct Compared<'a> {
    rows: &'a Grid,
    number: bool,
    /// Whether the answer is one of two values.
    two: bool,
    /// Each row's answer as a number: itself, or 1 for the value whose share
    /// is shown and 0 for the others. None where it has none.
    y: Vec<Option<f64>>,
    /// How far the answers are apart; None when there is nothing to compare.
    spread: Option<f64>,
}

/// Where the answer is among the columns of a pass.
const ANSWER: usize = 0;

impl<'a> Compared<'a> {
    fn with(a: &Said, rows: &'a Grid) -> Compared<'a> {
        let number_answer = a.profile.kind == "number";
        let focus = focus(&a.profile.top);
        let y = |row: usize| -> Option<f64> {
            let v = rows.cell(row, ANSWER);
            if v.is_empty() {
                return None;
            }
            if number_answer {
                return number(v).filter(|&f| !a.codes.contains(&fk(f)));
            }
            Some(if v == focus { 1.0 } else { 0.0 })
        };
        let y: Vec<Option<f64>> = (0..rows.len()).map(y).collect();
        let spread = if number_answer {
            let ys: Vec<f64> = y.iter().copied().flatten().collect();
            Some(std(&ys)).filter(|&s| s != 0.0)
        } else {
            (!focus.is_empty()).then_some(1.0)
        };
        Compared {
            rows,
            number: number_answer,
            two: a.profile.top.len() == 2,
            y,
            spread,
        }
    }

    /// Compares a column on its own, the k-th of the pass.
    fn told_by(&self, k: usize, c: &Said) -> Option<Told> {
        let spread = self.spread?;
        let cp = &c.profile;
        if k == ANSWER || !matches!(cp.kind.as_str(), "number" | "category" | "yesno") {
            return None;
        }
        let numbers = cp.kind == "number";
        if gives_away(self.rows, k, ANSWER)
            || numbers
                && (self.number || self.two)
                && number_gives_away(self.rows, k, &self.y, self.number)
        {
            return Some(Told::All);
        }
        let mut link = if numbers && cp.distinct > 6 {
            ranges(self.rows, k, &self.y, &c.codes)?
        } else {
            values(self.rows, k, &self.y)
        };
        if link.groups.len() < 2 {
            return None;
        }
        let (mut lo, mut hi) = (f64::INFINITY, f64::NEG_INFINITY);
        for g in &link.groups {
            lo = lo.min(g.value);
            hi = hi.max(g.value);
        }
        link.column = cp.name.clone();
        link.spread = (hi - lo) / spread;
        Some(Told::Link(link))
    }
}

/// The answer, whose column ac is, with what each column tells about it.
fn answer_profile(
    ac: &pb::ColumnProfile,
    told: Vec<Option<Told>>,
    names: &[String],
    who: Option<usize>,
) -> pb::AnswerProfile {
    let number = ac.kind == "number";
    let mut ap = pb::AnswerProfile {
        column: ac.name.clone(),
        number,
        values: ac.top.clone(),
        ..pb::AnswerProfile::default()
    };
    if !number {
        ap.focus = focus(&ac.top);
    }
    for (j, told) in told.into_iter().enumerate() {
        if Some(j) == who {
            continue;
        }
        match told {
            Some(Told::All) => ap.gives_away.extend(names.get(j).cloned()),
            Some(Told::Link(link)) => ap.links.push(link),
            None => {}
        }
    }
    ap.links.sort_by(|a, b| {
        b.spread
            .partial_cmp(&a.spread)
            .unwrap_or(std::cmp::Ordering::Equal)
    });
    ap.links.truncate(6);
    ap
}

/// The answer whose share is shown.
fn focus(top: &[pb::ValueCount]) -> String {
    if top.len() < 2 {
        return String::new();
    }
    if top.len() == 2 {
        if let Some(v) = top.iter().find(|v| positive(&v.value)) {
            return v.value.clone();
        }
        return top.get(1).map(|v| v.value.clone()).unwrap_or_default();
    }
    let total: i64 = top.iter().map(|v| v.count).sum();
    let mut pick = top.first();
    for v in top {
        if v.count as f64 >= 0.01 * total as f64 {
            pick = Some(v);
        }
    }
    pick.map(|v| v.value.clone()).unwrap_or_default()
}

fn std(v: &[f64]) -> f64 {
    if v.len() < 2 {
        return 0.0;
    }
    let mut m = 0.0;
    for f in v {
        m += f;
    }
    m /= v.len() as f64;
    let mut s = 0.0;
    for f in v {
        s += (f - m) * (f - m);
    }
    (s / (v.len() - 1) as f64).sqrt()
}

/// A column whose values each go with one answer.
fn gives_away(rows: &Grid, col: usize, answer: usize) -> bool {
    let mut by: HashMap<&str, HashMap<&str, usize>> = HashMap::new();
    let mut n = 0usize;
    for r in 0..rows.len() {
        let (x, a) = (rows.cell(r, col), rows.cell(r, answer));
        if x.is_empty() || a.is_empty() {
            continue;
        }
        if !by.contains_key(x) {
            if by.len() > 1000 {
                return false;
            }
            by.insert(x, HashMap::new());
        }
        if let Some(m) = by.get_mut(x) {
            *m.entry(a).or_default() += 1;
        }
        n += 1;
    }
    if n < 30 || by.len() < 2 || by.len() > n / 10 {
        return false;
    }
    let mut answers = HashSet::new();
    let mut pure = 0;
    for m in by.values() {
        // Of equal counts Go takes whichever its map gives first; this
        // takes the answer that sorts first.
        let mut best: Option<(&str, usize)> = None;
        for (&a, &k) in m {
            if best.is_none_or(|(ba, bk)| k > bk || k == bk && a < ba) {
                best = Some((a, k));
            }
        }
        if let Some((a, k)) = best {
            pure += k;
            answers.insert(a);
        }
    }
    answers.len() >= 2 && pure as f64 >= 0.99 * n as f64
}

/// The rows that have an answer, with it.
fn answered(y: &[Option<f64>]) -> impl Iterator<Item = (usize, f64)> + '_ {
    y.iter().enumerate().filter_map(|(r, y)| Some((r, (*y)?)))
}

fn number_gives_away(rows: &Grid, col: usize, y: &[Option<f64>], number_answer: bool) -> bool {
    let (mut xs, mut ys) = (Vec::new(), Vec::new());
    for (r, f) in answered(y) {
        xs.push(number(rows.cell(r, col)).unwrap_or(f64::NAN));
        ys.push(f);
    }
    if number_answer {
        return table::line(&xs, &ys);
    }
    let is: Vec<bool> = ys.iter().map(|&f| f == 1.0).collect();
    table::cut(&xs, &is)
}

fn values(rows: &Grid, col: usize, y: &[Option<f64>]) -> pb::AnswerLink {
    let mut by: HashMap<&str, (i64, f64)> = HashMap::new();
    let mut total = 0i64;
    for (r, f) in answered(y) {
        let x = rows.cell(r, col);
        if x.is_empty() {
            continue;
        }
        if !by.contains_key(x) {
            if by.len() > 5000 {
                continue;
            }
            by.insert(x, (0, 0.0));
        }
        if let Some(a) = by.get_mut(x) {
            a.0 += 1;
            a.1 += f;
        }
        total += 1;
    }
    let least = 10.max(total / 100);
    let mut link = pb::AnswerLink::default();
    for (v, (n, sum)) in by {
        if n >= least {
            link.groups.push(pb::AnswerGroup {
                label: v.to_owned(),
                rows: n,
                value: sum / n as f64,
                ..pb::AnswerGroup::default()
            });
        }
    }
    link.groups
        .sort_by(|a, b| b.rows.cmp(&a.rows).then_with(|| a.label.cmp(&b.label)));
    link.groups.truncate(6);
    link
}

fn ranges(
    rows: &Grid,
    col: usize,
    y: &[Option<f64>],
    codes: &HashSet<u64>,
) -> Option<pb::AnswerLink> {
    let mut ps: Vec<(f64, f64)> = Vec::new();
    for (r, f) in answered(y) {
        let Some(x) = number(rows.cell(r, col)) else {
            continue;
        };
        if codes.contains(&fk(x)) {
            continue;
        }
        ps.push((x, f));
    }
    if ps.len() < 50 {
        return None;
    }
    sort_by(&mut ps, |a, b| a.0 < b.0);
    let mut link = pb::AnswerLink {
        range: true,
        ..pb::AnswerLink::default()
    };
    let n = ps.len();
    let mut prev = 0;
    for g in 0..5 {
        let lo = (g * n / 5).max(prev);
        let mut hi = ((g + 1) * n / 5).max(prev);
        while hi < n && hi > 0 && ps.get(hi).map(|p| p.0) == ps.get(hi - 1).map(|p| p.0) {
            hi += 1;
        }
        prev = hi;
        if lo >= hi {
            continue;
        }
        let mut sum = 0.0;
        for p in ps.get(lo..hi).unwrap_or_default() {
            sum += p.1;
        }
        link.groups.push(pb::AnswerGroup {
            from: ps.get(lo).map_or(0.0, |p| p.0),
            to: ps.get(hi - 1).map_or(0.0, |p| p.0),
            rows: (hi - lo) as i64,
            value: sum / (hi - lo) as f64,
            ..pb::AnswerGroup::default()
        });
    }
    Some(link)
}

pub fn finding(code: &str, level: &str) -> pb::ProfileFinding {
    pb::ProfileFinding {
        code: code.into(),
        level: level.into(),
        ..pb::ProfileFinding::default()
    }
}

/// What's worth a look, most important first; odd is what is odd about the
/// values of single columns, in their order.
fn findings(
    p: &pb::DataProfile,
    mut odd: Vec<pb::ProfileFinding>,
    read: &[TidyColumn],
) -> Vec<pb::ProfileFinding> {
    let mut out = Vec::new();
    if let Some(a) = &p.answer {
        for c in &a.gives_away {
            out.push(pb::ProfileFinding {
                column: c.clone(),
                ..finding("gives_away", "bad")
            });
        }
    }
    for c in read {
        if c.doubt.is_empty() {
            continue;
        }
        let level = if c.doubt == THOUSANDS { "info" } else { "warn" };
        out.push(pb::ProfileFinding {
            column: c.name.clone(),
            values: vec![c.cell.clone(), c.read.clone()],
            ..finding(&format!("read_{}", c.doubt), level)
        });
    }
    if p.duplicates > 0 {
        let level = if p.duplicates * 100 >= MANY_COPIES * p.read {
            "bad"
        } else {
            "warn"
        };
        out.push(pb::ProfileFinding {
            count: p.duplicates,
            total: p.read,
            ..finding("duplicates", level)
        });
    }
    if let Some(t) = &p.time {
        for g in &t.gaps {
            let level = if g.days >= LONG_GAP { "bad" } else { "warn" };
            out.push(pb::ProfileFinding {
                column: p.when.clone(),
                count: i64::from(g.days),
                values: vec![g.from.clone(), g.to.clone()],
                ..finding("gap", level)
            });
        }
        if t.quiet_count > 0 {
            out.push(pb::ProfileFinding {
                column: p.who.clone(),
                count: t.quiet_count,
                total: t.things,
                values: t.quiet.iter().take(3).map(|q| q.id.clone()).collect(),
                ..finding("quiet", "warn")
            });
        }
        if let Some(f) = trend(t) {
            out.push(f);
        }
        if let Some(f) = short_last(t) {
            out.push(f);
        }
        if t.future > 0 {
            out.push(pb::ProfileFinding {
                column: p.when.clone(),
                count: t.future,
                ..finding("future", "warn")
            });
        }
    }
    // Codes in numbers come before values written several ways.
    odd.sort_by_key(|f| f.code != "code");
    out.append(&mut odd);
    for c in &p.columns {
        let empty = p.read - c.filled;
        if p.read > 0 && c.filled > 0 && empty as f64 > 0.05 * p.read as f64 {
            out.push(pb::ProfileFinding {
                column: c.name.clone(),
                count: empty,
                total: p.read,
                ..finding("empty", "warn")
            });
        }
    }
    if let Some(t) = &p.time {
        if t.days >= 28 {
            let sum: i64 = t.weekdays.iter().sum();
            for (d, &n) in t.weekdays.iter().enumerate() {
                if n == 0 && sum / 6 >= 5 {
                    out.push(pb::ProfileFinding {
                        column: p.when.clone(),
                        count: d as i64,
                        ..finding("no_day", "info")
                    });
                }
            }
        }
    }
    for c in &p.columns {
        if c.kind == "same" && c.filled > 0 {
            if let Some(t) = c.top.first() {
                out.push(pb::ProfileFinding {
                    column: c.name.clone(),
                    values: vec![t.value.clone()],
                    ..finding("same", "info")
                });
            }
        }
    }
    let warned = out.iter().any(|f| f.level == "bad" || f.level == "warn");
    if !warned && p.read > 0 {
        out.push(pb::ProfileFinding {
            count: p.read,
            ..finding("ok", "ok")
        });
    }
    out
}

fn mean(v: &[i64]) -> f64 {
    if v.is_empty() {
        return 0.0;
    }
    v.iter().sum::<i64>() as f64 / v.len() as f64
}

fn trend(t: &pb::TimeProfile) -> Option<pb::ProfileFinding> {
    let mut b: &[i64] = &t.buckets;
    if t.last_partial && !b.is_empty() {
        b = b.get(..b.len() - 1).unwrap_or_default();
    }
    if b.len() < 16 {
        return None;
    }
    let n = 13.min(b.len() / 4);
    let start = mean(b.get(..n).unwrap_or_default());
    let end = mean(b.get(b.len() - n..).unwrap_or_default());
    if start <= 0.0 || (end - start).abs() / start < 0.3 {
        return None;
    }
    Some(pb::ProfileFinding {
        a: start,
        b: end,
        count: n as i64,
        ..finding("trend", "warn")
    })
}

fn short_last(t: &pb::TimeProfile) -> Option<pb::ProfileFinding> {
    let b = &t.buckets;
    if !t.last_partial || b.len() < 4 {
        return None;
    }
    let usual = mean(
        b.get(b.len().saturating_sub(9)..b.len() - 1)
            .unwrap_or_default(),
    );
    let last = b.last().copied().unwrap_or(0);
    if (last as f64) < 0.6 * usual {
        return Some(pb::ProfileFinding {
            count: last,
            a: usual,
            ..finding("short_last", "info")
        });
    }
    None
}

fn code_finding(
    cp: &pb::ColumnProfile,
    c: &Col,
    codes: &HashSet<u64>,
) -> Option<pb::ProfileFinding> {
    if codes.is_empty() {
        return None;
    }
    let mut f = pb::ProfileFinding {
        column: cp.name.clone(),
        a: cp.min,
        b: cp.max,
        ..finding("code", "warn")
    };
    // Go lists the codes in its map's order, which is random; these are
    // in the order of the cells that hold them.
    let mut hits: Vec<(&String, f64, i64)> = c
        .counts
        .iter()
        .filter_map(|(v, &n)| {
            number(v)
                .filter(|x| codes.contains(&fk(*x)))
                .map(|x| (v, x, n))
        })
        .collect();
    hits.sort_by(|a, b| a.0.cmp(b.0));
    for (_, x, n) in hits {
        f.count += n;
        f.values.push(format_f(x));
    }
    Some(f)
}

/// One value written several ways.
fn variants(cp: &pb::ColumnProfile, c: &Col) -> Option<pb::ProfileFinding> {
    if c.more {
        return None;
    }
    let mut groups: HashMap<String, Vec<String>> = HashMap::new();
    for v in c.counts.keys() {
        let k = go_lower(v).split_whitespace().collect::<Vec<_>>().join(" ");
        groups.entry(k).or_default().push(v.clone());
    }
    if groups.len() == c.counts.len() {
        return None;
    }
    let mut f = pb::ProfileFinding {
        column: cp.name.clone(),
        count: groups.len() as i64,
        total: c.counts.len() as i64,
        ..finding("variants", "warn")
    };
    // Go's groups hold their values in its map's order; these are sorted,
    // one of the orders Go may give.
    let mut biggest: Vec<String> = Vec::new();
    let mut most = 0i64;
    for g in groups.values_mut() {
        if g.len() < 2 {
            continue;
        }
        g.sort();
        let n: i64 = g
            .iter()
            .map(|v| c.counts.get(v).copied().unwrap_or(0))
            .sum();
        if n > most || n == most && g.concat() < biggest.concat() {
            biggest = g.clone();
            most = n;
        }
    }
    let count = |v: &String| c.counts.get(v).copied().unwrap_or(0);
    // Go's insertion sort: more rows first, then by value.
    for i in 1..biggest.len() {
        let mut j = i;
        while j > 0
            && (count(&biggest[j]) > count(&biggest[j - 1])
                || count(&biggest[j]) == count(&biggest[j - 1]) && biggest[j] < biggest[j - 1])
        {
            biggest.swap(j, j - 1);
            j -= 1;
        }
    }
    biggest.truncate(3);
    f.values = biggest;
    Some(f)
}

/// A serious finding in a sentence.
pub fn says(f: &pb::ProfileFinding, p: &pb::DataProfile) -> String {
    match f.code.as_str() {
        "gives_away" => {
            let answer = p.answer.as_ref().map(|a| a.column.as_str()).unwrap_or("");
            format!(
                "{} gives the answer away: it matches {answer} in nearly every row.",
                f.column
            )
        }
        "gap" => match f.values.as_slice() {
            [a, b] => format!(
                "Nothing from {a} to {b}, {} days with no rows at all.",
                f.count
            ),
            _ => format!("{} days with no rows at all.", f.count),
        },
        "duplicates" => format!(
            "{} of {} rows are exact copies of others.",
            f.count, f.total
        ),
        c => format!("{c}."),
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::panic)]
mod tests {
    use super::*;
    use kinetio_http::protobuf::Message;
    use serde_json::{json, Value};

    /// A large table built the same way as the Go program built it, past
    /// the rows and numbers kept whole.
    fn big(kind: &str) -> String {
        let cats = [
            "Jakarta", "jakarta", "Bandung", "Surabaya", "Medan", "Bali", "JAKARTA ",
        ];
        let mut b = String::new();
        match kind {
            "rows" => {
                b.push_str("n,c,k,answer\n");
                for i in 0..60_000usize {
                    let a = ["yes", "no", "no"][(i * 31) % 3];
                    b.push_str(&format!(
                        "{},{},{},{a}\n",
                        (i * 7919) % 100_003,
                        cats[i % 7],
                        i % 13
                    ));
                }
            }
            _ => {
                b.push_str("n\n");
                for i in 0..205_000i64 {
                    let v = if i % 997 == 0 {
                        -999
                    } else {
                        (i * 7919) % 100_003
                    };
                    b.push_str(&format!("{v}\n"));
                }
            }
        }
        b
    }

    fn shown(p: Result<pb::DataProfile, String>) -> Value {
        match p {
            Ok(p) => serde_json::from_slice(&p.encode_json_to_vec()).unwrap(),
            Err(e) => Value::from(format!("error: {e}")),
        }
    }

    /// testdata/tidy.json holds the Go code's own profiles of tables (some
    /// tidied first, as ProfileData tidies them), of its tidy cases and
    /// of every table in testdata/tables.json. How many columns are looked at
    /// together changes nothing.
    #[test]
    fn tables_are_profiled() {
        let all: Value = serde_json::from_str(include_str!(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../mimir-data/testdata/tidy.json"
        )))
        .unwrap();
        let tables: Value = serde_json::from_str(include_str!(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../mimir-data/testdata/tables.json"
        )))
        .unwrap();
        let mut bad = Vec::new();
        let cases = all["profiles"].as_array().unwrap();
        for (n, c) in cases.iter().enumerate() {
            let csv = if let Some(i) = c["TidyAt"].as_u64() {
                all["tidy"][i as usize]["CSV"].as_str().unwrap().to_owned()
            } else if let Some(i) = c["TableAt"].as_u64() {
                tables["tables"][i as usize]["CSV"]
                    .as_str()
                    .unwrap()
                    .to_owned()
            } else if let Some(k) = c["Big"].as_str() {
                big(k)
            } else {
                c["CSV"].as_str().unwrap_or_default().to_owned()
            };
            let t = if c["Tidy"].as_bool().unwrap_or(false) {
                super::super::tidy::read(csv.as_bytes(), false, &[])
            } else {
                super::super::tidy::Tidied {
                    csv: csv.into_bytes(),
                    columns: Vec::new(),
                }
            };
            let o = Options {
                answer: c["Answer"].as_str().unwrap(),
                now: c["Now"].as_i64().unwrap(),
                read: &t.columns,
            };
            let got = shown(of(&t.csv, &o));
            if got != c["Profile"] {
                bad.push(format!("#{n}: {got}\n   want {}", c["Profile"]));
            }
            let parts = shown(in_parts(&t.csv, &o, 1 + n % 3));
            if parts != got {
                bad.push(format!("#{n} in parts: {parts}\n   whole {got}"));
            }
        }
        assert!(cases.len() > 900);
        assert!(bad.is_empty(), "{} differ:\n{}", bad.len(), bad.join("\n"));
    }

    /// Of a table this long, rows and numbers are picked at random, the same
    /// ones whichever columns are looked at together.
    #[test]
    fn a_long_table_is_the_same_in_parts() {
        let mut b = String::from("a,b,late,c\n");
        for i in 0..KEEP_NUMBERS + 3000 {
            let late = ["yes", "no", "no"][i * 31 % 3];
            b.push_str(&format!(
                "{},x{},{late},{}\n",
                i * 7919 % 100_003,
                i % 7,
                i % 1009
            ));
        }
        let o = Options {
            answer: "late",
            ..Options::default()
        };
        let whole = shown(of(b.as_bytes(), &o));
        assert_eq!(whole["read"], json!((KEEP_NUMBERS + 3000).to_string()));
        assert_eq!(shown(in_parts(b.as_bytes(), &o, 1)), whole);
    }

    #[test]
    fn a_table_with_too_many_columns_is_refused() {
        let wide = |n: usize| format!("{}\n", vec!["a"; n].join(","));
        let of = |b: &str| of(b.as_bytes(), &Options::default());
        assert_eq!(of(&wide(1001)).unwrap().columns.len(), 1001);
        assert_eq!(of(&wide(1002)).unwrap_err(), "at most 1001 columns");
        assert_eq!(
            of(&",".repeat(1 << 20)).unwrap_err(),
            "at most 1001 columns"
        );
    }
}
