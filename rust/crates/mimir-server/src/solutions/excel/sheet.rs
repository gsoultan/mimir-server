// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! excelize's `Rows`, `Next` and `Columns` over the first sheet, the
//! cell values as `getValueFrom` gives them, and workbookCSV's loop
//! that writes them with Go's csv.Writer.

use super::gostr::{atoi, format_f, format_g, is_numeric, parse_int, NumErr};
use super::schema::{decode_element, decode_string, Fail, Node};
use super::styles::Styles;
use super::texts::{text_of, Texts};
use super::xml::{Attr, Decoder, Name, Start, Tok};
use super::{dates, tables, Bad, Book};

/// excelize's `TotalRows`.
const TOTAL_ROWS: i64 = 1_048_576;
/// excelize's `MaxColumns`.
const MAX_COLUMNS: i64 = 16_384;

/// excelize's `isNumWithinPrecision`.
fn within_precision(s: &str) -> bool {
    if s.contains(['.', 'E', 'e']) {
        return false;
    }
    let t = s.trim_start_matches(['+', '-', '0']);
    t.trim_end_matches('0').len() <= 15
}

/// A cell as cellXMLHandler reads it.
#[derive(Default)]
struct Cell {
    r: String,
    s: i64,
    t: String,
    v: String,
    f: bool,
    is: Option<Node>,
}

/// excelize's `cellXMLHandler`; of its errors the caller only heeds those
/// of this server's own.
fn cell_xml(d: &mut Decoder<'_>, start: &Start, cell: &mut Cell) -> Result<(), Fail> {
    for a in &start.attrs {
        match a.name.local.as_str() {
            "r" => cell.r = a.value.clone(),
            "s" => match parse_int(&a.value, 64) {
                Ok(v) => cell.s = v,
                Err(e) => return Err(Fail::Msg(e.message().to_owned())),
            },
            "t" => cell.t = a.value.clone(),
            _ => {}
        }
    }
    loop {
        match d.token()? {
            Tok::Start(se) => match se.name.local.as_str() {
                "v" => cell.v = decode_string(d)?,
                "f" => {
                    cell.f = true;
                    let mut n = Node::default();
                    decode_element(d, tables::F, &se, &mut n)?;
                }
                "is" => {
                    let n = cell.is.get_or_insert_with(Node::default);
                    decode_element(d, tables::SI, &se, n)?;
                }
                _ => {}
            },
            Tok::End(n) if n == start.name => return Ok(()),
            _ => {}
        }
    }
}

/// excelize's `attrValToInt`.
fn attr_int(name: &str, attrs: &[Attr]) -> (i64, Option<NumErr>) {
    let mut val = 0;
    for a in attrs {
        if a.name.local == name {
            let (v, e) = atoi(&a.value);
            val = v;
            if e.is_some() {
                return (val, e);
            }
        }
    }
    (val, None)
}

/// excelize's `ColumnNameToNumber`.
fn column_number(name: &str) -> Result<i64, String> {
    if name.is_empty() {
        return Err(format!(
            "invalid column name {}",
            crate::text::go_quote(name)
        ));
    }
    let mut col = 0i64;
    let mut multi = 1i64;
    for c in name.bytes().rev() {
        if c.is_ascii_uppercase() {
            col += i64::from(c - b'A' + 1) * multi;
        } else if c.is_ascii_lowercase() {
            col += i64::from(c - b'a' + 1) * multi;
        } else {
            return Err(format!(
                "invalid column name {}",
                crate::text::go_quote(name)
            ));
        }
        if col > MAX_COLUMNS {
            return Err(format!(
                "the column number must be greater than or equal to 1 and less than or equal to {MAX_COLUMNS}"
            ));
        }
        multi *= 26;
    }
    Ok(col)
}

