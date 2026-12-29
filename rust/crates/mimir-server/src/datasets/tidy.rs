// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! A table people bring put in plain form, as Go's package tidy puts it:
//! commas between the cells, 1250000.5 for a number, 2026-12-31 for a
//! date and nothing for a missing value, after looking at a whole column
//! before touching a cell.

use std::collections::HashMap;
use std::sync::LazyLock;

use super::dates::{self, Order, Style};
use super::schema::{self, go_lower, Column};
use crate::csv;
use crate::plain::{self, Mark};

/// What a column's cells didn't settle: Go's `tidy.Doubt`.
pub const THOUSANDS: &str = "thousands";
pub const DECIMALS: &str = "decimals";
pub const DAY_FIRST: &str = "day_first";

/// What was found of one column: Go's `tidy.Column`.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct TidyColumn {
    pub name: String,
    pub reads: &'static str,
    /// Set when the cells could be read another way too; `cell` is one
    /// of them and `read` what it became.
    pub doubt: &'static str,
    pub cell: String,
    pub read: String,
    /// Cells that held a word for a missing value, such as NULL.
    pub missing: i64,
}

/// A table in plain form: Go's `tidy.Table`.
#[derive(Clone, Debug, Default)]
pub struct Tidied {
    pub csv: Vec<u8>,
    pub columns: Vec<TidyColumn>,
}

impl Tidied {
    /// Go's `Known`: the columns with how they are written, for
    /// `parse_table`.
    pub fn known(&self) -> Vec<Column> {
        self.columns
            .iter()
            .map(|c| Column {
                name: c.name.clone(),
                reads: c.reads.to_owned(),
                ..Column::default()
            })
            .collect()
    }
}

/// Go's `plain.Style` names.
pub fn style_name(s: Style) -> &'static str {
    match s {
        Style::Usual => "usual",
        Style::Comma => "comma",
        Style::MonthFirst => "month_first",
        Style::Serial => "serial",
        Style::Unix => "unix",
    }
}

/// Go's `tidy.Read`: the CSV b in plain form. One that needs no change
/// comes back as it is, and so does one that can't be read.
pub fn read(b: &[u8], query: bool, known: &[Column]) -> Tidied {
    let (sep, from) = separator(b);
    let rest = b.get(from..).unwrap_or_default();
    let cols = match look(rest, sep, query, known) {
        Some(c) if !c.is_empty() => c,
        _ => {
            return Tidied {
                csv: b.to_vec(),
                columns: Vec::new(),
            }
        }
    };
    let mut out = Tidied {
        csv: b.to_vec(),
        columns: cols.iter().map(|c| c.col.clone()).collect(),
    };
    let changes = sep != b',' || from > 0 || cols.iter().any(|c| c.changes);
    if !changes {
        return out;
    }
    if let Some(t) = rewrite(rest, sep, Some(&cols)) {
        out.csv = t;
    }
    out
}

/// Go's `tidy.Commas`: b with commas between its cells, whatever it had.
pub fn commas(b: &[u8]) -> Vec<u8> {
    let (sep, from) = separator(b);
    if sep == b',' && from == 0 {
        return b.to_vec();
    }
    rewrite(b.get(from..).unwrap_or_default(), sep, None).unwrap_or_else(|| b.to_vec())
}

const BOM: &[u8] = "\u{feff}".as_bytes();

/// Go's `bytes.TrimSpace(b)` is empty.
fn blank(b: &[u8]) -> bool {
    String::from_utf8_lossy(b).trim().is_empty()
}

/// Go's `separator`: what stands between the cells, and where the table
/// starts (after a `sep=;` line).
fn separator(b: &[u8]) -> (u8, usize) {
    let head = b.strip_prefix(BOM).unwrap_or(b);
    let start = b.len() - head.len();
    if head.len() >= 6
        && head
            .get(..4)
            .is_some_and(|h| h.eq_ignore_ascii_case(b"sep="))
        && head.get(4).is_some_and(|c| b";,|\t".contains(c))
    {
        if let Some(i) = head.iter().position(|&c| c == b'\n') {
            if i == 5 || i == 6 {
                return (head.get(4).copied().unwrap_or(b','), start + i + 1);
            }
        }
    }
    let lines = first_lines(head, 20);
    let Some(first) = lines.first() else {
        return (b',', 0);
    };
    let (mut best, mut most) = (b',', count(first, b','));
    for s in *b";\t|" {
        let n = count(first, s);
        if n <= most {
            continue;
        }
        let same = lines.iter().skip(1).filter(|l| count(l, s) == n).count();
        if same * 2 >= lines.len() - 1 {
            best = s;
            most = n;
        }
    }
    (best, 0)
}

