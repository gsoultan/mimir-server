// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! A result as a PDF report, as Go's `writeReport` makes it: what the
//! solution is, how the run went, and the result as a table, with bars for
//! its main numbers. Its pages leave as they are finished.

use std::io;
use std::ops::Range;

use chrono::{DateTime, Utc};

use super::pdf::{encode, long, wrap, Color, File, Page};
use super::reply::Make;
use crate::csv::Record;
use crate::rows::Rows;
use crate::solutions::plan::COL_PROBLEM;
use crate::solutions::shape::number;

/// How many rows a report lists. Go's `maxReportRows`.
const MAX_ROWS: usize = 1000;

/// How many columns it shows.
const MAX_COLUMNS: usize = 8;

/// A4 upright; a report of more than four columns lies on its side.
const A4: [f64; 2] = [595.0, 842.0];

/// The room around what is on a page, and around what is in a cell.
const MARGIN: f64 = 40.0;
const PADDING: f64 = 4.0;

/// The size of the table's text, and from one of its lines to the next.
const SMALL: f64 = 8.0;
const LINE: f64 = 10.0;

/// The most lines a column's name takes on every page.
const HEADER_LINES: usize = 12;

const BAR: [f64; 2] = [90.0, 7.0];

const INK: Color = [0.13, 0.15, 0.2];
const MUTED: Color = [0.42, 0.45, 0.5];
const HEAD: Color = [0.91, 0.94, 0.99];
const SHADED: Color = [0.97, 0.97, 0.98];
const FULL: Color = [47.0 / 255.0, 111.0 / 255.0, 222.0 / 255.0];
const EMPTY: Color = [232.0 / 255.0, 236.0 / 255.0, 244.0 / 255.0];

/// What a report says besides its rows.
pub struct About {
    pub title: String,
    pub about: String,
    /// What the result is, such as "ranked list".
    pub shape: String,
    /// How many rows the run read, how many are in the result, and how
    /// many had a question without an answer.
    pub read: i64,
    pub results: i64,
    pub failed: i64,
    pub made: DateTime<Utc>,
    /// The column whose numbers get a bar.
    pub bar: Option<usize>,
}

/// A row's cells as they are shown, and the number of its bar.
struct Shown {
    cells: Vec<Vec<u8>>,
    bar: f64,
}

/// The report as it is made: see [`Make`].
pub struct Report {
    about: About,
    header: Vec<String>,
    /// The result's rows, until they are read.
    rows: Option<Rows>,
    made: Option<Made>,
}

/// A report whose first page is begun.
struct Made {
    sheet: Sheet,
    rows: std::vec::IntoIter<Shown>,
    /// The largest number with a bar.
    top: f64,
    /// Rows shown so far.
    shown: usize,
}

/// The columns shown: the first, the one with the bar, then the others in
/// their order, without the one that says what went wrong.
fn columns(header: &[String], bar: Option<usize>) -> Vec<usize> {
    let mut show: Vec<usize> = bar.map_or(Vec::new(), |bar| vec![0, bar]);
    show.dedup();
    let others = header.iter().enumerate().filter(|(_, h)| *h != COL_PROBLEM);
    for (i, _) in others {
        if show.len() < MAX_COLUMNS && !show.contains(&i) {
            show.push(i);
        }
    }
    show.sort_unstable();
    show
}

/// `s` with its first letter large.
fn capital(s: &str) -> String {
    let mut letters = s.chars();
    let first = letters.next().map(|c| c.to_ascii_uppercase());
    first.into_iter().chain(letters).collect()
}

impl Report {
    pub fn new(mut about: About, header: Vec<String>, rows: Rows) -> Report {
        about.bar = about.bar.filter(|bar| *bar < header.len());
        Report {
            about,
            header,
            rows: Some(rows),
            made: None,
        }
    }

