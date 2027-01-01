// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! CSV read and written as Go's encoding/csv reads and writes it, with a comma
//! between fields: empty lines skipped, \r\n read as \n, quotes doubled inside
//! quoted fields, and a broken record an error, that the next read carries on
//! after. Unlike there, a record of more than [`MOST_FIELDS`] is broken too.

use std::fmt;

/// The mark that Excel's "CSV UTF-8" and many exports put before the first
/// name of a table.
pub const BYTE_ORDER_MARK: &[u8] = "\u{feff}".as_bytes();

/// The most fields of a record that is kept, as many as a sheet of Excel has
/// columns. A line of nothing but commas has as many fields as bytes, and each
/// one kept takes many times that.
pub const MOST_FIELDS: usize = 16_384;

/// What broke a record.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ParseError {
    pub start_line: usize,
    pub line: usize,
    pub column: usize,
    pub kind: ErrorKind,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ErrorKind {
    BareQuote,
    Quote,
    FieldCount,
}

impl fmt::Display for ErrorKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            ErrorKind::BareQuote => "bare \" in non-quoted-field",
            ErrorKind::Quote => "extraneous or missing \" in quoted-field",
            ErrorKind::FieldCount => "wrong number of fields",
        })
    }
}

impl fmt::Display for ParseError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if self.kind == ErrorKind::FieldCount {
            return write!(f, "record on line {}: {}", self.line, self.kind);
        }
        if self.start_line != self.line {
            return write!(
                f,
                "record on line {}; parse error on line {}, column {}: {}",
                self.start_line, self.line, self.column, self.kind
            );
        }
        write!(
            f,
            "parse error on line {}, column {}: {}",
            self.line, self.column, self.kind
        )
    }
}

/// Go's `csv.Reader` with `Comma` ','.
pub struct Reader<'a> {
    rest: &'a [u8],
    pub trim_leading_space: bool,
    pub lazy_quotes: bool,
    /// 0 takes the first record's count, a negative number any count.
    pub fields_per_record: i64,
    /// The byte between fields.
    pub comma: u8,
    num_line: usize,
    /// Whether the next cell is the very first of a table.
    begins: bool,
    /// The line being read, kept so that its memory is used again.
    line: Vec<u8>,
}

/// A record that keeps its memory for the next one, for reading a long
/// table without holding it.
#[derive(Debug, Default)]
pub struct Record {
    fields: Vec<String>,
    len: usize,
}

impl Record {
    pub fn fields(&self) -> &[String] {
        self.fields.get(..self.len).unwrap_or(&[])
    }

    fn clear(&mut self) {
        self.len = 0;
    }

    fn push(&mut self, value: &str) {
        match self.fields.get_mut(self.len) {
            Some(field) => {
                field.clear();
                field.push_str(value);
            }
            None => self.fields.push(value.to_owned()),
        }
        self.len += 1;
    }
}

/// What one [`Reader::read_into`] gives.
#[derive(Debug, PartialEq)]
pub enum Step {
    /// The record is filled.
    Record,
    Broken(ParseError),
    End,
}

/// What one read gives: a record, a broken one, or the end.
#[derive(Debug, PartialEq)]
pub enum Read {
    Record(Vec<String>),
    Broken(ParseError),
    End,
}

fn length_nl(b: &[u8]) -> usize {
    usize::from(b.last() == Some(&b'\n'))
}

/// The length of the leading white space of b, as `unicode.IsSpace`
/// finds it; a byte that isn't UTF-8 ends it.
fn leading_space(b: &[u8]) -> Option<usize> {
    let mut i = 0;
    while i < b.len() {
        let rest = b.get(i..)?;
        let n = match rest.first() {
            Some(&c) if c < 0x80 => 1,
            Some(&c) if c >= 0xf0 => 4,
            Some(&c) if c >= 0xe0 => 3,
            _ => 2,
        };
        let ch = rest
            .get(..n)
            .and_then(|s| std::str::from_utf8(s).ok())
            .and_then(|s| s.chars().next());
        match ch {
            Some(c) if c.is_whitespace() => i += n,
            _ => return Some(i),
        }
    }
    None
}

