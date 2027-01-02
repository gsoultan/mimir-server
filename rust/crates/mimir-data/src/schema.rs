// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! A table's columns and the numbers a row becomes. Columns are found from
//! their cells, so a dataset described here reads the same there.

use std::borrow::Cow;
use std::collections::{HashMap, HashSet};
use std::hash::{BuildHasher, BuildHasherDefault, DefaultHasher};
use std::sync::LazyLock;

use serde_json::{json, Map, Value};

use crate::dates::{self, Style};
use crate::plain;
use crate::unicode;

pub const NUMBER: &str = "number";
pub const CATEGORY: &str = "category";
pub const YES_NO: &str = "yesno";
pub const TEXT: &str = "text";
pub const PHOTO: &str = "photo";
pub const DATE: &str = "date";
pub const ID: &str = "id";
pub const KEY: &str = "key";

pub fn valid_kind(k: &str) -> bool {
    matches!(k, NUMBER | CATEGORY | YES_NO | TEXT | PHOTO | DATE | ID)
}

pub const MAX_VALUES: usize = 50;
pub const TEXT_DIMS: usize = 128;
pub const WIDE_TEXT: usize = 1024;
const TEXT_BUDGET: usize = 2048;
pub const MAX_WIDTH: usize = 4096;
pub const MAX_WORDS: usize = 500;
pub const DATE_WIDTH: usize = 4;
pub const PHOTO_SIZE: i64 = 48;
pub const PHOTO_PIXELS: i64 = 3 * PHOTO_SIZE * PHOTO_SIZE;
pub const IS_EMPTY: &str = " is empty";

/// One input column and how it becomes numbers.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Column {
    pub name: String,
    pub kind: String,
    pub values: Vec<String>,
    pub fill: f64,
    pub min: f64,
    pub max: f64,
    pub reads: String,
    pub blank: bool,
    pub dims: usize,
    pub when: bool,
}

fn jstr(v: &Value, k: &str) -> String {
    v.get(k).and_then(Value::as_str).unwrap_or("").to_owned()
}

impl Column {
    /// A column as JSON keeps it.
    pub fn from_json(v: &Value) -> Column {
        Column {
            name: jstr(v, "name"),
            kind: jstr(v, "kind"),
            values: v
                .get("values")
                .and_then(Value::as_array)
                .map(|a| {
                    a.iter()
                        .map(|x| x.as_str().unwrap_or("").to_owned())
                        .collect()
                })
                .unwrap_or_default(),
            fill: v.get("fill").and_then(Value::as_f64).unwrap_or(0.0),
            min: v.get("min").and_then(Value::as_f64).unwrap_or(0.0),
            max: v.get("max").and_then(Value::as_f64).unwrap_or(0.0),
            reads: jstr(v, "reads"),
            blank: v.get("blank").and_then(Value::as_bool).unwrap_or(false),
            dims: v
                .get("dims")
                .and_then(Value::as_u64)
                .and_then(|n| usize::try_from(n).ok())
                .unwrap_or(0),
            when: v.get("when").and_then(Value::as_bool).unwrap_or(false),
        }
    }

    /// The column, its empty fields left out.
    pub fn to_json(&self) -> Value {
        let mut m = Map::new();
        m.insert("name".into(), json!(self.name));
        m.insert("kind".into(), json!(self.kind));
        if !self.values.is_empty() {
            m.insert("values".into(), json!(self.values));
        }
        for (k, f) in [("fill", self.fill), ("min", self.min), ("max", self.max)] {
            if f != 0.0 {
                m.insert(k.into(), json!(f));
            }
        }
        if !self.reads.is_empty() {
            m.insert("reads".into(), json!(self.reads));
        }
        if self.blank {
            m.insert("blank".into(), json!(true));
        }
        if self.dims > 0 {
            m.insert("dims".into(), json!(self.dims));
        }
        if self.when {
            m.insert("when".into(), json!(true));
        }
        Value::Object(m)
    }

    fn text_dims(&self) -> usize {
        if self.dims > 0 {
            self.dims
        } else {
            TEXT_DIMS
        }
    }

    pub fn width(&self) -> usize {
        match self.kind.as_str() {
            CATEGORY => self.values.len(),
            TEXT => self.text_dims(),
            DATE => DATE_WIDTH,
            PHOTO | ID => 0,
            _ if self.blank => 2,
            _ => 1,
        }
    }