/// Go's `firstLines`: the first n lines that aren't blank; a line break
/// inside quotes doesn't end one.
fn first_lines(b: &[u8], n: usize) -> Vec<&[u8]> {
    let mut out = Vec::new();
    let (mut quoted, mut at) = (false, 0);
    let b = b.get(..b.len().min(1 << 20)).unwrap_or_default();
    for (i, &c) in b.iter().enumerate() {
        if c == b'"' {
            quoted = !quoted;
        }
        if c != b'\n' || quoted {
            continue;
        }
        let l = b.get(at..i).unwrap_or_default();
        if !blank(l) {
            out.push(l);
            if out.len() == n {
                return out;
            }
        }
        at = i + 1;
    }
    let l = b.get(at..).unwrap_or_default();
    if !blank(l) {
        out.push(l);
    }
    out
}

/// Go's `count`: sep in line outside quotes.
fn count(line: &[u8], sep: u8) -> usize {
    let (mut n, mut quoted) = (0, false);
    for &c in line {
        if c == b'"' {
            quoted = !quoted;
        } else if c == sep && !quoted {
            n += 1;
        }
    }
    n
}

fn reader(b: &[u8], sep: u8) -> csv::Reader<'_> {
    let mut r = csv::Reader::new(b);
    r.comma = sep;
    r.trim_leading_space = sep != b'\t';
    r
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum What {
    #[default]
    Words,
    Numbers,
    Dates,
    YesNo,
}

/// What the cells of one column show: Go's `seen`.
#[derive(Default)]
struct Seen {
    col: TidyColumn,
    reads: Style,
    id: bool,
    filled: usize,
    maybe: usize,

    nums: usize,
    not_nums: bool,
    dots: usize,
    commas: usize,
    e_dot: usize,
    e_com: usize,
    big: usize,
    small: usize,
    rupiah: usize,
    touched: usize,
    dot_cell: String,
    comma_cell: String,

    looked: usize,
    days: usize,
    day_first: usize,
    month_first: usize,
    either_order: usize,
    compact: usize,
    plain_days: usize,
    order_cell: String,
    serial: usize,
    unix: usize,

    yes: usize,
    spellings: HashMap<String, usize>,

    is: What,
    respell: HashMap<String, String>,
    changes: bool,
}

fn regex(re: &str) -> Option<regex::Regex> {
    regex::Regex::new(re).ok()
}

static DATE_NAME: LazyLock<Option<regex::Regex>> = LazyLock::new(|| {
    regex(
        r"(?i)(^|[_\s.-])(date|dates|datetime|tanggal|tgl|birthday|dob|deadline)($|[_\s.-])|(date|datetime|tanggal)$|_(at|on)$|[a-z](At|On)$|^(tanggal|tgl|date)|jatuh.?tempo",
    )
});

static CLOCK_NAME: LazyLock<Option<regex::Regex>> = LazyLock::new(|| {
    regex(r"(?i)(^|[_\s.-])(time|timestamp|ts|waktu|created|updated)($|[_\s.-])|timestamp")
});

static MONEY_NAME: LazyLock<Option<regex::Regex>> = LazyLock::new(|| {
    regex(
        r"(?i)(^|[_\s.-])(harga|price|amount|biaya|cost|gaji|salary|omzet|omset|revenue|nominal|bayar|pembayaran|payment|rupiah|rp|idr|tagihan|pendapatan|income|subtotal|sales|penjualan|balance|saldo|fee)($|[_\s.-])",
    )
});

fn matches(re: &LazyLock<Option<regex::Regex>>, s: &str) -> bool {
    re.as_ref().is_some_and(|r| r.is_match(s))
}

/// Go's `plain.Rupiah`.
pub fn rupiah(v: &str) -> bool {
    let v = go_lower(v.trim_start_matches([' ', '\t', '(', '-', '+']));
    v.starts_with("rp") || v.starts_with("idr") || v.ends_with("idr")
}

/// Go's `plain.Number` in a style.
fn number(v: &str, s: Style) -> Option<(String, Mark)> {
    plain::number_mark(v, s == Style::Comma)
}