impl<'a> Reader<'a> {
    /// Reads the table b from its start, without the [`BYTE_ORDER_MARK`] it
    /// may have there. Left in, it would be part of the first name, and break
    /// one in quotes. It isn't part of the name within its quotes either,
    /// where a program leaves it that took it for a letter.
    pub fn new(b: &'a [u8]) -> Reader<'a> {
        Reader {
            begins: true,
            ..Reader::within(b.strip_prefix(BYTE_ORDER_MARK).unwrap_or(b))
        }
    }

    /// Reads on in a table from b, where one of its records starts.
    pub fn within(b: &'a [u8]) -> Reader<'a> {
        Reader {
            rest: b,
            trim_leading_space: false,
            lazy_quotes: false,
            fields_per_record: -1,
            comma: b',',
            num_line: 0,
            begins: false,
            line: Vec::new(),
        }
    }

    /// How many bytes are still to read: the input's length less this is
    /// Go's `InputOffset`.
    pub fn remaining(&self) -> usize {
        self.rest.len()
    }

    /// What is still to read.
    pub fn rest(&self) -> &'a [u8] {
        self.rest
    }

    /// The next line with its \n, \r\n read as \n, and a \r before the end
    /// dropped; empty at the end.
    fn read_line(&mut self, line: &mut Vec<u8>) {
        line.clear();
        self.num_line += 1;
        if self.rest.is_empty() {
            return;
        }
        let (next, rest) = match self.rest.iter().position(|&c| c == b'\n') {
            Some(i) => self.rest.split_at(i + 1),
            None => (self.rest, &[][..]),
        };
        self.rest = rest;
        match next {
            [start @ .., b'\r', b'\n'] => {
                line.extend_from_slice(start);
                line.push(b'\n');
            }
            [start @ .., b'\r'] => line.extend_from_slice(start),
            _ => line.extend_from_slice(next),
        }
    }

    pub fn read(&mut self) -> Read {
        match self.read_most(MOST_FIELDS + 1) {
            Read::Record(r) if r.len() > MOST_FIELDS => Read::Broken(self.too_many()),
            read => read,
        }
    }

    /// Says that the record just read has more than [`MOST_FIELDS`].
    fn too_many(&self) -> ParseError {
        ParseError {
            start_line: self.num_line,
            line: self.num_line,
            column: 1,
            kind: ErrorKind::FieldCount,
        }
    }

    /// [`Reader::read`], keeping only the first `most` fields, however many
    /// there are. A header is read with one more than it may have, which is
    /// enough to tell that it has too many.
    pub fn read_most(&mut self, most: usize) -> Read {
        let most = most.min(self.most_fields());
        let mut fields = Vec::new();
        let step = self.read_each(|i, field| {
            if i < most {
                fields.push(field.to_owned());
            }
        });
        match step {
            Step::Record => Read::Record(fields),
            Step::Broken(e) => Read::Broken(e),
            Step::End => Read::End,
        }
    }

    /// Go's `Read`, into a record whose memory is used again.
    pub fn read_into(&mut self, rec: &mut Record) -> Step {
        let most = self.most_fields().min(MOST_FIELDS + 1);
        rec.clear();
        let step = self.read_each(|i, field| {
            if i < most {
                rec.push(field);
            }
        });
        match step {
            Step::Record if rec.len > MOST_FIELDS => Step::Broken(self.too_many()),
            step => step,
        }
    }

    /// The most fields a record can have without being broken, so no more
    /// than these are kept.
    fn most_fields(&self) -> usize {
        match usize::try_from(self.fields_per_record) {
            Ok(n) if n > 0 => n,
            _ => usize::MAX,
        }
    }

    /// Go's `Read`, giving each field with its place as it is read, as text
    /// with what isn't UTF-8 replaced. A record takes no memory but its line,
    /// however many fields it has. A broken one has given the fields before
    /// what breaks it.
    pub fn read_each(&mut self, field: impl FnMut(usize, &str)) -> Step {
        let mut line = std::mem::take(&mut self.line);
        let step = self.read_record(&mut line, field);
        self.line = line;
        step
    }

    fn read_record(&mut self, line: &mut Vec<u8>, mut field: impl FnMut(usize, &str)) -> Step {
        let mut found = 0;
        let mut begins = std::mem::take(&mut self.begins);
        let mut give = |mut b: &[u8]| {
            if std::mem::take(&mut begins) {
                b = b.strip_prefix(BYTE_ORDER_MARK).unwrap_or(b);
            }
            field(found, &String::from_utf8_lossy(b));
            found += 1;
        };
        // Empty lines are skipped.
        loop {
            self.read_line(line);
            if line.is_empty() {
                return Step::End;
            }
            if line.len() != length_nl(line) {
                break;
            }
        }
        let rec_line = self.num_line;
        let mut pos_line = self.num_line;
        let mut col = 1usize;
        let mut at = 0usize;
        let mut err: Option<ParseError> = None;
        let fail = |line, column, kind| ParseError {
            start_line: rec_line,
            line,
            column,
            kind,
        };
        'field: loop {
            if self.trim_leading_space {
                let cur = line.get(at..).unwrap_or(&[]);
                let i = match leading_space(cur) {
                    Some(i) => i,
                    None => {
                        col -= length_nl(cur);
                        cur.len()
                    }
                };
                at += i;
                col += i;
            }
            let cur = line.get(at..).unwrap_or(&[]);
            if cur.first() != Some(&b'"') {
                // A field without quotes.
                let i = cur.iter().position(|&c| c == self.comma);
                let bare = match i {
                    Some(i) => cur.get(..i).unwrap_or(&[]),
                    None => cur.get(..cur.len() - length_nl(cur)).unwrap_or(&[]),
                };
                if !self.lazy_quotes {
                    if let Some(j) = bare.iter().position(|&c| c == b'"') {
                        err = Some(fail(self.num_line, col + j, ErrorKind::BareQuote));
                        break 'field;
                    }
                }
                give(bare);
                match i {
                    Some(i) => {
                        at += i + 1;
                        col += i + 1;
                        continue 'field;
                    }
                    None => break 'field,
                }
            }
            // A quoted field.
            let mut buf: Vec<u8> = Vec::new();
            at += 1;
            col += 1;
            loop {
                let cur = line.get(at..).unwrap_or(&[]);
                if let Some(i) = cur.iter().position(|&c| c == b'"') {
                    buf.extend_from_slice(cur.get(..i).unwrap_or(&[]));
                    at += i + 1;
                    col += i + 1;
                    let after = line.get(at..).unwrap_or(&[]);
                    match after.first() {
                        Some(b'"') => {
                            buf.push(b'"');
                            at += 1;
                            col += 1;
                        }
                        Some(&c) if c == self.comma => {
                            at += 1;
                            col += 1;
                            give(&buf);
                            continue 'field;
                        }
                        _ if length_nl(after) == after.len() => {
                            give(&buf);
                            break 'field;
                        }
                        _ if self.lazy_quotes => buf.push(b'"'),
                        _ => {
                            err = Some(fail(self.num_line, col - 1, ErrorKind::Quote));
                            break 'field;
                        }
                    }
                } else if !cur.is_empty() {
                    buf.extend_from_slice(cur);
                    col += cur.len();
                    self.read_line(line);
                    at = 0;
                    if !line.is_empty() {
                        pos_line += 1;
                        col = 1;
                    }
                } else {
                    // The end inside quotes.
                    if !self.lazy_quotes {
                        err = Some(fail(pos_line, col, ErrorKind::Quote));
                        break 'field;
                    }
                    give(&buf);
                    break 'field;
                }
            }
        }
        if self.fields_per_record > 0 {
            if err.is_none() && i64::try_from(found).ok() != Some(self.fields_per_record) {
                err = Some(ParseError {
                    start_line: rec_line,
                    line: rec_line,
                    column: 1,
                    kind: ErrorKind::FieldCount,
                });
            }
        } else if self.fields_per_record == 0 {
            self.fields_per_record = i64::try_from(found).unwrap_or(i64::MAX);
        }
        match err {
            Some(e) => Step::Broken(e),
            None => Step::Record,
        }
    }

