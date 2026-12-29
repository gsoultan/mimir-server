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
use super::xml::{Attr, Decoder, Name, Start, Tok};
use super::{read_failed, tables, Bad, Book};

/// excelize's `TotalRows`.
const TOTAL_ROWS: i64 = 1_048_576;
/// excelize's `MaxColumns`.
const MAX_COLUMNS: i64 = 16_384;

fn not_here() -> Bad {
    Bad::NotHere("This Excel file is read by the Go server.".into())
}

#[derive(Clone, Copy, PartialEq)]
enum CellType {
    Bool,
    SharedString,
    InlineString,
    Number,
}

/// What formattedValue needs from the styles.
struct Styles {
    /// `cellXfs`: each xf's numFmtId, when it has one; None without
    /// the element.
    xfs: Option<Vec<Option<i64>>>,
    /// `numFmts`: id, formatCode, formatCode16; None without the element.
    fmts: Option<Vec<(i64, String, String)>>,
}

/// An int field as Go holds it after decoding: TrimSpace'd and parsed,
/// zero when empty (the decode already checked it parses).
fn int_of(s: &str) -> i64 {
    if s.is_empty() {
        return 0;
    }
    parse_int(s.trim(), 64).unwrap_or(0)
}

impl Styles {
    fn of(n: &Node) -> Styles {
        let xfs = n.node("CellXfs").map(|c| {
            c.nodes("Xf")
                .map(|x| x.str("NumFmtID").map(int_of))
                .collect()
        });
        let fmts = n.node("NumFmts").map(|f| {
            f.nodes("NumFmt")
                .map(|x| {
                    (
                        x.str("NumFmtID").map_or(0, int_of),
                        x.str("FormatCode").unwrap_or("").to_owned(),
                        x.str("FormatCode16").unwrap_or("").to_owned(),
                    )
                })
                .collect()
        });
        Styles { xfs, fmts }
    }
}

/// The General format: a number with more than 11 digits is written
/// with 10 significant ones.
fn general(v: String, t: CellType) -> String {
    if t != CellType::Number {
        return v;
    }
    match is_numeric(&v) {
        Some((prec, n)) if prec > 11 => format_g(n, 10),
        _ => v,
    }
}

/// One format code: only General and text are read here.
fn format_code(v: String, code: &str, t: CellType) -> Result<String, Bad> {
    match code {
        "General" | "general" | "GENERAL" => Ok(general(v, t)),
        "@" => Ok(v),
        _ => Err(Bad::NotHere(
            "Number formats are read by the Go server.".into(),
        )),
    }
}

/// excelize's built-in number formats (`builtInNumFmt`).
fn built_in(id: i64) -> bool {
    matches!(id, 0..=4 | 9..=22 | 37..=49)
}

/// excelize's `formattedValue`.
fn formatted(styles: &Styles, s: i64, v: String, t: CellType) -> Result<String, Bad> {
    if s == 0 {
        return Ok(v);
    }
    let Some(xfs) = &styles.xfs else {
        return Ok(v);
    };
    let Some(xf) = usize::try_from(s).ok().and_then(|i| xfs.get(i)) else {
        return Ok(v);
    };
    let id = xf.unwrap_or(0);
    if let Some(fmts) = &styles.fmts {
        if let Some((_, code, code16)) = fmts.iter().find(|(f, _, _)| *f == id) {
            let code = if code16.is_empty() { code } else { code16 };
            return format_code(v, code, t);
        }
    }
    match id {
        0 => Ok(general(v, t)),
        49 => Ok(v),
        id if built_in(id) => Err(Bad::NotHere(
            "Number formats are read by the Go server.".into(),
        )),
        // The language formats need a culture, which workbookCSV
        // doesn't set; other ids have no format.
        _ => Ok(v),
    }
}

/// excelize's `isNumWithinPrecision`.
fn within_precision(s: &str) -> bool {
    if s.contains(['.', 'E', 'e']) {
        return false;
    }
    let t = s.trim_start_matches(['+', '-', '0']);
    t.trim_end_matches('0').len() <= 15
}

