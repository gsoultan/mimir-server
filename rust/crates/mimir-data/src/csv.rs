// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! CSV read and written as Go's encoding/csv reads and writes it, with a
//! comma between fields: empty lines skipped, \r\n read as \n, quotes
//! doubled inside quoted fields, and a broken record an error, worded as
//! Go words it, that the next read carries on after.

use std::fmt;

/// What broke a record: Go's `csv.ParseError`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ParseError {
    pub start_line: usize,
    pub line: usize,
    pub column: usize,
    pub kind: ErrorKind,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ErrorKind {
    /// Go's `ErrBareQuote`.
    BareQuote,
    /// Go's `ErrQuote`.
    Quote,
    /// Go's `ErrFieldCount`.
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
    /// Go's `TrimLeadingSpace`.
    pub trim_leading_space: bool,
    /// Go's `LazyQuotes`.
    pub lazy_quotes: bool,
    /// Go's `FieldsPerRecord`: 0 takes the first record's count, a
    /// negative number any count.
    pub fields_per_record: i64,
    /// Go's `Comma`: the byte between fields.
    pub comma: u8,
    num_line: usize,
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

    /// Adds a field: b as text, with what isn't UTF-8 replaced.
    fn push(&mut self, b: &[u8]) {
        let value = String::from_utf8_lossy(b);
        match self.fields.get_mut(self.len) {
            Some(field) => {
                field.clear();
                field.push_str(&value);
            }
            None => self.fields.push(value.into_owned()),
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
    pub fn new(b: &'a [u8]) -> Reader<'a> {
        Reader {
            rest: b,
            trim_leading_space: false,
            lazy_quotes: false,
            fields_per_record: -1,
            comma: b',',
            num_line: 0,
            line: Vec::new(),
        }
    }

    /// How many bytes are still to read: the input's length less this is
    /// Go's `InputOffset`.
    pub fn remaining(&self) -> usize {
        self.rest.len()
    }

    /// Go's `readLine`: the next line with its \n, \r\n read as \n, and a
    /// \r before the end dropped; empty at the end.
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

    /// Go's `Read`.
    pub fn read(&mut self) -> Read {
        let mut rec = Record::default();
        match self.read_into(&mut rec) {
            Step::Record => Read::Record(rec.fields),
            Step::Broken(e) => Read::Broken(e),
            Step::End => Read::End,
        }
    }

    /// Go's `Read`, into a record whose memory is used again.
    pub fn read_into(&mut self, rec: &mut Record) -> Step {
        let mut line = std::mem::take(&mut self.line);
        let step = self.read_record(rec, &mut line);
        self.line = line;
        step
    }

    fn read_record(&mut self, fields: &mut Record, line: &mut Vec<u8>) -> Step {
        fields.clear();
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
                let field = match i {
                    Some(i) => cur.get(..i).unwrap_or(&[]),
                    None => cur.get(..cur.len() - length_nl(cur)).unwrap_or(&[]),
                };
                if !self.lazy_quotes {
                    if let Some(j) = field.iter().position(|&c| c == b'"') {
                        err = Some(fail(self.num_line, col + j, ErrorKind::BareQuote));
                        break 'field;
                    }
                }
                fields.push(field);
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
                            fields.push(&buf);
                            continue 'field;
                        }
                        _ if length_nl(after) == after.len() => {
                            fields.push(&buf);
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
                    fields.push(&buf);
                    break 'field;
                }
            }
        }
        if self.fields_per_record > 0 {
            if err.is_none() && i64::try_from(fields.len).ok() != Some(self.fields_per_record) {
                err = Some(ParseError {
                    start_line: rec_line,
                    line: rec_line,
                    column: 1,
                    kind: ErrorKind::FieldCount,
                });
            }
        } else if self.fields_per_record == 0 {
            self.fields_per_record = i64::try_from(fields.len).unwrap_or(i64::MAX);
        }
        match err {
            Some(e) => Step::Broken(e),
            None => Step::Record,
        }
    }

    /// Go's `ReadAll`: every record, or the first error.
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

/// Go's `fieldNeedsQuotes`.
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

/// Go's `csv.Writer.Write`: one record, ending in \n.
pub fn write_record(out: &mut String, record: &[String]) {
    write_cells(out, record.iter().map(String::as_str));
}

/// [`write_record`] for a record whose cells are wherever they are.
pub fn write_cells<'a>(out: &mut String, record: impl Iterator<Item = &'a str>) {
    for (n, field) in record.enumerate() {
        if n > 0 {
            out.push(',');
        }
        if !needs_quotes(field) {
            out.push_str(field);
            continue;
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
    out.push('\n');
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
    fn reads_as_go_reads() {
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

    #[test]
    fn writes_as_go_writes() {
        let s = |v: &[&str]| v.iter().map(|x| (*x).to_owned()).collect::<Vec<_>>();
        let mut out = String::new();
        write_record(&mut out, &s(&["a", "", " b", "c,d", "e\"f", "\\.", "g\nh"]));
        assert_eq!(out, "a,,\" b\",\"c,d\",\"e\"\"f\",\"\\.\",\"g\nh\"\n");
    }
}
