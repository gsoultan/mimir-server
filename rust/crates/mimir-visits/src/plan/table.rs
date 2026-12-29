// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! The tables a plan is made from: a CSV with a header row, its cells kept
//! in one text so a million customers take little more than their file,
//! and the names people use for the columns.

use mimir_data::csv::{Reader, Record, Step};
use mimir_data::plain::go_parse_float;
use mimir_data::tidy;

pub(super) const CUSTOMER_ID: &[&str] = &["customer_id", "id", "customer", "customer_code"];
pub(super) const NAME: &[&str] = &["name", "customer_name"];
pub(super) const LAT: &[&str] = &["latitude", "lat"];
pub(super) const LON: &[&str] = &["longitude", "lon", "lng", "long"];
pub(super) const SALESPERSON: &[&str] =
    &["salesperson_id", "salesman_id", "sales_id", "salesperson"];
pub(super) const MINUTES: &[&str] = &["visit_minutes"];
pub(super) const OPEN: &[&str] = &["open_minute", "open"];
pub(super) const CLOSE: &[&str] = &["close_minute", "close"];
pub(super) const MUST: &[&str] = &["must_visit", "must"];
pub(super) const PRIORITY: &[&str] = &["priority"];
pub(super) const VALUE: &[&str] = &[
    "order_value",
    "avg_order_amount",
    "average_order_amount",
    "avg_order_value",
    "average_order_value",
    "expected_order_value",
];
pub(super) const SINCE_VISIT: &[&str] = &["days_since_last_visit"];
/// What a customer's kind may be called in the customers' table, after
/// the names `forecast::COL_KINDS` gives it in the orders.
pub(super) const MORE_KINDS: [&str; 3] = ["category", "type", "kind"];
pub(super) const BRANCH: &[&str] = &["branch", "customer_branch", "area", "territory", "region"];

/// Finds the first of `names` in `header`, ignoring case. Go's
/// `columnIndex`.
pub fn column(header: &[String], names: &[&str]) -> Option<usize> {
    crate::daysoff::column_index(header, names)
}

/// A table: its header, and its rows' cells one after the other.
#[derive(Default)]
pub struct Table {
    pub header: Vec<String>,
    text: String,
    /// Where each cell ends in `text`.
    ends: Vec<usize>,
    /// The first cell of each row, and the end of the last.
    rows: Vec<usize>,
}

impl Table {
    /// Reads a CSV with a header row. Go's `readTable`.
    pub fn read(b: &[u8]) -> Result<Table, String> {
        let tidied;
        let b = if b.is_empty() {
            b
        } else {
            tidied = tidy::read(b, false, &[]).csv;
            &tidied
        };
        let mut r = Reader::new(b);
        r.lazy_quotes = true;
        let mut rec = Record::default();
        if r.read_into(&mut rec) != Step::Record {
            return Err("The rows can't be read: send a CSV with a header row.".into());
        }
        let mut t = Table {
            header: rec.fields().iter().map(|h| clean_header(h)).collect(),
            rows: vec![0],
            ..Table::default()
        };
        loop {
            match r.read_into(&mut rec) {
                Step::Record => t.push(rec.fields()),
                Step::Broken(_) => {} // the rest still reads
                Step::End => return Ok(t),
            }
        }
    }

    fn push(&mut self, row: &[String]) {
        for c in row {
            self.text.push_str(c);
            self.ends.push(self.text.len());
        }
        self.rows.push(self.ends.len());
    }