/// excelize's `bstrUnmarshal`: `_xHHHH_` escapes read as characters.
fn bstr_unmarshal(s: &str) -> String {
    if !s.contains("_x") {
        return s.to_owned();
    }
    let b = s.as_bytes();
    let mut out = String::new();
    let mut cursor = 0;
    let mut i = 0;
    while i + 7 <= b.len() {
        let m = b.get(i..i + 7).unwrap_or_default();
        let is_match = m.first() == Some(&b'_')
            && m.get(1) == Some(&b'x')
            && m.get(2..6)
                .is_some_and(|h| h.iter().all(u8::is_ascii_hexdigit))
            && m.get(6) == Some(&b'_');
        if !is_match {
            i += 1;
            continue;
        }
        out.push_str(s.get(cursor..i).unwrap_or_default());
        // _x005F_ is an underscore, as the escape itself reads;
        // strconv.Unquote(`"\uHHHH"`) reads a surrogate as nothing.
        let hex = s.get(i + 2..i + 6).unwrap_or_default();
        if let Some(c) = u32::from_str_radix(hex, 16).ok().and_then(char::from_u32) {
            out.push(c);
        }
        cursor = i + 7;
        i += 7;
    }
    out.push_str(s.get(cursor..).unwrap_or_default());
    out
}