/// Go's `look`: every cell read once to work out how each column is
/// written; None when a record is broken.
fn look(b: &[u8], sep: u8, query: bool, known: &[Column]) -> Option<Vec<Seen>> {
    let mut r = reader(b, sep);
    let header = match r.read() {
        csv::Read::Record(h) => h,
        _ => return None,
    };
    let known: HashMap<&str, &str> = known
        .iter()
        .map(|c| (c.name.as_str(), c.reads.as_str()))
        .collect();
    let mut cols: Vec<Seen> = header
        .iter()
        .map(|h| {
            let h = h.strip_prefix('\u{feff}').unwrap_or(h).trim().to_owned();
            Seen {
                id: schema::id_name(&h),
                col: TidyColumn {
                    name: h,
                    reads: "usual",
                    ..TidyColumn::default()
                },
                ..Seen::default()
            }
        })
        .collect();
    loop {
        match r.read() {
            csv::Read::Record(rec) => {
                for (c, v) in cols.iter_mut().zip(rec.iter()) {
                    c.add(v);
                }
            }
            csv::Read::Broken(_) => return None,
            csv::Read::End => break,
        }
    }
    // What the rest of the file shows: a file is written in one country.
    let (mut dotted, mut comma) = (0, 0);
    for c in &cols {
        if !c.numeric() || c.id {
            continue;
        }
        if c.dots > c.commas || c.rupiah > 0 && c.commas == 0 {
            dotted += 1;
        } else if c.commas > c.dots {
            comma += 1;
        }
    }
    let abroad = dotted > comma || sep == b';' && comma == 0;
    for c in &mut cols {
        let k = known.get(c.col.name.as_str()).copied().unwrap_or("");
        c.settle(query, abroad, k);
        c.col.reads = style_name(c.reads);
    }
    Some(cols)
}

impl Seen {
    fn add(&mut self, raw: &str) {
        let v = plain::clean(raw);
        if plain::empty(v) {
            if !v.is_empty() {
                self.col.missing += 1;
            }
            return;
        }
        self.filled += 1;
        if plain::empty_word(v) {
            self.maybe += 1;
            return;
        }
        if self.spellings.len() <= 12 {
            *self.spellings.entry(v.to_owned()).or_default() += 1;
        }
        if plain::yes_no(v).is_some() {
            self.yes += 1;
        }
        if !self.not_nums {
            self.number(v);
        }
        // A column that isn't dates shows it in its first cells.
        if self.looked < 100 || self.days * 2 > self.looked {
            self.looked += 1;
            self.date(v);
        }
    }

    fn number(&mut self, v: &str) {
        let Some((out, mark)) = number(v, Style::Usual) else {
            self.not_nums = true;
            return;
        };
        self.nums += 1;
        if out != v {
            self.touched += 1;
        }
        if rupiah(v) {
            self.rupiah += 1;
        }
        match mark {
            Mark::Dots => self.dots += 1,
            Mark::Commas => self.commas += 1,
            Mark::EitherDot => {
                self.e_dot += 1;
                if self.dot_cell.is_empty() {
                    v.clone_into(&mut self.dot_cell);
                }
            }
            Mark::EitherComma => {
                self.e_com += 1;
                if self.comma_cell.is_empty() {
                    v.clone_into(&mut self.comma_cell);
                }
            }
            Mark::None => {
                if out.trim_start_matches('-').len() > 3 {
                    self.big += 1;
                } else {
                    self.small += 1;
                }
            }
        }
        if dates::serial_date(v).is_some() {
            self.serial += 1;
        }
        if dates::unix_date(v).is_some() {
            self.unix += 1;
        }
    }

    fn date(&mut self, v: &str) {
        let Some((_, order)) = dates::date(v, Style::Usual) else {
            return;
        };
        self.days += 1;
        match order {
            Order::DayFirst => self.day_first += 1,
            Order::MonthSecond => self.month_first += 1,
            Order::Either => {
                self.either_order += 1;
                if self.order_cell.is_empty() {
                    v.clone_into(&mut self.order_cell);
                }
            }
            Order::Any => {}
        }
        if v.len() == 8 && !v.contains(['-', '/', '.', ' ']) {
            self.compact += 1;
        } else if dates::is_plain_date(v) {
            self.plain_days += 1;
        }
    }

    /// Every cell that says something is a number.
    fn numeric(&self) -> bool {
        !self.not_nums && self.nums > 0
    }