/// excelize's `CellNameToCoordinates`: the column.
fn cell_column(cell: &str) -> Result<i64, String> {
    let alpha = |c: u8| c.is_ascii_alphabetic() || c == b'$';
    let b = cell.as_bytes();
    let invalid = || {
        format!(
            "cannot convert cell {} to coordinates: invalid cell name {}",
            crate::text::go_quote(cell),
            crate::text::go_quote(cell)
        )
    };
    if !b.first().is_some_and(|&c| alpha(c)) {
        return Err(invalid());
    }
    let Some(i) = b.iter().rposition(|&c| alpha(c)) else {
        return Err(invalid());
    };
    if i + 1 >= b.len() {
        return Err(invalid());
    }
    let col = cell.get(..=i).unwrap_or_default().replace('$', "");
    let (row, err) = atoi(cell.get(i + 1..).unwrap_or_default());
    if err.is_some() || row <= 0 {
        return Err(invalid());
    }
    if row > TOTAL_ROWS {
        return Err("row number exceeds maximum limit".into());
    }
    column_number(&col)
}

/// Go's csv.Writer over a bytes.Buffer, with what its 4 KiB bufio
/// buffer has passed on so far: workbookCSV checks the buffer's length.
#[derive(Default)]
struct CsvOut {
    out: Vec<u8>,
    buffered: usize,
    flushed: usize,
}

const BUF: usize = 4096;

impl CsvOut {
    fn byte(&mut self, c: u8) {
        if self.buffered >= BUF {
            self.flushed += self.buffered;
            self.buffered = 0;
        }
        self.buffered += 1;
        self.out.push(c);
    }

    fn string(&mut self, s: &[u8]) {
        self.out.extend_from_slice(s);
        let mut n = s.len();
        while n > BUF - self.buffered {
            if self.buffered == 0 {
                self.flushed += n;
                return;
            }
            let fill = BUF - self.buffered;
            self.flushed += BUF;
            self.buffered = 0;
            n -= fill;
        }
        self.buffered += n;
    }

    /// Writes the row, with empty cells up to `width` of them.
    fn record(&mut self, row: &Row, width: usize) {
        let missing = width.saturating_sub(row.ends.len());
        let blanks = std::iter::repeat_n("", missing);
        for (i, field) in row.cells().chain(blanks).enumerate() {
            if i > 0 {
                self.byte(b',');
            }
            self.field(field);
        }
        self.byte(b'\n');
    }

    fn field(&mut self, field: &str) {
        if !needs_quotes(field) {
            return self.string(field.as_bytes());
        }
        self.byte(b'"');
        let mut f = field.as_bytes();
        while !f.is_empty() {
            let special = |c: &u8| matches!(c, b'"' | b'\r' | b'\n');
            let (plain, rest) = f.split_at(f.iter().position(special).unwrap_or(f.len()));
            self.string(plain);
            match rest.first() {
                Some(b'"') => self.string(b"\"\""),
                Some(c) => self.byte(*c),
                None => {}
            }
            f = rest.get(1..).unwrap_or_default();
        }
        self.byte(b'"');
    }
}

/// A row's cells, one after another in one string.
#[derive(Default)]
struct Row {
    text: String,
    /// Where each cell ends.
    ends: Vec<usize>,
}

impl Row {
    fn push(&mut self, cell: &str) {
        self.text.push_str(cell);
        self.ends.push(self.text.len());
    }

    fn cells(&self) -> impl Iterator<Item = &str> {
        let starts = std::iter::once(0).chain(self.ends.iter().copied());
        starts
            .zip(&self.ends)
            .map(|(from, to)| self.text.get(from..*to).unwrap_or_default())
    }
}

/// Go's `fieldNeedsQuotes` with a comma.
fn needs_quotes(f: &str) -> bool {
    if f.is_empty() {
        return false;
    }
    if f == "\\." {
        return true;
    }
    if f.bytes().any(|c| matches!(c, b'\n' | b'\r' | b'"' | b',')) {
        return true;
    }
    f.chars().next().is_some_and(char::is_whitespace)
}

/// The rows iterator.
struct Rows<'a> {
    d: Decoder<'a>,
    max_rows: bool,
    cur: i64,
    seek: i64,
    token: Option<Start>,
}