/// `xlsxSI.String`.
fn si_string(n: &Node) -> String {
    let mut v = String::new();
    if let Some(t) = n.node("T") {
        v.push_str(t.str("Val").unwrap_or(""));
    }
    for r in n.nodes("R") {
        if let Some(t) = r.node("T") {
            v.push_str(t.str("Val").unwrap_or(""));
        }
    }
    if v.is_empty() {
        return v;
    }
    bstr_unmarshal(&v)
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

/// excelize's `cellXMLHandler`; its error is dropped by the caller, but
/// what it stops reading only Go knows when this port can't read it.
fn cell_xml(d: &mut Decoder<'_>, start: &Start, cell: &mut Cell) -> Result<(), Fail> {
    for a in &start.attrs {
        match a.name.local.as_str() {
            "r" => cell.r = a.value.clone(),
            "s" => match parse_int(&a.value, 64) {
                Ok(v) => cell.s = v,
                Err(NumErr::NotHere) => return Err(Fail::NotHere("")),
                Err(e) => return Err(Fail::Msg(e.message().unwrap_or_default())),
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

/// A failure only the Go server can see past.
fn is_not_here(f: &Fail) -> bool {
    f.message().is_none()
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

    fn record(&mut self, rec: &[String]) {
        for (i, field) in rec.iter().enumerate() {
            if i > 0 {
                self.byte(b',');
            }
            if !needs_quotes(field) {
                self.string(field.as_bytes());
                continue;
            }
            self.byte(b'"');
            let mut f = field.as_bytes();
            while !f.is_empty() {
                let i = f
                    .iter()
                    .position(|c| matches!(c, b'"' | b'\r' | b'\n'))
                    .unwrap_or(f.len());
                self.string(f.get(..i).unwrap_or_default());
                f = f.get(i..).unwrap_or_default();
                if let Some(&c) = f.first() {
                    match c {
                        b'"' => self.string(b"\"\""),
                        _ => self.byte(c),
                    }
                    f = f.get(1..).unwrap_or_default();
                }
            }
            self.byte(b'"');
        }
        self.byte(b'\n');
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
    /// The sheet holds what only the Go server reads.
    not_here: bool,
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
        loop {
            let t = match self.d.token() {
                Ok(t) => t,
                Err(e) => {
                    self.not_here = is_not_here(&Fail::from(e));
                    return false;
                }
            };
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
    }
}

/// What a row read gives back, as Go's (cells, err).
type Read = Result<Vec<String>, Bad>;

struct Sheet<'a> {
    rows: Rows<'a>,
    book: &'a Book,
    styles: Styles,
    sst: Option<Vec<String>>,
}

impl Sheet<'_> {
    /// excelize's `sharedStringsReader`, and the content types it
    /// reads on the way.
    fn shared_strings(&mut self) -> Result<(), Bad> {
        if self.sst.is_some() {
            return Ok(());
        }
        let n = self
            .book
            .decode("xl/sharedStrings.xml", tables::SST)
            .map_err(|f| read_failed(&f))?;
        self.sst = Some(n.nodes("SI").map(si_string).collect());
        self.book
            .decode("[Content_Types].xml", tables::CONTENT_TYPES)
            .map_err(|f| read_failed(&f))?;
        Ok(())
    }

    /// excelize's `getValueFrom`.
    fn value(&self, c: Cell) -> Result<String, Bad> {
        let st = &self.styles;
        match c.t.as_str() {
            "b" => {
                if c.v == "1" {
                    return Ok("TRUE".into());
                }
                if c.v == "0" {
                    return Ok("FALSE".into());
                }
                formatted(st, c.s, c.v, CellType::Bool)
            }
            "d" => {
                if c.v.is_empty() && c.s == 0 {
                    return Ok(String::new());
                }
                Err(Bad::NotHere("Date cells are read by the Go server.".into()))
            }
            "s" => {
                if c.v.is_empty() {
                    return formatted(st, c.s, c.v, CellType::SharedString);
                }
                let (i, _) = atoi(c.v.trim());
                let sst = self.sst.as_deref().unwrap_or_default();
                match usize::try_from(i).ok().and_then(|i| sst.get(i)) {
                    Some(v) => formatted(st, c.s, v.clone(), CellType::SharedString),
                    // "invalid shared string index", which the row
                    // reader drops.
                    None => Ok(String::new()),
                }
            }
            "str" => Ok(c.v),
            "inlineStr" => match &c.is {
                Some(n) => formatted(st, c.s, si_string(n), CellType::InlineString),
                None => formatted(st, c.s, c.v, CellType::InlineString),
            },
            _ => {
                let v = match is_numeric(&c.v) {
                    Some((prec, n)) if prec > 15 && !within_precision(&c.v) => format_g(n, 15),
                    Some((_, n)) => format_f(n),
                    None => c.v,
                };
                formatted(st, c.s, v, CellType::Number)
            }
        }
    }

    /// excelize's `Columns`.
    fn columns(&mut self) -> Read {
        if self.rows.cur > self.rows.seek {
            return Ok(Vec::new());
        }
        self.shared_strings()?;
        let mut cells: Vec<String> = Vec::new();
        let mut col: i64 = 0;
        let mut err: Option<String> = None;
        loop {
            let t = match self.rows.token.clone() {
                Some(t) => Tok::Start(t),
                None => match self.rows.d.token() {
                    Ok(t) => t,
                    Err(e) if is_not_here(&Fail::from(e.clone())) => return Err(not_here()),
                    Err(_) => break,
                },
            };
            match t {
                Tok::Start(e) => {
                    if e.name.local == "row" {
                        let (n, e2) = attr_int("r", &e.attrs);
                        err = match e2 {
                            Some(NumErr::NotHere) => return Err(not_here()),
                            Some(x) => x.message(),
                            None => None,
                        };
                        if n > TOTAL_ROWS {
                            self.rows.max_rows = true;
                            self.rows.token = None;
                            return Err(Bad::Why("row number exceeds maximum limit".into()));
                        } else if n != 0 {
                            self.rows.cur = n;
                        } else if self.rows.token.is_none() {
                            self.rows.cur += 1;
                        }
                        self.rows.token = Some(e.clone());
                        if self.rows.cur > self.rows.seek {
                            self.rows.token = None;
                            return match err {
                                Some(m) => Err(Bad::Why(m)),
                                None => Ok(cells),
                            };
                        }
                    }
                    if e.name.local == "c" {
                        col += 1;
                        let mut cell = Cell::default();
                        if let Err(f) = cell_xml(&mut self.rows.d, &e, &mut cell) {
                            if is_not_here(&f) {
                                return Err(not_here());
                            }
                        }
                        if !cell.r.is_empty() {
                            match cell_column(&cell.r) {
                                Ok(c) => col = c,
                                Err(m) => {
                                    self.rows.token = None;
                                    return Err(Bad::Why(m));
                                }
                            }
                        }
                        let blank = col - i64::try_from(cells.len()).unwrap_or(i64::MAX);
                        let formula = cell.f;
                        let val = self.value(cell)?;
                        if !val.is_empty() || formula {
                            for _ in 1..blank.max(1) {
                                cells.push(String::new());
                            }
                            cells.push(val);
                        }
                    }
                    if let Some(m) = err.take() {
                        self.rows.token = None;
                        return Err(Bad::Why(m));
                    }
                    self.rows.token = None;
                }
                Tok::End(n) if n.local == "sheetData" => {
                    return match err {
                        Some(m) => Err(Bad::Why(m)),
                        None => Ok(cells),
                    };
                }
                _ => {}
            }
        }
        match err {
            Some(m) => Err(Bad::Why(m)),
            None => Ok(cells),
        }
    }
}

/// workbookCSV's loop over the first sheet.
pub(super) fn csv(book: &Book, path: &str, max: usize) -> Result<Vec<u8>, Bad> {
    let mut sheet = Sheet {
        rows: Rows {
            d: Decoder::new(book.part(path)),
            max_rows: false,
            not_here: false,
            cur: 0,
            seek: 0,
            token: None,
        },
        book,
        styles: Styles::of(&book.styles),
        sst: None,
    };
    let mut out = CsvOut {
        out: Vec::new(),
        buffered: 0,
        flushed: 0,
    };
    let mut width: Option<usize> = None;
    while sheet.rows.next() {
        let mut row = sheet.columns()?;
        let w = match width {
            Some(w) => w,
            None => {
                if row.is_empty() {
                    continue;
                }
                width = Some(row.len());
                row.len()
            }
        };
        while row.len() < w {
            row.push(String::new());
        }
        out.record(&row);
        if out.flushed > max {
            return Err(Bad::Why(format!(
                "it's bigger than {} MB as a table",
                max >> 20
            )));
        }
    }
    if sheet.rows.not_here {
        return Err(not_here());
    }
    if width.is_none() {
        return Err(Bad::Why("its first sheet is empty".into()));
    }
    Ok(out.out)
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::panic)]
mod tests {
    use super::*;

    #[test]
    fn reads_escapes_and_names_as_excelize_does() {
        assert_eq!(bstr_unmarshal("a_x0041_b"), "aAb");
        assert_eq!(bstr_unmarshal("_x005F_x0041_"), "_x0041_");
        assert_eq!(bstr_unmarshal("_xD800_x"), "x");
        assert_eq!(bstr_unmarshal("_x00e9_"), "é");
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

    #[test]
    fn counts_what_bufio_passes_on() {
        let mut o = CsvOut {
            out: Vec::new(),
            buffered: 0,
            flushed: 0,
        };
        o.record(&["a".repeat(5000)]);
        assert_eq!((o.flushed, o.buffered), (5000, 1));
        o.record(&["b".repeat(4094)]);
        assert_eq!((o.flushed, o.buffered), (5000, 4096));
        o.byte(b'x');
        assert_eq!((o.flushed, o.buffered), (5000 + 4096, 1));
        let mut q = CsvOut {
            out: Vec::new(),
            buffered: 0,
            flushed: 0,
        };
        q.record(&[
            "a,b".into(),
            "say \"hi\"".into(),
            " lead".into(),
            "\\.".into(),
            String::new(),
        ]);
        assert_eq!(
            String::from_utf8(q.out).unwrap(),
            "\"a,b\",\"say \"\"hi\"\"\",\" lead\",\"\\.\",\n"
        );
    }
}