    /// The names of the numbers the column becomes.
    pub fn features(&self) -> Vec<String> {
        let n = &self.name;
        match self.kind.as_str() {
            CATEGORY => self.values.iter().map(|v| format!("{n}={v}")).collect(),
            TEXT => (0..self.text_dims()).map(|i| format!("{n}#{i}")).collect(),
            DATE => vec![
                format!("{n} year"),
                format!("{n} month"),
                format!("{n} weekday"),
                format!("{n} day"),
            ],
            PHOTO | ID => Vec::new(),
            _ if self.blank => vec![n.clone(), format!("{n}{IS_EMPTY}")],
            _ => vec![n.clone()],
        }
    }

    /// A cell as the examples hold it.
    pub fn plain<'a>(&self, v: &'a str) -> Cow<'a, str> {
        plain_cell(&self.kind, &self.reads, v)
    }
}

/// A cell as the examples of a column of this kind, read this way, hold it.
pub fn plain_cell<'a>(kind: &str, reads: &str, v: &'a str) -> Cow<'a, str> {
    let nothing = Cow::Borrowed("");
    if reads.is_empty() {
        return Cow::Borrowed(v);
    }
    if plain::empty(v) {
        return nothing;
    }
    match kind {
        NUMBER => {
            if plain::empty_word(v) {
                return nothing;
            }
            if let Some(number) = plain::number(v, reads == "comma") {
                return number;
            }
        }
        DATE if !dates::is_plain_date(v) => {
            if let Some((date, _)) = dates::date(v, Style::of(reads)) {
                return Cow::Owned(date);
            }
        }
        YES_NO if plain::empty_word(v) => return nothing,
        _ => {}
    }
    Cow::Borrowed(v)
}

fn text_dims_for(n: usize) -> usize {
    let mut d = WIDE_TEXT;
    while n > 0 && d > TEXT_DIMS && d * n > TEXT_BUDGET {
        d /= 2;
    }
    d
}

/// Go's `Features` of a row.
pub fn features(cols: &[Column]) -> Vec<String> {
    cols.iter().flat_map(Column::features).collect()
}

pub fn photo_column(cols: &[Column]) -> Option<usize> {
    cols.iter().position(|c| c.kind == PHOTO)
}

/// Each character's simple lower case.
pub fn go_lower(s: &str) -> String {
    if s.is_ascii() {
        return s.to_ascii_lowercase();
    }
    s.chars().map(lower_char).collect()
}

pub fn lower_char(c: char) -> char {
    if c == '\u{130}' {
        return 'i';
    }
    let mut l = c.to_lowercase();
    match (l.next(), l.next()) {
        (Some(x), None) => x,
        _ => c,
    }
}

fn in_table(t: &[(u32, u32)], c: char) -> bool {
    let c = u32::from(c);
    t.binary_search_by(|&(lo, hi)| {
        if hi < c {
            std::cmp::Ordering::Less
        } else if lo > c {
            std::cmp::Ordering::Greater
        } else {
            std::cmp::Ordering::Equal
        }
    })
    .is_ok()
}

pub fn word_char(c: char) -> bool {
    if c.is_ascii() {
        return c.is_ascii_alphanumeric();
    }
    in_table(unicode::LETTERS, c) || in_table(unicode::DIGITS, c)
}

pub fn count_words(s: &str) -> usize {
    let (mut n, mut inside) = (0, false);
    for c in s.chars() {
        if word_char(c) {
            if !inside {
                n += 1;
            }
            inside = true;
        } else {
            inside = false;
        }
    }
    n
}

pub fn words(s: &str) -> Vec<String> {
    go_lower(s)
        .split(|c: char| !word_char(c))
        .filter(|w| !w.is_empty())
        .map(str::to_owned)
        .collect()
}

/// Go's `strconv.ParseFloat(v, 64)` when it gives no error: a number, an
/// infinity or NaN written as such; None where Go gives an error,
/// overflow included.
pub fn go_float(v: &str) -> Option<f64> {
    let (neg, body) = match v.as_bytes().first() {
        Some(b'-') => (true, &v[1..]),
        Some(b'+') => (false, &v[1..]),
        _ => (false, v),
    };
    let low = body.to_ascii_lowercase();
    if low == "inf" || low == "infinity" {
        return Some(if neg {
            f64::NEG_INFINITY
        } else {
            f64::INFINITY
        });
    }
    if low == "nan" {
        return (body.len() == v.len()).then_some(f64::NAN);
    }
    if low.starts_with("0x") {
        return plain::go_parse_float(v);
    }
    if low.contains("inf") || low.contains("nan") {
        return None;
    }
    let f: f64 = if v.contains('_') {
        if !underscore_ok(v) {
            return None;
        }
        v.replace('_', "").parse().ok()?
    } else {
        v.parse().ok()?
    };
    f.is_finite().then_some(f)
}