    /// Go's `settle`: how the column is written.
    fn settle(&mut self, query: bool, abroad: bool, known: &str) {
        let told = self.filled - self.maybe;
        let named = matches(&DATE_NAME, &self.col.name);
        if told == 0 {
        } else if self.days > 0
            && self.days * 10 >= self.looked * 9
            && (self.compact < self.days || named || told >= 3 && self.compact == told)
        {
            self.is = What::Dates;
            if self.month_first > 0 && self.day_first == 0
                || known == "month_first" && self.day_first == 0
            {
                self.reads = Style::MonthFirst;
            } else if self.either_order > 0 && self.day_first == 0 {
                self.col.doubt = DAY_FIRST;
                self.col.cell.clone_from(&self.order_cell);
                self.col.read = dates::date(&self.order_cell, Style::Usual)
                    .map(|(o, _)| o)
                    .unwrap_or_default();
            }
            self.changes = self.plain_days < told;
        } else if self.numeric() && self.serial == told && (named || known == "serial") {
            self.is = What::Dates;
            self.reads = Style::Serial;
            self.changes = true;
        } else if self.numeric()
            && self.unix == told
            && (named || matches(&CLOCK_NAME, &self.col.name) || known == "unix")
        {
            self.is = What::Dates;
            self.reads = Style::Unix;
            self.changes = true;
        } else if self.numeric() && !self.id {
            self.is = What::Numbers;
            self.settle_numbers(query, abroad, known);
            self.changes =
                self.touched > 0 || self.reads == Style::Comma && self.e_dot + self.e_com > 0;
        } else if self.yes == told && !self.numeric() {
            self.is = What::YesNo;
            self.settle_words();
            self.changes = !self.respell.is_empty();
        }
        if self.is != What::Words {
            self.col.missing += i64::try_from(self.maybe).unwrap_or(0);
        }
        self.changes = self.changes || self.col.missing > 0;
    }

    /// Go's `settleNumbers`: dots between thousands told from dots
    /// before decimals.
    fn settle_numbers(&mut self, query: bool, abroad: bool, known: &str) {
        if known == "comma" {
            self.reads = Style::Comma;
        } else if self.dots != self.commas {
            if self.dots > self.commas {
                self.reads = Style::Comma;
            }
        } else if self.dots > 0 || self.e_dot > 0 && self.e_com > 0 {
        } else if self.e_com > 0 {
            if abroad {
                self.reads = Style::Comma;
            }
        } else if self.e_dot == 0 {
        } else if self.rupiah > 0 {
            self.reads = Style::Comma;
        } else if self.big > 0 {
        } else if abroad {
            self.doubt(THOUSANDS);
        } else if query {
        } else if self.small > 0 && self.e_dot >= 3 || matches(&MONEY_NAME, &self.col.name) {
            self.doubt(THOUSANDS);
        } else {
            self.doubt(DECIMALS);
        }
    }

    fn doubt(&mut self, d: &'static str) {
        self.col.doubt = d;
        self.col.cell.clone_from(&self.dot_cell);
        if d == THOUSANDS {
            self.reads = Style::Comma;
        }
        self.col.read = number(&self.col.cell, self.reads)
            .map(|(o, _)| o)
            .unwrap_or_default();
    }

    /// Go's `settleWords`: each answer written one way, as it is most
    /// often written; in a column of Y and T, T is tidak.
    fn settle_words(&mut self) {
        if self.spellings.len() > 12 {
            return;
        }
        let mut best: HashMap<String, &str> = HashMap::new();
        for (v, &n) in &self.spellings {
            let low = go_lower(v);
            let better = match best.get(&low) {
                None => true,
                Some(&b) => {
                    let bn = self.spellings.get(b).copied().unwrap_or(0);
                    n > bn || n == bn && v.as_str() < b
                }
            };
            if better {
                best.insert(low, v);
            }
        }
        let mut respell = HashMap::new();
        for v in self.spellings.keys() {
            if let Some(&b) = best.get(&go_lower(v)) {
                if b != v {
                    respell.insert(v.clone(), b.to_owned());
                }
            }
        }
        if best.contains_key("y") && best.len() == 2 && best.get("t").is_some_and(|t| !t.is_empty())
        {
            for v in self.spellings.keys() {
                let to = match go_lower(v).as_str() {
                    "y" => "ya",
                    "t" => "tidak",
                    _ => "",
                };
                respell.insert(v.clone(), to.to_owned());
            }
        }
        self.respell = respell;
    }

    /// Go's `cell`: v in plain form.
    fn cell(&self, v: &str) -> String {
        let v = plain::clean(v);
        if plain::empty(v) || self.is != What::Words && plain::empty_word(v) {
            return String::new();
        }
        match self.is {
            What::Numbers => {
                if let Some((out, _)) = number(v, self.reads) {
                    return out;
                }
            }
            What::Dates => {
                if dates::is_plain_date(v) {
                    return v.to_owned();
                }
                if let Some((out, _)) = dates::date(v, self.reads) {
                    return out;
                }
            }
            What::YesNo => {
                if let Some(out) = self.respell.get(v) {
                    return out.clone();
                }
            }
            What::Words => {}
        }
        v.to_owned()
    }
}