impl Rows<'_> {
    /// excelize's `Next`.
    fn next(&mut self) -> bool {
        if self.max_rows {
            return false;
        }
        self.seek += 1;
        if self.cur >= self.seek {
            return true;
        }
        while let Ok(t) = self.d.token() {
            match t {
                Tok::Start(e) if e.name.local == "row" => {
                    self.cur += 1;
                    let (n, _) = attr_int("r", &e.attrs);
                    if n > TOTAL_ROWS {
                        self.max_rows = true;
                        return false;
                    }
                    if n != 0 {
                        self.cur = n;
                    }
                    self.token = Some(e);
                    return true;
                }
                Tok::End(Name { local, .. }) if local == "sheetData" => return false,
                _ => {}
            }
        }
        false
    }
}

fn too_big(max: usize) -> Bad {
    Bad(format!("it's bigger than {} MB as a table", max >> 20))
}

struct Sheet<'a> {
    rows: Rows<'a>,
    book: &'a Book<'a>,
    styles: Styles,
    texts: Option<Texts>,
    /// How many bytes of CSV it may be.
    max: usize,
}

impl Sheet<'_> {
    /// excelize's `sharedStringsReader`, and the content types it reads
    /// on the way.
    fn read_texts(&mut self) -> Result<(), Bad> {
        if self.texts.is_none() {
            self.texts = Some(Texts::read(&self.book.zip)?);
            self.book
                .decode("[Content_Types].xml", tables::CONTENT_TYPES)
                .map_err(|f| Bad(f.to_string()))?;
        }
        Ok(())
    }

    /// excelize's `getValueFrom`.
    fn value(&mut self, c: Cell) -> Result<String, Bad> {
        let (value, number) = match c.t.as_str() {
            "b" if c.v == "1" => return Ok("TRUE".into()),
            "b" if c.v == "0" => return Ok("FALSE".into()),
            "b" => (c.v, false),
            "d" => (dates::number_of(&c.v).unwrap_or(c.v), true),
            "s" if c.v.is_empty() => (c.v, false),
            "s" => {
                let (i, _) = atoi(c.v.trim());
                let texts = self.texts.as_ref();
                let i = usize::try_from(i).ok();
                match i.and_then(|i| texts?.get(i)) {
                    Some(v) => (v.to_owned(), false),
                    // "invalid shared string index", which the row
                    // reader drops.
                    None => return Ok(String::new()),
                }
            }
            "str" => return Ok(c.v),
            "inlineStr" => (c.is.as_ref().map_or(c.v, text_of), false),
            _ => {
                let v = match is_numeric(&c.v) {
                    Some((prec, n)) if prec > 15 && !within_precision(&c.v) => format_g(n, 15),
                    Some((_, n)) => format_f(n),
                    None => c.v,
                };
                (v, true)
            }
        };
        self.styles.show(c.s, value, number)
    }

    /// excelize's `Columns`.
    fn columns(&mut self) -> Result<Row, Bad> {
        let mut row = Row::default();
        if self.rows.cur > self.rows.seek {
            return Ok(row);
        }
        self.read_texts()?;
        let mut col: i64 = 0;
        loop {
            // The row Next found, or what comes after it.
            let found = self.rows.token.take();
            let known = found.is_some();
            let t = match found {
                Some(start) => Tok::Start(start),
                None => match self.rows.d.token() {
                    Ok(t) => t,
                    Err(_) => return Ok(row),
                },
            };
            match t {
                Tok::Start(e) if e.name.local == "row" => {
                    if self.start_row(&e, known)? {
                        return Ok(row);
                    }
                }
                Tok::Start(e) if e.name.local == "c" => self.cell(&e, &mut col, &mut row)?,
                Tok::End(n) if n.local == "sheetData" => return Ok(row),
                _ => {}
            }
        }
    }

    /// Takes the number of the row that starts; true when it is a later one
    /// than the one being read. `known` rows were counted by Next.
    fn start_row(&mut self, start: &Start, known: bool) -> Result<bool, Bad> {
        let (n, err) = attr_int("r", &start.attrs);
        if n > TOTAL_ROWS {
            self.rows.max_rows = true;
            return Err(Bad("row number exceeds maximum limit".into()));
        }
        if n != 0 {
            self.rows.cur = n;
        } else if !known {
            self.rows.cur += 1;
        }
        match err {
            Some(e) => Err(Bad(e.message().to_owned())),
            None => Ok(self.rows.cur > self.rows.seek),
        }
    }

    /// Reads a cell and puts it in its column.
    fn cell(&mut self, start: &Start, col: &mut i64, row: &mut Row) -> Result<(), Bad> {
        *col += 1;
        let mut cell = Cell::default();
        if let Err(f) = cell_xml(&mut self.rows.d, start, &mut cell) {
            if let Some(why) = f.refusal() {
                return Err(Bad(why.to_owned()));
            }
        }
        if !cell.r.is_empty() {
            *col = cell_column(&cell.r).map_err(Bad)?;
        }
        let blank = *col - i64::try_from(row.ends.len()).unwrap_or(i64::MAX);
        let formula = cell.f;
        let value = self.value(cell)?;
        if !value.is_empty() || formula {
            for _ in 1..blank {
                row.push("");
            }
            row.push(&value);
        }
        // Its commas count too.
        if row.text.len() + row.ends.len() > self.max.saturating_add(BUF) {
            return Err(too_big(self.max));
        }
        Ok(())
    }
}