/// Go's `strconv.underscoreOK` for a decimal number: an underscore only
/// between two digits.
fn underscore_ok(v: &str) -> bool {
    let b = v.strip_prefix(['-', '+']).unwrap_or(v).as_bytes();
    let mut saw = b'^';
    for &c in b {
        if c.is_ascii_digit() {
            saw = b'0';
        } else if c == b'_' {
            if saw != b'0' {
                return false;
            }
            saw = b'_';
        } else if saw == b'_' {
            return false;
        } else {
            saw = b'!';
        }
    }
    saw != b'_'
}

pub fn parse_number(v: &str) -> Option<f64> {
    plain::parse_number(v)
}

/// Yes and no words as 1 or 0.
fn parse_yes_no(v: &str) -> (f32, bool) {
    match plain::yes_no(v) {
        Some(true) => (1.0, true),
        Some(false) => (0.0, true),
        None => (0.0, false),
    }
}

pub fn is_photo_name(name: &str) -> bool {
    matches!(
        go_lower(ext(name)).as_str(),
        ".jpg" | ".jpeg" | ".png" | ".gif"
    )
}

pub fn is_sound_name(name: &str) -> bool {
    ext(name).eq_ignore_ascii_case(".wav")
}

pub fn ext(p: &str) -> &str {
    for (i, b) in p.bytes().enumerate().rev() {
        if b == b'/' {
            break;
        }
        if b == b'.' {
            return &p[i..];
        }
    }
    ""
}

static ID_NAME: LazyLock<Option<regex::Regex>> = LazyLock::new(|| {
    regex::Regex::new(
        r"(?i)(^|[_\t\n\f\r -])(id|no|nr|num|number|code|key|uuid|guid)$|^id[_\t\n\f\r -]|^(id|uuid|guid)$",
    )
    .ok()
});

/// A column named like an id.
pub fn id_name(name: &str) -> bool {
    let n = name.trim();
    if ID_NAME.as_ref().is_some_and(|r| r.is_match(n)) {
        return true;
    }
    let b = n.as_bytes();
    b.len() > 2 && (n.ends_with("Id") || n.ends_with("ID")) && b[b.len() - 3].is_ascii_lowercase()
}

pub fn is_uuid(v: &str) -> bool {
    let v = v.strip_prefix('{').unwrap_or(v);
    let v = v.strip_suffix('}').unwrap_or(v);
    let b = v.as_bytes();
    match b.len() {
        36 => b.iter().enumerate().all(|(i, &c)| {
            if matches!(i, 8 | 13 | 18 | 23) {
                c == b'-'
            } else {
                c.is_ascii_hexdigit()
            }
        }),
        32 => b.iter().all(u8::is_ascii_hexdigit),
        _ => false,
    }
}

/// One word with a digit and a letter, like INV-000123.
fn is_code(v: &str) -> bool {
    if v.len() > 64 {
        return false;
    }
    let (mut digit, mut letter) = (false, false);
    for b in v.bytes() {
        match b {
            b' ' | b'\t' => return false,
            b'0'..=b'9' => digit = true,
            b'a'..=b'z' | b'A'..=b'Z' => letter = true,
            _ => {}
        }
    }
    digit && letter
}

const COUNT_CAP: usize = 1024;
/// How long the different values of a column may be together that are counted as
/// they come: those of a category are short, and texts may be a book each.
const COUNT_BYTES: usize = 1 << 20;
/// How many cells are counted at a time in columns with more different
/// values than that, as many as one column of the largest table has: a value
/// that differs takes about a hundred bytes.
const COUNT_CELLS: usize = 1_000_000;
const ID_LOOK: usize = 2000;
const MIN_ID_CELLS: usize = 20;

/// A number that hardly any two values share, the same every time, to tell how
/// many different ones there are without holding them: a text may be long.
pub fn stands_for(v: &str) -> u64 {
    BuildHasherDefault::<DefaultHasher>::default().hash_one(v)
}