    /// Reads the rows it lists and begins the first page.
    fn begin(&self, mut rows: Rows) -> io::Result<Made> {
        let a = &self.about;
        let show = columns(&self.header, a.bar);
        let mut all = Vec::new();
        let mut row = Record::default();
        let mut top = 0.0;
        while all.len() < MAX_ROWS && rows.next(&mut row)? {
            let cell = |i: &usize| row.fields().get(*i).map_or("", |v| v.trim());
            let bar = a.bar.and_then(|bar| number(cell(&bar))).unwrap_or(0.0);
            if bar > top {
                top = bar;
            }
            all.push(Shown {
                cells: show.iter().map(|i| encode(cell(i))).collect(),
                bar,
            });
        }
        let size = match show.len() {
            0..=4 => A4,
            _ => [A4[1], A4[0]],
        };
        let mut sheet = Sheet::new(&a.title, size);
        sheet.paragraph(&a.title, 18.0, INK)?;
        sheet.y -= 6.0;
        if !a.about.is_empty() {
            sheet.paragraph(&a.about, 10.0, MUTED)?;
        }
        let how = format!(
            "{}. {} rows read, {} in the result. Made {} UTC.",
            capital(&a.shape),
            a.read,
            a.results,
            a.made.format("%-d %b %Y %H:%M")
        );
        sheet.paragraph(&how, 10.0, MUTED)?;
        if a.failed > 0 {
            let failed = format!(
                "{} rows had a question that couldn't be answered.",
                a.failed
            );
            sheet.paragraph(&failed, 10.0, MUTED)?;
        }
        sheet.y -= 6.0;
        let names = show.iter().filter_map(|i| self.header.get(*i));
        sheet.table(names.map(|h| encode(h)).collect(), &all, top > 0.0);
        Ok(Made {
            sheet,
            rows: all.into_iter(),
            top,
            shown: 0,
        })
    }
}

impl Made {
    /// Adds the next row; after the last, what comes below the table.
    fn next(&mut self, results: i64) -> io::Result<bool> {
        let sheet = &mut self.sheet;
        if let Some(row) = self.rows.next() {
            let share = (self.top > 0.0).then(|| (row.bar / self.top).max(0.0));
            let fill = (self.shown % 2 == 1).then_some(SHADED);
            self.shown += 1;
            sheet.row(&row.cells, share, fill)?;
            return Ok(true);
        }
        sheet.names.clear();
        sheet.y -= 6.0;
        if self.shown == 0 {
            sheet.paragraph("The result has no rows.", 10.0, MUTED)?;
        } else if usize::try_from(results).is_ok_and(|n| n > self.shown) {
            let some = format!(
                "The first {} of {results} rows. Download the result as CSV or Excel for all of them.",
                self.shown
            );
            sheet.paragraph(&some, 9.0, MUTED)?;
        }
        sheet.turn()?;
        sheet.file.end();
        Ok(false)
    }
}

impl Make for Report {
    fn more(&mut self, most: usize, out: &mut Vec<u8>) -> io::Result<bool> {
        if let Some(rows) = self.rows.take() {
            self.made = Some(self.begin(rows)?);
        }
        let Some(made) = &mut self.made else {
            return Ok(false);
        };
        while out.len() < most {
            let more = made.next(self.about.results)?;
            made.sheet.file.take(out);
            if !more {
                return Ok(false);
            }
        }
        Ok(true)
    }
}

/// The page being filled, from its top down.
struct Sheet {
    file: File,
    page: Page,
    size: [f64; 2],
    /// How far up the next thing goes.
    y: f64,
    /// Whether nothing but the columns' names is on the page yet.
    fresh: bool,
    /// The names of the table's columns, put on each page; none outside it.
    names: Vec<Vec<u8>>,
    /// How wide each column is, and all of them with that of the bars.
    widths: Vec<f64>,
    width: f64,
}

/// The widths of columns that take `total` together: those that want less
/// than their even share get what they want, and the others share the rest.
fn share_out(wanted: &[f64], total: f64) -> Vec<f64> {
    let mut order: Vec<(usize, f64)> = wanted.iter().copied().enumerate().collect();
    order.sort_by(|a, b| a.1.total_cmp(&b.1));
    let mut out = vec![0.0; wanted.len()];
    let mut left = total;
    let mut to = out.len() as f64;
    for (i, wants) in order {
        let gets = wants.min(left / to);
        left -= gets;
        to -= 1.0;
        if let Some(width) = out.get_mut(i) {
            *width = gets;
        }
    }
    let more = left / out.len().max(1) as f64;
    for width in &mut out {
        *width += more;
    }
    out
}