    /// Every record, or the first error.
    pub fn read_all(&mut self) -> Result<Vec<Vec<String>>, ParseError> {
        let mut out = Vec::new();
        loop {
            match self.read() {
                Read::Record(r) => out.push(r),
                Read::Broken(e) => return Err(e),
                Read::End => return Ok(out),
            }
        }
    }
}

fn needs_quotes(field: &str) -> bool {
    if field.is_empty() {
        return false;
    }
    if field == "\\." {
        return true;
    }
    if field
        .bytes()
        .any(|c| matches!(c, b'\n' | b'\r' | b'"' | b','))
    {
        return true;
    }
    field.chars().next().is_some_and(char::is_whitespace)
}

/// One record, ending in \n.
pub fn write_record(out: &mut String, record: &[String]) {
    write_cells(out, record.iter().map(String::as_str));
}

/// [`write_record`] for a record whose cells are wherever they are.
pub fn write_cells<'a>(out: &mut String, record: impl Iterator<Item = &'a str>) {
    for (n, field) in record.enumerate() {
        write_cell(out, n, field);
    }
    out.push('\n');
}

/// The n-th cell of a record, for writing one as its cells come; a \n ends
/// the record.
pub fn write_cell(out: &mut String, n: usize, field: &str) {
    if n > 0 {
        out.push(',');
    }
    if !needs_quotes(field) {
        out.push_str(field);
        return;
    }
    out.push('"');
    for c in field.chars() {
        if c == '"' {
            out.push_str("\"\"");
        } else {
            out.push(c);
        }
    }
    out.push('"');
}