/// What a Detector knows of one column so far.
#[derive(Default)]
struct Detected {
    kind: String,
    filled: usize,
    length: usize,
    numbers: bool,
    yesno: bool,
    photos: bool,
    /// What stands for each of the first different values, all small letters.
    seen: HashSet<u64>,
    sentences: usize,
    sentence_long: usize,
    looked: usize,
    dates: usize,
    years: f64,
    sum: f64,
    min: f64,
    max: f64,
    nums: usize,
    count: Option<HashMap<String, usize>>,
    counted: usize,
    id_name: bool,
    /// What stands for each of the different values of the first cells.
    firsts: Option<HashSet<u64>>,
    id_cells: usize,
    uuids: usize,
    codes: usize,
}

impl Detected {
    fn number(&mut self, f: f64) {
        if self.nums == 0 || f < self.min {
            self.min = f;
        }
        if self.nums == 0 || f > self.max {
            self.max = f;
        }
        self.sum += f;
        self.nums += 1;
    }

    fn likely_id(&self) -> bool {
        let Some(firsts) = &self.firsts else {
            return false;
        };
        if self.id_cells < MIN_ID_CELLS || self.filled < MIN_ID_CELLS {
            return false;
        }
        let mut distinct = 0.98;
        if self.long_codes() {
            distinct = 0.5;
        }
        if (firsts.len() as f64) < distinct * self.id_cells as f64
            || self.looked > 0 && self.dates * 10 >= self.looked * 9
        {
            return false;
        }
        let most = 0.9 * self.id_cells as f64;
        if self.id_name {
            return true;
        }
        if self.numbers || self.yesno || self.photos {
            return false;
        }
        self.uuids as f64 >= most || self.codes as f64 >= most
    }

    /// Long codes such as 0191d2c5-ff2b-7659-959b-799f262dedb8, which aren't
    /// words however often they come back.
    fn long_codes(&self) -> bool {
        self.id_cells > 0 && self.uuids * 10 >= self.id_cells * 9
    }

    fn guess(&self) -> &'static str {
        if self.likely_id() {
            ID
        } else if self.filled == 0 || self.numbers {
            NUMBER
        } else if self.yesno {
            YES_NO
        } else if self.photos {
            PHOTO
        } else if self.looked > 0 && self.dates * 10 >= self.looked * 9 {
            DATE
        } else if self.seen.len() <= MAX_VALUES * 4
            && (self.length / self.filled <= 30
                || self.long_codes() && self.seen.len() * 2 <= self.filled)
            && !(self.sentences > 0 && self.sentence_long * 2 > self.sentences)
        {
            CATEGORY
        } else {
            TEXT
        }
    }
}

/// A table's columns found from its cells, read one at a time.
pub struct Detector {
    names: Vec<String>,
    cols: Vec<Detected>,
}

impl Detector {
    pub fn new(names: &[String], hints: &HashMap<String, String>) -> Detector {
        let cols = names
            .iter()
            .map(|name| Detected {
                kind: hints
                    .get(name)
                    .filter(|k| valid_kind(k))
                    .cloned()
                    .unwrap_or_default(),
                numbers: true,
                yesno: true,
                photos: true,
                count: Some(HashMap::new()),
                id_name: id_name(name),
                firsts: Some(HashSet::new()),
                ..Detected::default()
            })
            .collect();
        Detector {
            names: names.to_vec(),
            cols,
        }
    }