impl Sheet {
    fn new(title: &str, size: [f64; 2]) -> Sheet {
        Sheet {
            file: File::new(title, size),
            page: Page::default(),
            size,
            y: size[1] - MARGIN,
            fresh: true,
            names: Vec::new(),
            widths: Vec::new(),
            width: size[0] - 2.0 * MARGIN,
        }
    }

    /// Ends the page and begins the next, with the columns' names on it
    /// inside the table.
    fn turn(&mut self) -> io::Result<()> {
        self.file.page(&std::mem::take(&mut self.page))?;
        self.y = self.size[1] - MARGIN;
        self.head();
        self.fresh = true;
        Ok(())
    }

    fn paragraph(&mut self, text: &str, size: f64, color: Color) -> io::Result<()> {
        let text = encode(text);
        for line in wrap(&text, self.width, size) {
            if self.y - size * 1.25 < MARGIN {
                self.turn()?;
            }
            let line = text.get(line).unwrap_or_default();
            self.page.text([MARGIN, self.y - size], size, color, line);
            self.y -= size * 1.25;
        }
        self.y -= 2.0;
        Ok(())
    }

    /// Begins the table of `rows`: columns called `names`, and one for
    /// their bars.
    fn table(&mut self, names: Vec<Vec<u8>>, rows: &[Shown], bars: bool) {
        let mut wanted = vec![0.0_f64; names.len()];
        let cells = rows.iter().map(|r| &r.cells);
        for cells in cells.chain([&names]) {
            for (w, cell) in wanted.iter_mut().zip(cells) {
                *w = w.max(long(cell, SMALL) + 2.0 * PADDING + 0.1);
            }
        }
        let bars = if bars { BAR[0] + 2.0 * PADDING } else { 0.0 };
        self.widths = share_out(&wanted, self.width - bars);
        self.names = names;
        self.head();
        self.fresh = false;
    }

    /// The columns' names.
    fn head(&mut self) {
        if self.names.is_empty() {
            return;
        }
        let names = std::mem::take(&mut self.names);
        let lines = self.lines(&names);
        let tall = tall(&lines).min(HEADER_LINES);
        self.band(&lines, 0..tall, None, Some(HEAD));
        self.names = names;
    }

    /// A row of the table. One that doesn't fit on the page goes on the
    /// next, and one longer than a page over as many as it takes.
    fn row(
        &mut self,
        cells: &[Vec<u8>],
        share: Option<f64>,
        fill: Option<Color>,
    ) -> io::Result<()> {
        if cells.is_empty() {
            return Ok(());
        }
        let lines = self.lines(cells);
        let tall = tall(&lines);
        let fits = |height: f64| {
            #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
            let n = ((height - 2.0 * PADDING) / LINE).max(0.0) as usize;
            n
        };
        let mut from = 0;
        while from < tall {
            let (left, room) = (tall - from, fits(self.y - MARGIN));
            let whole = left <= fits(self.size[1] - 2.0 * MARGIN);
            if left > room && !self.fresh && (whole || room == 0) {
                self.turn()?;
                continue;
            }
            let to = from + left.min(room.max(1));
            let bar = share.filter(|_| from == 0);
            self.band(&lines, from..to, bar, fill);
            self.fresh = false;
            if to < tall {
                self.turn()?;
            }
            from = to;
        }
        Ok(())
    }

    /// The lines of a row's cells, by column.
    fn lines<'a>(&self, cells: &'a [Vec<u8>]) -> Vec<Vec<&'a [u8]>> {
        let columns = cells.iter().zip(&self.widths);
        let of = |(cell, width): (&'a Vec<u8>, &f64)| {
            let lines = wrap(cell, width - 2.0 * PADDING, SMALL).into_iter();
            lines.filter_map(|at| cell.get(at)).collect()
        };
        columns.map(of).collect()
    }

    /// Some of a row's lines, one below the other, and its bar.
    fn band(
        &mut self,
        lines: &[Vec<&[u8]>],
        which: Range<usize>,
        share: Option<f64>,
        fill: Option<Color>,
    ) {
        let height = which.len() as f64 * LINE + 2.0 * PADDING;
        if let Some(color) = fill {
            self.page
                .fill([MARGIN, self.y - height], [self.width, height], color);
        }
        let mut x = MARGIN + PADDING;
        for (column, width) in lines.iter().zip(&self.widths) {
            let mut y = self.y - PADDING - 7.0;
            for line in column.get(which.start..).unwrap_or_default() {
                if y < self.y - height {
                    break;
                }
                self.page.text([x, y], SMALL, INK, line);
                y -= LINE;
            }
            x += width;
        }
        if let Some(share) = share {
            let at = [x, self.y - PADDING - 7.5];
            self.page.fill(at, BAR, EMPTY);
            if share > 0.0 {
                self.page.fill(at, [BAR[0] * share, BAR[1]], FULL);
            }
        }
        self.y -= height;
    }
}