/// workbookCSV's loop over the first sheet, which `path` is.
pub(super) fn csv(book: &Book<'_>, path: &str, max: usize) -> Result<Vec<u8>, Bad> {
    let sheet = book.zip.pieces(path).map_err(|e| Bad(e.to_string()))?;
    let mut sheet = Sheet {
        rows: Rows {
            d: Decoder::of(sheet),
            max_rows: false,
            cur: 0,
            seek: 0,
            token: None,
        },
        book,
        styles: Styles::of(&book.styles, book.date1904),
        texts: None,
        max,
    };
    let mut out = CsvOut::default();
    let mut width: Option<usize> = None;
    while sheet.rows.next() {
        let row = sheet.columns()?;
        if width.is_none() && row.ends.is_empty() {
            continue; // blank rows above the header
        }
        out.record(&row, *width.get_or_insert(row.ends.len()));
        if out.flushed > max {
            return Err(too_big(max));
        }
    }
    if let Some(why) = sheet.rows.d.refusal() {
        return Err(Bad(why.to_owned()));
    }
    if width.is_none() {
        return Err(Bad("its first sheet is empty".into()));
    }
    Ok(out.out)
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::panic)]
mod tests {
    use super::*;

    #[test]
    fn reads_names_as_excelize_does() {
        assert_eq!(cell_column("B3"), Ok(2));
        assert_eq!(cell_column("$AA$10"), Ok(27));
        assert_eq!(
            cell_column("3B").unwrap_err(),
            "cannot convert cell \"3B\" to coordinates: invalid cell name \"3B\""
        );
        assert_eq!(
            cell_column("A1B2").unwrap_err(),
            "invalid column name \"A1B\""
        );
        assert_eq!(
            cell_column("A1048577").unwrap_err(),
            "row number exceeds maximum limit"
        );
        assert!(cell_column("ZZZZ1")
            .unwrap_err()
            .starts_with("the column number"));
        assert!(within_precision("1234567890123450000"));
        assert!(!within_precision("1234567890123456"));
    }

    fn row(cells: &[&str]) -> Row {
        let mut row = Row::default();
        cells.iter().for_each(|c| row.push(c));
        row
    }

    #[test]
    fn counts_what_bufio_passes_on() {
        let mut o = CsvOut::default();
        o.record(&row(&["a".repeat(5000).as_str()]), 0);
        assert_eq!((o.flushed, o.buffered), (5000, 1));
        o.record(&row(&["b".repeat(4094).as_str()]), 1);
        assert_eq!((o.flushed, o.buffered), (5000, 4096));
        o.byte(b'x');
        assert_eq!((o.flushed, o.buffered), (5000 + 4096, 1));
        let mut q = CsvOut::default();
        q.record(&row(&["a,b", "say \"hi\"", " lead", "\\."]), 5);
        assert_eq!(
            String::from_utf8(q.out).unwrap(),
            "\"a,b\",\"say \"\"hi\"\"\",\" lead\",\"\\.\",\n"
        );
    }
}