    /// Cell v of column j.
    pub fn add(&mut self, j: usize, v: &str) {
        let Some(c) = self.cols.get_mut(j) else {
            return;
        };
        let v = v.trim();
        if c.kind == NUMBER {
            if let Some(f) = parse_number(v) {
                c.number(f);
            }
        }
        if v.is_empty() {
            return;
        }
        c.filled += 1;
        if c.kind.is_empty() || c.kind == CATEGORY {
            if let Some(count) = &mut c.count {
                if let Some(n) = count.get_mut(v) {
                    *n += 1;
                } else if count.len() < COUNT_CAP && c.counted + v.len() <= COUNT_BYTES {
                    c.counted += v.len();
                    count.insert(v.to_owned(), 1);
                } else {
                    c.count = None;
                }
            }
        }
        if (c.kind == DATE || c.kind.is_empty() && !c.numbers) && c.looked < 1000 {
            c.looked += 1;
            if let Some(t) = dates::parse_date(v) {
                c.dates += 1;
                c.years += t.year_of();
            }
        }
        if !c.kind.is_empty() {
            return;
        }
        c.length += v.len();
        if c.id_cells < ID_LOOK {
            c.id_cells += 1;
            if let Some(f) = &mut c.firsts {
                f.insert(stands_for(v));
            }
            if is_uuid(v) {
                c.uuids += 1;
            }
            if is_code(v) {
                c.codes += 1;
            }
            if c.id_cells == ID_LOOK && !c.likely_id() {
                c.firsts = None; // settled: not an id
            }
        }
        if c.numbers {
            match go_float(v) {
                None => c.numbers = false,
                Some(f) if f.is_finite() => c.number(f),
                Some(_) => {}
            }
        }
        if c.yesno && plain::yes_no(v).is_none() {
            c.yesno = false;
        }
        c.photos = c.photos && is_photo_name(v);
        if c.seen.len() <= MAX_VALUES * 4 {
            c.seen.insert(stands_for(&go_lower(v)));
        }
        if c.sentences < 1000 {
            c.sentences += 1;
            if v.split_whitespace().count() >= 3 {
                c.sentence_long += 1;
            }
        }
    }

    /// Which columns hold long codes rather than words.
    pub fn codes(&self) -> Vec<bool> {
        self.cols.iter().map(Detected::long_codes).collect()
    }

    /// Replay adds every cell again, for a category column with too many
    /// values to count the first time. It may be asked to more than once (see
    /// [`COUNT_CELLS`]).
    pub fn columns(&self, replay: impl FnMut(&mut dyn FnMut(usize, &str))) -> Vec<Column> {
        let mut cols = Vec::with_capacity(self.names.len());
        let mut recount = Vec::new();
        for (j, (name, c)) in self.names.iter().zip(&self.cols).enumerate() {
            let k = if c.kind.is_empty() {
                c.guess().to_owned()
            } else {
                c.kind.clone()
            };
            let mut col = Column {
                name: name.clone(),
                kind: k,
                ..Column::default()
            };
            if col.kind == NUMBER && c.nums > 0 {
                col.fill = c.sum / c.nums as f64;
                col.min = c.min;
                col.max = c.max;
            } else if col.kind == DATE && c.dates > 0 {
                col.fill = c.years / c.dates as f64;
            } else if col.kind == CATEGORY {
                match &c.count {
                    None => recount.push(j),
                    Some(count) => col.values = top_values(count),
                }
            }
            cols.push(col);
        }
        let texts = cols.iter().filter(|c| c.kind == TEXT).count();
        for c in &mut cols {
            if c.kind == TEXT {
                c.dims = text_dims_for(texts);
            }
        }
        self.recount(&mut cols, recount, COUNT_CELLS, replay);
        cols
    }

    /// The values of the category columns at these places, counted for as many
    /// columns at a time as have `at_once` cells together, or for one: that is
    /// all there is in memory however many columns there are.
    fn recount(
        &self,
        cols: &mut [Column],
        places: Vec<usize>,
        at_once: usize,
        mut replay: impl FnMut(&mut dyn FnMut(usize, &str)),
    ) {
        let mut places = places.into_iter().peekable();
        while places.peek().is_some() {
            let mut counts: HashMap<usize, HashMap<String, usize>> = HashMap::new();
            let mut cells = 0;
            let filled = |j: usize| self.cols.get(j).map_or(0, |c| c.filled);
            while let Some(j) = places.next_if(|&j| cells == 0 || cells + filled(j) <= at_once) {
                cells += filled(j).max(1);
                counts.insert(j, HashMap::new());
            }
            replay(&mut |j, v| {
                let v = v.trim();
                let Some(count) = counts.get_mut(&j).filter(|_| !v.is_empty()) else {
                    return;
                };
                match count.get_mut(v) {
                    Some(n) => *n += 1,
                    None => {
                        count.insert(v.to_owned(), 1);
                    }
                }
            });
            for (j, count) in &counts {
                if let Some(c) = cols.get_mut(*j) {
                    c.values = top_values(count);
                }
            }
        }
    }
}

/// The most common values, most common first.
fn top_values(count: &HashMap<String, usize>) -> Vec<String> {
    let mut vals: Vec<(&String, usize)> = count.iter().map(|(k, &n)| (k, n)).collect();
    vals.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(b.0)));
    vals.into_iter()
        .take(MAX_VALUES)
        .map(|(k, _)| k.clone())
        .collect()
}