    /// How many rows it has.
    pub fn len(&self) -> usize {
        self.rows.len().saturating_sub(1)
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// A cell as it is; none past the end of a short row.
    pub fn raw(&self, row: usize, col: usize) -> Option<&str> {
        let (from, to) = (*self.rows.get(row)?, *self.rows.get(row + 1)?);
        let at = from.checked_add(col).filter(|at| *at < to)?;
        let start = match at.checked_sub(1) {
            Some(before) => *self.ends.get(before)?,
            None => 0,
        };
        self.text.get(start..*self.ends.get(at)?)
    }

    /// A cell without the space around it; "" when it isn't there. Go's
    /// `cell`.
    pub fn cell(&self, row: usize, col: Option<usize>) -> &str {
        col.and_then(|c| self.raw(row, c)).map_or("", str::trim)
    }

    /// The cells of one row.
    pub fn row(&self, row: usize) -> Vec<String> {
        (0..)
            .map_while(|c| self.raw(row, c).map(str::to_owned))
            .collect()
    }
}

/// Go's `cleanHeader`.
fn clean_header(h: &str) -> String {
    h.strip_prefix('\u{feff}').unwrap_or(h).trim().to_owned()
}

/// How many rows a CSV has under its header. Go's `countRows`.
pub fn count_rows(b: &[u8]) -> usize {
    let mut r = Reader::new(b);
    r.lazy_quotes = true;
    let mut rec = Record::default();
    let mut n = 0usize;
    loop {
        match r.read_into(&mut rec) {
            Step::Record => n += 1,
            Step::Broken(_) => {}
            Step::End => return n.saturating_sub(1),
        }
    }
}

/// Go's `strconv.Atoi`, a number too big for it being the biggest one.
pub(super) fn atoi(s: &str) -> Result<i64, i64> {
    let digits = s.strip_prefix(['+', '-']).unwrap_or(s);
    if digits.is_empty() || !digits.bytes().all(|b| b.is_ascii_digit()) {
        return Err(0);
    }
    s.parse().map_err(|_| {
        if s.starts_with('-') {
            i64::MIN
        } else {
            i64::MAX
        }
    })
}

/// Reads minutes after midnight, as a number or HH:MM. Go's `minuteOf`.
pub(super) fn minute_of(s: &str) -> Option<i64> {
    if s.is_empty() {
        return None;
    }
    if let Some((h, m)) = s.split_once(':') {
        let h = atoi(h).ok()?;
        let m = atoi(m.get(..2.min(m.len()))?).ok()?;
        return ((0..=24).contains(&h) && (0..=59).contains(&m)).then_some(h * 60 + m);
    }
    let f = go_parse_float(s)?;
    (0.0..=24.0 * 60.0).contains(&f).then_some(f as i64)
}

/// Go's `yes`.
pub(super) fn yes(s: &str) -> bool {
    matches!(
        crate::forecast::go_lower(s.trim()).as_str(),
        "yes" | "y" | "true" | "1" | "t" | "ya"
    )
}

/// Whether `lat`, `lon` is a place; 0, 0 is read as none. Go's `onEarth`.
pub(super) fn on_earth(lat: f64, lon: f64) -> bool {
    (-90.0..=90.0).contains(&lat) && (-180.0..=180.0).contains(&lon) && !(lat == 0.0 && lon == 0.0)
}

/// Reads an amount such as 35000000 or 35,000,000; 0 when it is blank,
/// bad or below 0. Go's `money`.
pub(super) fn money(s: &str) -> f64 {
    let v = if s.contains(',') {
        go_parse_float(&s.replace(',', ""))
    } else {
        go_parse_float(s)
    };
    v.filter(|v| *v >= 0.0).unwrap_or(0.0)
}

/// Days since a visit as a cell says; none when it doesn't. Go reads
/// "inf" too: a visit long ago.
pub(super) fn days_since(s: &str) -> Option<f64> {
    if s.is_empty() {
        return None;
    }
    let far = matches!(
        s.strip_prefix('+')
            .unwrap_or(s)
            .to_ascii_lowercase()
            .as_str(),
        "inf" | "infinity"
    );
    if far {
        return Some(f64::INFINITY);
    }
    go_parse_float(s).filter(|f| *f >= 0.0)
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    #[test]
    fn a_table_keeps_its_cells() {
        let t = Table::read(b"\xef\xbb\xbfid, name ,note\na,Toko A,\"x,\ny\"\nb\n,,\n").unwrap();
        assert_eq!(t.header, ["id", "name", "note"]);
        assert_eq!(t.len(), 3);
        assert_eq!(t.raw(0, 1), Some("Toko A"));
        assert_eq!(t.raw(0, 2), Some("x,\ny"));
        assert_eq!(t.raw(1, 0), Some("b"));
        assert_eq!(t.raw(3, 0), None);
        assert_eq!(t.cell(1, Some(2)), "");
        assert_eq!(t.row(0), ["a", "Toko A", "x,\ny"]);
        assert!(Table::read(b"").is_err());
        assert_eq!(count_rows(b"id\n1\n2\n"), 2);
        assert_eq!(count_rows(b""), 0);
    }

    #[test]
    fn cells_read_as_go_reads_them() {
        assert_eq!(minute_of("08:30"), Some(510));
        assert_eq!(minute_of("8:5"), Some(485));
        assert_eq!(minute_of("08:30:59"), Some(510));
        assert_eq!(minute_of("8:é"), None);
        assert_eq!(minute_of("24:59"), Some(1499));
        assert_eq!(minute_of("480.9"), Some(480));
        assert_eq!(minute_of("1441"), None);
        assert_eq!(minute_of("nan"), None);
        assert!(yes(" Ya ") && yes("TRUE") && !yes("no"));
        assert!(on_earth(-6.2, 106.8) && !on_earth(0.0, 0.0) && !on_earth(f64::NAN, 1.0));
        assert_eq!(money("35,000,000"), 35e6);
        assert_eq!(money("-1"), 0.0);
        assert_eq!(money("inf"), 0.0);
        assert_eq!(days_since("inf"), Some(f64::INFINITY));
        assert_eq!(days_since("-1"), None);
        assert_eq!(atoi("99999999999999999999"), Err(i64::MAX));
        assert_eq!(atoi("+7"), Ok(7));
        assert_eq!(atoi("7a"), Err(0));
    }
}