/// A header and rows as Go's csv.Writer writes them.
pub fn write_all(header: &[String], rows: &[Vec<String>]) -> String {
    let mut out = String::new();
    write_record(&mut out, header);
    for r in rows {
        write_record(&mut out, r);
    }
    out
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::panic)]
mod tests {
    use super::*;

    fn all(s: &str) -> Vec<Read> {
        let mut r = Reader::new(s.as_bytes());
        r.trim_leading_space = true;
        let mut out = Vec::new();
        loop {
            match r.read() {
                Read::End => return out,
                x => out.push(x),
            }
        }
    }

    fn rec(v: &[&str]) -> Read {
        Read::Record(v.iter().map(|s| (*s).to_owned()).collect())
    }

    fn broken(r: &Read) -> String {
        match r {
            Read::Broken(e) => e.to_string(),
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn reads() {
        assert_eq!(
            all("a, b,c\r\n\n\"x,\"\"y\"\"\",2\nlast"),
            vec![
                rec(&["a", "b", "c"]),
                rec(&["x,\"y\"", "2"]),
                rec(&["last"])
            ]
        );
        let r = all("a\"b,c\nok\n\"multi\nline\",z\n");
        assert_eq!(
            broken(&r[0]),
            "parse error on line 1, column 2: bare \" in non-quoted-field"
        );
        assert_eq!(&r[1..], &[rec(&["ok"]), rec(&["multi\nline", "z"])]);
        assert_eq!(all("a,\n"), vec![rec(&["a", ""])]);
        // Quotes that never close break the last record.
        let r = all("a\n\"open\n");
        assert_eq!(
            broken(&r[1]),
            "parse error on line 2, column 7: extraneous or missing \" in quoted-field"
        );
        let r = all("a\n\"x\ny\"z\n");
        assert_eq!(
            broken(&r[1]),
            "record on line 2; parse error on line 3, column 2: extraneous or missing \" in quoted-field"
        );
        let mut r = Reader::new(b"a,b\n1\n");
        r.fields_per_record = 0;
        r.read();
        assert_eq!(
            broken(&r.read()),
            "record on line 2: wrong number of fields"
        );
    }

    /// Excel and many exports put a mark before the first name, which may be
    /// in quotes.
    #[test]
    fn a_byte_order_mark_is_no_part_of_the_first_name() {
        for text in [
            "\u{feff}\"Order ID\",total\n1,2\n",
            "\u{feff}Order ID,total\n1,2\n",
            "\"\u{feff}Order ID\",total\n1,2\n",
            "\u{feff}\"\u{feff}Order ID\",total\n1,2\n",
        ] {
            let mut r = Reader::new(text.as_bytes());
            assert_eq!(r.read(), rec(&["Order ID", "total"]));
            // Where the rows start is still told from the whole table.
            assert_eq!(r.rest(), b"1,2\n");
            assert_eq!(text.len() - r.remaining(), text.len() - 4);
            assert_eq!(r.read(), rec(&["1", "2"]));
        }
        // Inside a table it is what somebody wrote.
        let mut r = Reader::within("\u{feff}a,b\n".as_bytes());
        assert_eq!(r.read(), rec(&["\u{feff}a", "b"]));
        let mut r = Reader::new("a,\u{feff}b\n\u{feff}1,2\n".as_bytes());
        assert_eq!(r.read(), rec(&["a", "\u{feff}b"]));
        assert_eq!(r.read(), rec(&["\u{feff}1", "2"]));
        assert_eq!(Reader::new("\u{feff}".as_bytes()).read(), Read::End);
    }

    /// A line of nothing but commas has as many fields as bytes.
    #[test]
    fn keeps_no_more_fields_than_asked() {
        let text = format!("a,b,c\n{}\n1,2,3\n", ",".repeat(5000));
        let mut r = Reader::new(text.as_bytes());
        assert_eq!(r.read_most(2), rec(&["a", "b"]));
        assert_eq!(r.read_most(2), rec(&["", ""]));
        assert_eq!(r.read_most(4), rec(&["1", "2", "3"]));
        assert_eq!(r.read_most(4), Read::End);

        // Told how many a record has, it keeps no more of a broken one.
        let mut r = Reader::new(text.as_bytes());
        r.fields_per_record = 0;
        assert_eq!(r.read_most(1), rec(&["a"]));
        let mut kept = Record::default();
        assert!(matches!(r.read_into(&mut kept), Step::Broken(_)));
        assert_eq!(kept.fields.len(), 3);
        assert_eq!(r.read_into(&mut kept), Step::Record);
        assert_eq!(kept.fields(), ["1", "2", "3"]);
    }

    #[test]
    fn a_line_of_commas_is_broken() {
        let widest = ",".repeat(MOST_FIELDS - 1);
        let text = format!("{widest}\n{widest},\na\n");
        let broken = "record on line 2: wrong number of fields";
        let mut r = Reader::new(text.as_bytes());
        assert!(matches!(r.read(), Read::Record(r) if r.len() == MOST_FIELDS));
        assert!(matches!(r.read(), Read::Broken(e) if e.to_string() == broken));
        assert_eq!(r.read(), rec(&["a"]));
        let mut r = Reader::new(text.as_bytes());
        let mut kept = Record::default();
        assert_eq!(r.read_into(&mut kept), Step::Record);
        assert_eq!(kept.fields().len(), MOST_FIELDS);
        assert!(matches!(r.read_into(&mut kept), Step::Broken(e) if e.to_string() == broken));
        assert_eq!(r.read_into(&mut kept), Step::Record);
        assert_eq!(kept.fields(), ["a"]);
    }

    #[test]
    fn gives_each_field_with_its_place() {
        let mut r = Reader::new(b"a,\"b,\"\"c\",\n\nd\n");
        let mut got = Vec::new();
        while r.read_each(|i, field| got.push((i, field.to_owned()))) == Step::Record {}
        let want = [(0, "a"), (1, "b,\"c"), (2, ""), (0, "d")];
        assert_eq!(got, want.map(|(i, field)| (i, field.to_owned())));
    }

    #[test]
    fn writes() {
        let s = |v: &[&str]| v.iter().map(|x| (*x).to_owned()).collect::<Vec<_>>();
        let mut out = String::new();
        write_record(&mut out, &s(&["a", "", " b", "c,d", "e\"f", "\\.", "g\nh"]));
        assert_eq!(out, "a,,\" b\",\"c,d\",\"e\"\"f\",\"\\.\",\"g\nh\"\n");
    }
}