/// The numbers of one row, appended to dst. miss is called with each filled
/// cell of a number column that holds no number.
pub fn encode_row(
    dst: &mut Vec<f32>,
    cols: &[Column],
    cells: &[String],
    mut miss: impl FnMut(usize),
) {
    for (i, c) in cols.iter().enumerate() {
        let raw = cells.get(i).map(|s| s.trim()).unwrap_or("");
        let v = c.plain(raw);
        match c.kind.as_str() {
            NUMBER => {
                let n = parse_number(&v);
                if n.is_none() && !v.is_empty() {
                    miss(i);
                }
                dst.push(n.unwrap_or(c.fill) as f32);
                if c.blank {
                    dst.push(if n.is_none() { 1.0 } else { 0.0 });
                }
            }
            YES_NO => {
                let (b, ok) = parse_yes_no(&v);
                dst.push(b);
                if c.blank {
                    dst.push(if ok { 0.0 } else { 1.0 });
                }
            }
            CATEGORY => {
                let at = c.values.iter().position(|x| *x == v);
                for j in 0..c.values.len() {
                    dst.push(if Some(j) == at { 1.0 } else { 0.0 });
                }
            }
            TEXT => encode_text(dst, &v, c.text_dims()),
            DATE => match dates::parse_date(&v) {
                Some(t) => {
                    dst.push(t.year_of() as f32);
                    dst.push(t.month as f32);
                    dst.push(t.weekday() as f32);
                    dst.push(t.day as f32);
                }
                None => {
                    dst.push(c.fill as f32);
                    dst.extend([0.0, 0.0, 0.0]);
                }
            },
            KEY => {
                let at = c
                    .values
                    .iter()
                    .position(|x| *x == v)
                    .unwrap_or(c.values.len());
                dst.push(at as f32);
            }
            _ => {}
        }
    }
}

/// Each word's 32-bit FNV-1a hash picks a slot, the counts scaled to length 1;
/// only the first MAX_WORDS words count.
fn encode_text(dst: &mut Vec<f32>, s: &str, dims: usize) {
    const OFFSET: u32 = 2_166_136_261;
    const PRIME: u32 = 16_777_619;
    let at = dst.len();
    dst.resize(at + dims, 0.0);
    let Some(out) = dst.get_mut(at..) else {
        return;
    };
    let d = u32::try_from(dims).unwrap_or(1).max(1);
    let mut words = 0;
    let (mut h, mut inside) = (OFFSET, false);
    let slot = |h: u32, out: &mut [f32]| {
        if let Some(x) = out.get_mut(usize::try_from(h % d).unwrap_or(0)) {
            *x += 1.0;
        }
    };
    let mut stopped = false;
    for r in s.chars() {
        if word_char(r) {
            let r = lower_char(r);
            let mut buf = [0u8; 4];
            for b in r.encode_utf8(&mut buf).bytes() {
                h = (h ^ u32::from(b)).wrapping_mul(PRIME);
            }
            inside = true;
            continue;
        }
        if inside {
            slot(h, out);
            h = OFFSET;
            inside = false;
            words += 1;
            if words == MAX_WORDS {
                stopped = true;
                break;
            }
        }
    }
    if inside && !stopped && words < MAX_WORDS {
        slot(h, out);
    }
    let mut norm = 0f64;
    for x in out.iter_mut() {
        if *x > 0.0 {
            *x = f64::from(*x).ln_1p() as f32;
            norm += f64::from(*x * *x);
        }
    }
    if norm > 0.0 {
        let scale = (1.0 / norm.sqrt()) as f32;
        for x in out.iter_mut() {
            *x *= scale;
        }
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::panic)]
mod tests {
    use super::*;

    /// Long texts aren't held while their column is looked at, and one that is said
    /// to be a category of them gets its values all the same.
    #[test]
    fn long_texts_are_not_held() {
        let text = |i| format!("{i} {}", "a long story ".repeat(400));
        let texts: Vec<String> = (0..300).map(text).collect();
        for (hint, kind, values) in [("", TEXT, 0), (CATEGORY, CATEGORY, MAX_VALUES)] {
            let hints = HashMap::from([("story".to_owned(), hint.to_owned())]);
            let mut d = Detector::new(&["story".to_owned()], &hints);
            texts.iter().for_each(|t| d.add(0, t));
            assert!(d.cols[0].count.is_none());
            let got = d.columns(|add| texts.iter().for_each(|t| add(0, t)));
            assert_eq!((got[0].kind.as_str(), got[0].values.len()), (kind, values));
        }
    }

