// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! CSV read as Go's encoding/csv reads it, with a comma between fields and
//! any number of fields a record: empty lines skipped, \r\n read as \n,
//! quotes doubled inside quoted fields, and a broken record an error that
//! the next read carries on after.

/// Go's `csv.Reader` with `Comma` ',' and `FieldsPerRecord` -1.
pub struct Reader<'a> {
    rest: &'a [u8],
    /// Go's `TrimLeadingSpace`.
    pub trim_leading_space: bool,
    /// Go's `LazyQuotes`.
    pub lazy_quotes: bool,
}

/// What one read gives: a record, a broken one, or the end.
#[derive(Debug, PartialEq)]
pub enum Read {
    Record(Vec<String>),
    Broken,
    End,
}

fn length_nl(b: &[u8]) -> usize {
    usize::from(b.last() == Some(&b'\n'))
}

fn is_space(c: char) -> bool {
    c.is_whitespace()
}

impl<'a> Reader<'a> {
    pub fn new(b: &'a [u8]) -> Reader<'a> {
        Reader {
            rest: b,
            trim_leading_space: false,
            lazy_quotes: false,
        }
    }

    /// How many bytes are still to read: the input's length less this is
    /// Go's `InputOffset`.
    pub fn remaining(&self) -> usize {
        self.rest.len()
    }

    /// Go's `readLine`: the next line with its \n, \r\n read as \n, and a
    /// \r before the end dropped. None at the end.
    fn read_line(&mut self) -> Option<Vec<u8>> {
        if self.rest.is_empty() {
            return None;
        }
        let (line, rest) = match self.rest.iter().position(|&c| c == b'\n') {
            Some(i) => self.rest.split_at(i + 1),
            None => (self.rest, &[][..]),
        };
        self.rest = rest;
        let mut line = line.to_vec();
        let n = line.len();
        if n >= 2 && line[n - 2] == b'\r' && line[n - 1] == b'\n' {
            line.truncate(n - 2);
            line.push(b'\n');
        } else if rest.is_empty() && line.last() == Some(&b'\r') {
            line.pop();
        }
        Some(line)
    }

    fn trim_start(&self, line: &[u8]) -> usize {
        if !self.trim_leading_space {
            return 0;
        }
        let s = String::from_utf8_lossy(line);
        // Map back to bytes: count the bytes of the leading space runes.
        let mut i = 0;
        for c in s.chars() {
            if !is_space(c) {
                return i;
            }
            i += c.len_utf8();
        }
        line.len()
    }

    /// Go's `Read`.
    pub fn read(&mut self) -> Read {
        // Empty lines are skipped.
        let mut line = loop {
            match self.read_line() {
                None => return Read::End,
                Some(l) if l.len() == length_nl(&l) => continue,
                Some(l) => break l,
            }
        };
        let mut fields: Vec<String> = Vec::new();
        let mut pos = 0usize;
        'field: loop {
            pos += self.trim_start(&line[pos..]);
            let cur = &line[pos..];
            if cur.first() != Some(&b'"') {
                // A field without quotes.
                let i = cur.iter().position(|&c| c == b',');
                let field = match i {
                    Some(i) => &cur[..i],
                    None => &cur[..cur.len() - length_nl(cur)],
                };
                if !self.lazy_quotes && field.contains(&b'"') {
                    return Read::Broken;
                }
                fields.push(String::from_utf8_lossy(field).into_owned());
                match i {
                    Some(i) => {
                        pos += i + 1;
                        continue 'field;
                    }
                    None => break 'field,
                }
            }
            // A quoted field.
            let mut buf: Vec<u8> = Vec::new();
            pos += 1;
            loop {
                let cur = &line[pos..];
                if let Some(i) = cur.iter().position(|&c| c == b'"') {
                    buf.extend_from_slice(&cur[..i]);
                    pos += i + 1;
                    let after = &line[pos..];
                    match after.first() {
                        Some(b'"') => {
                            buf.push(b'"');
                            pos += 1;
                        }
                        Some(b',') => {
                            pos += 1;
                            fields.push(String::from_utf8_lossy(&buf).into_owned());
                            continue 'field;
                        }
                        _ if length_nl(after) == after.len() => {
                            fields.push(String::from_utf8_lossy(&buf).into_owned());
                            break 'field;
                        }
                        _ if self.lazy_quotes => buf.push(b'"'),
                        _ => return Read::Broken,
                    }
                } else if !cur.is_empty() {
                    buf.extend_from_slice(cur);
                    match self.read_line() {
                        Some(l) => {
                            line = l;
                            pos = 0;
                        }
                        None if self.lazy_quotes => {
                            // The end inside quotes: what came is the field.
                            fields.push(String::from_utf8_lossy(&buf).into_owned());
                            break 'field;
                        }
                        // Go's ErrQuote: the quotes never closed.
                        None => return Read::Broken,
                    }
                } else if self.lazy_quotes {
                    fields.push(String::from_utf8_lossy(&buf).into_owned());
                    break 'field;
                } else {
                    return Read::Broken;
                }
            }
        }
        Read::Record(fields)
    }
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
        assert_eq!(
            all("a\"b,c\nok\n\"multi\nline\",z\n"),
            vec![Read::Broken, rec(&["ok"]), rec(&["multi\nline", "z"])]
        );
        assert_eq!(all("a,\n"), vec![rec(&["a", ""])]);
        // Quotes that never close break the last record.
        assert_eq!(all("a\n\"open\n"), vec![rec(&["a"]), Read::Broken]);
        assert_eq!(all("a\n\"open"), vec![rec(&["a"]), Read::Broken]);
    }
}