/// How many lines the longest of a row's cells has.
fn tall(lines: &[Vec<&[u8]>]) -> usize {
    lines.iter().map(Vec::len).max().unwrap_or(0)
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::indexing_slicing)]
mod tests {
    use super::*;

    fn about(title: &str, bar: Option<usize>) -> About {
        About {
            title: title.into(),
            about: String::new(),
            shape: "ranked list".into(),
            read: 1200,
            results: 1200,
            failed: 0,
            made: "2026-12-09T05:04:03Z".parse().unwrap(),
            bar,
        }
    }

    /// The report of a result file, taken in pieces of `most` bytes.
    fn made(about: About, csv: &str, most: usize) -> Vec<u8> {
        let name = format!("mimir-report-{}-{:p}", std::process::id(), csv);
        let path = std::env::temp_dir().join(name);
        std::fs::write(&path, csv).unwrap();
        let (header, rows) = Rows::open(&path).unwrap();
        let mut report = Report::new(about, header, rows);
        let mut all = Vec::new();
        loop {
            let mut piece = Vec::new();
            let more = report.more(most, &mut piece).unwrap();
            all.extend(piece);
            if !more {
                break;
            }
        }
        std::fs::remove_file(&path).unwrap();
        all
    }

    fn pages(pdf: &[u8]) -> Vec<String> {
        let pages = mimir_docs::pdf::pages(pdf, 64 << 20);
        pages.unwrap_or_default()
    }

    fn words(s: &str) -> String {
        s.split_whitespace().collect::<Vec<_>>().join(" ")
    }

    #[test]
    fn a_long_result_goes_over_pages_with_its_columns_on_each() {
        let mut csv =
            String::from("Rank,score,customer,name,category,notes,problem,city,visit,extra\n");
        for i in 1..=1100 {
            let note = match i % 7 {
                0 => "\"Prefers mornings – ask for the owner’s sister, she keeps the shop’s order book (and knows what sells)\"",
                _ => "Call before noon",
            };
            csv += &format!(
                "{i},{:.1},C{i:04},Toko Café Ünal {i},bakery,{note},broken,Jakarta,2027-01-04,€5\n",
                980.0 / f64::from(i)
            );
        }
        let mut a = about("Best customers – next month", Some(1));
        a.about = "Which customers to call first, by what they are likely to order next month. The score adds up the units each forecast says, times the price of what they take most, and is compared with the month before.".into();
        a.failed = 3;
        let pdf = made(a, &csv, 5000);
        let pages = pages(&pdf);
        assert!((30..70).contains(&pages.len()), "{} pages", pages.len());
        let first = words(&pages[0]);
        for part in [
            "Best customers - next month",
            "compared with the month before.",
            "Ranked list. 1200 rows read, 1200 in the result. Made 9 Dec 2026 05:04 UTC.",
            "3 rows had a question that couldn't be answered.",
            "Toko Café Ünal 1",
        ] {
            assert!(first.contains(part), "{part:?} in {first}");
        }
        // Eight columns, without the one that says what went wrong.
        for page in &pages {
            let page = words(page);
            assert!(page.contains("Rank score customer name category notes city visit"));
            assert!(!page.contains("broken") && !page.contains("extra"));
        }
        // Each row once, up to a thousand, then how many there are.
        let all = words(&pages.concat());
        for i in 1..=1000 {
            assert_eq!(all.matches(&format!("C{i:04}")).count(), 1, "{i}");
        }
        assert!(!all.contains("C1001"));
        assert!(all.contains(
            "The first 1000 of 1200 rows. Download the result as CSV or Excel for all of them."
        ));
        assert!(pdf.starts_with(b"%PDF-1.4") && pdf.ends_with(b"%%EOF\n"));
    }