    #[test]
    fn names_ids() {
        for n in [
            "id",
            "ID",
            "customer_id",
            "order no",
            "Invoice-Number",
            "customerId",
            "id_x",
            "uuid",
        ] {
            assert!(id_name(n), "{n}");
        }
        for n in ["idea", "valid", "kid", "amount"] {
            assert!(!id_name(n), "{n}");
        }
        assert!(is_uuid("{0190a0b1-0000-7000-8000-000000000001}"));
        assert!(!is_uuid("0190a0b1-0000-7000-8000-00000000000"));
        assert_eq!(count_words("Héllo, wörld 42!x"), 4);
        assert_eq!(ext("a/b.c/d"), "");
        assert!(is_photo_name("photos/1.JPG"));
    }

    /// A few columns at a time or all at once, the same values are found.
    #[test]
    fn many_values_are_counted_a_few_columns_at_a_time() {
        let names: Vec<String> = (0..5).map(|j| format!("c{j}")).collect();
        let hints = names.iter().map(|n| (n.clone(), CATEGORY.to_owned()));
        // 1,500 different values in 2,000 cells, some of them more than once.
        let cells = |add: &mut dyn FnMut(usize, &str)| {
            for i in 0..2000usize {
                (0..5).for_each(|j| add(j, &format!("v{}", (i * (j + 1)) % 1500)));
            }
        };
        let mut detector = Detector::new(&names, &hints.collect());
        cells(&mut |j, v| detector.add(j, v));
        let mut looks = 0;
        let want = detector.columns(|add| {
            looks += 1;
            cells(add);
        });
        assert_eq!(looks, 1);
        assert!(want.iter().all(|c| c.values.len() == MAX_VALUES));

        let mut got = want.clone();
        got.iter_mut().for_each(|c| c.values.clear());
        looks = 0;
        detector.recount(&mut got, (0..5).collect(), 4000, |add| {
            looks += 1;
            cells(add);
        });
        assert_eq!((looks, got), (3, want));
    }

    /// testdata/tables.json holds the Go code's own answers.
    #[test]
    fn numbers_read() {
        let all: Value = serde_json::from_str(include_str!("../testdata/tables.json")).unwrap();
        let mut bad = Vec::new();
        for c in all["numbers"].as_array().unwrap() {
            let v = c["V"].as_str().unwrap();
            for (name, comma) in [("usual", false), ("comma", true)] {
                let got = match plain::number_mark(v, comma) {
                    Some((o, m)) => format!("{o}|{}|true", m as i32),
                    None => "false".to_owned(),
                };
                let want = c["Out"][name].as_str().unwrap();
                let want = if want.ends_with("|false") {
                    "false"
                } else {
                    want
                };
                if got != want {
                    bad.push(format!("{v:?} {name}: {got} want {want}"));
                }
            }
            let parse = parse_number(v).map_or("-".to_owned(), |f| format!("{f:?}"));
            let want = c["Parse"].as_str().unwrap();
            if want != "-" && want.parse::<f64>().ok() != parse_number(v)
                || want == "-" && parse != "-"
            {
                bad.push(format!("{v:?}: parse {parse} want {want}"));
            }
            let float = go_float(v);
            match c["Float"].as_str().unwrap() {
                "err" if float.is_some() => bad.push(format!("{v:?}: float {float:?}")),
                "err" => {}
                w => {
                    let w = match w {
                        "+Inf" => f64::INFINITY,
                        "-Inf" => f64::NEG_INFINITY,
                        _ => w.parse().unwrap(),
                    };
                    if !float.is_some_and(|f| f == w || f.is_nan() && w.is_nan()) {
                        bad.push(format!("{v:?}: float {float:?} want {w}"));
                    }
                }
            }
            if plain::empty(v) != c["Empty"].as_bool().unwrap() {
                bad.push(format!("{v:?}: empty"));
            }
            if plain::empty_word(v) != c["Word"].as_bool().unwrap() {
                bad.push(format!("{v:?}: empty word"));
            }
        }
        assert!(bad.is_empty(), "{} differ:\n{}", bad.len(), bad.join("\n"));
    }
}