/// Go's `rewrite`: b with commas between its cells, each in plain form
/// when cols are given; None when a record is broken.
fn rewrite(b: &[u8], sep: u8, cols: Option<&[Seen]>) -> Option<Vec<u8>> {
    let mut r = reader(b, sep);
    let mut out = String::with_capacity(b.len() + b.len() / 16);
    let mut first = true;
    loop {
        let mut rec = match r.read() {
            csv::Read::Record(rec) => rec,
            csv::Read::Broken(_) => return None,
            csv::Read::End => break,
        };
        if first {
            if let Some(h) = rec.first_mut() {
                if let Some(rest) = h.strip_prefix('\u{feff}') {
                    *h = rest.to_owned();
                }
            }
            first = false;
        } else if let Some(cols) = cols {
            for (v, c) in rec.iter_mut().zip(cols.iter()) {
                *v = c.cell(v);
            }
        }
        csv::write_record(&mut out, &rec);
    }
    Some(out.into_bytes())
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::panic)]
mod tests {
    use super::*;
    use serde_json::Value;

    fn hash(s: &[u8]) -> String {
        let mut h: u64 = 0xcbf2_9ce4_8422_2325;
        for &b in s {
            h ^= u64::from(b);
            h = h.wrapping_mul(0x0100_0000_01b3);
        }
        format!("{h:016x}")
    }

    /// testdata/tidy.json holds the Go code's own tidying of tables.
    #[test]
    fn tables_are_tidied_as_go_tidies_them() {
        let all: Value = serde_json::from_str(include_str!("../../testdata/tidy.json")).unwrap();
        let mut bad = Vec::new();
        for (n, c) in all["tidy"].as_array().unwrap().iter().enumerate() {
            let csv = c["CSV"].as_str().unwrap();
            let known: Vec<Column> = c["Known"]
                .as_array()
                .map(|a| a.iter().map(Column::from_json).collect())
                .unwrap_or_default();
            let t = read(csv.as_bytes(), c["Query"].as_bool().unwrap(), &known);
            if hash(&t.csv) != c["OutHash"].as_str().unwrap() {
                bad.push(format!(
                    "#{n}: {:?}\n   want {:?}",
                    String::from_utf8_lossy(&t.csv),
                    c["Out"]
                ));
            }
            let want: Vec<TidyColumn> = c["Columns"]
                .as_array()
                .map(|a| {
                    a.iter()
                        .map(|w| TidyColumn {
                            name: w["Name"].as_str().unwrap().to_owned(),
                            reads: match w["Reads"].as_str().unwrap() {
                                "" => "",
                                r => style_name(Style::of(r)),
                            },
                            doubt: match w["Doubt"].as_str().unwrap() {
                                "thousands" => THOUSANDS,
                                "decimals" => DECIMALS,
                                "day_first" => DAY_FIRST,
                                _ => "",
                            },
                            cell: w["Cell"].as_str().unwrap().to_owned(),
                            read: w["Read"].as_str().unwrap().to_owned(),
                            missing: w["Missing"].as_i64().unwrap(),
                        })
                        .collect()
                })
                .unwrap_or_default();
            if t.columns != want {
                bad.push(format!("#{n}: columns {:?}\n   want {want:?}", t.columns));
            }
            if hash(&commas(csv.as_bytes())) != c["CommasHash"].as_str().unwrap() {
                bad.push(format!("#{n}: commas"));
            }
        }
        assert!(bad.is_empty(), "{} differ:\n{}", bad.len(), bad.join("\n"));
    }

    #[test]
    fn days_off_lists_are_tidied_as_go_tidies_them() {
        let got = read(
            b"date;name\n31/12/2026;Tahun Baru\n01/01/2027;\n",
            false,
            &[],
        );
        assert_eq!(
            String::from_utf8(got.csv).unwrap(),
            "date,name\n2026-12-31,Tahun Baru\n2027-01-01,\n"
        );
        let plain = b"date,name\n2026-12-31,x\n";
        assert_eq!(read(plain, false, &[]).csv, plain.to_vec());
        assert_eq!(commas(b"a|b\n1|2\n"), b"a,b\n1,2\n".to_vec());
    }
}