    #[test]
    fn is_the_same_whatever_pieces_it_is_taken_in() {
        let csv = (0..200).fold(String::from("id,score\n"), |csv, i| {
            csv + &format!("{i},{i}\n")
        });
        let of = |most| made(about("Pieces", Some(1)), &csv, most);
        assert!(of(1) == of(1 << 20));
    }

    /// What one page draws, unpacked.
    fn marks(pdf: &[u8]) -> String {
        let find = |what: &[u8]| pdf.windows(what.len()).position(|w| w == what).unwrap();
        let from = find(b"\nstream\n") + 8;
        let b = mimir_docs::pdf::inflate(&pdf[from..], true, 1 << 20);
        String::from_utf8_lossy(&b).into_owned()
    }

    #[test]
    fn bars_are_shares_of_the_largest() {
        let mut a = about("Totals", Some(1));
        a.results = 4;
        let csv = "Region,Total,Rows\nnorth,\"1,000\",3\nsouth,250,3\nwest,-4,3\neast,x,3\n";
        let pdf = made(a, csv, 1 << 20);
        let marks = marks(&pdf);
        let bars: Vec<&str> = marks
            .lines()
            .filter(|l| l.ends_with(" 7 re f"))
            .map(|l| l.split(' ').nth(2).unwrap())
            .collect();
        // Each on its empty one; no bar for less than nothing.
        assert_eq!(bars, ["90", "90", "90", "22.5", "90", "90"]);
        let pages = pages(&pdf);
        assert_eq!(pages.len(), 1);
        let text = words(&pages[0]);
        assert!(text.contains("north 1,000 3 south 250 3 west -4 3 east x 3"));
        assert!(!text.contains("The first"));
    }

    #[test]
    fn a_result_without_rows_says_so() {
        let mut a = about("Alerts", None);
        (a.results, a.read) = (0, 9);
        let pages = pages(&made(a, "id,why\n", 1 << 20));
        let text = words(&pages.concat());
        assert!(text.ends_with("id why The result has no rows."), "{text}");
    }

    /// A cell longer than a page goes on over the next ones, none of its
    /// words lost, and names longer than a page leave room for the rows.
    #[test]
    fn cells_and_names_longer_than_a_page() {
        let note: String = (0..4000).map(|i| format!("word{i} ")).collect();
        let name = "name ".repeat(3000);
        let csv = format!("id,{name}\n1,short\n2,{note}\n3,last\n");
        let mut a = about("Long", None);
        a.results = 3;
        let pages = pages(&made(a, &csv, 1000));
        let text = words(&pages.concat());
        for i in [0, 1, 1999, 3999] {
            assert_eq!(text.matches(&format!("word{i} ")).count(), 1, "{i}");
        }
        assert!(text.ends_with("3 last"));
        assert!((3..40).contains(&pages.len()), "{} pages", pages.len());
    }

    #[test]
    fn columns_share_the_width() {
        assert_eq!(share_out(&[10.0, 500.0, 90.0], 300.0), [10.0, 200.0, 90.0]);
        assert_eq!(share_out(&[10.0, 20.0], 100.0), [45.0, 55.0]);
        assert!(share_out(&[], 100.0).is_empty());
        let of = |n: usize, bar| {
            let header: Vec<String> = (0..n).map(|i| format!("c{i}")).collect();
            columns(&header, bar)
        };
        assert_eq!(of(3, Some(0)), [0, 1, 2]);
        assert_eq!(of(12, Some(10)), [0, 1, 2, 3, 4, 5, 6, 10]);
        let header = ["id", COL_PROBLEM, "b"].map(String::from);
        assert_eq!(columns(&header, None), [0, 2]);
        assert_eq!(columns(&header, Some(1)), [0, 1, 2]);
    }

    /// A report made of a file that isn't one still ends.
    #[test]
    fn nothing_to_show() {
        for csv in ["problem\nx\n", "a\n\n\n"] {
            let pdf = made(about("", Some(1)), csv, 1 << 20);
            assert_eq!(pages(&pdf).len(), 1, "{csv:?}");
        }
    }
}
