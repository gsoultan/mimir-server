// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! Tables written as Go's encoding/csv writes them.

use std::io::Write;

/// Go's `encoding/csv` Writer, with its default comma and "\n" endings.
#[derive(Default)]
pub(crate) struct Csv {
    out: Vec<u8>,
    /// Whether the row being written has a cell yet.
    begun: bool,
}

impl Csv {
    /// A whole row.
    pub fn write<S: AsRef<str>>(&mut self, record: &[S]) {
        for field in record {
            self.cell(field.as_ref());
        }
        self.end();
    }

    /// The next cell of the row.
    pub fn cell(&mut self, field: &str) {
        self.comma();
        if !needs_quotes(field) {
            self.out.extend_from_slice(field.as_bytes());
            return;
        }
        self.out.push(b'"');
        for &c in field.as_bytes() {
            if c == b'"' {
                self.out.push(b'"');
            }
            self.out.push(c);
        }
        self.out.push(b'"');
    }

    /// The next cell, a number as Go's `num` writes it: to cents.
    pub fn number(&mut self, v: f64) {
        self.comma();
        write_cents(&mut self.out, v);
    }

    /// The end of the row.
    pub fn end(&mut self) {
        self.out.push(b'\n');
        self.begun = false;
    }

    /// Adds the bytes of `row`, cells already written by another table,
    /// before the cells to come.
    pub fn copy(&mut self, row: &[u8]) {
        self.comma();
        self.out.extend_from_slice(row);
    }

    /// The bytes written from `at` on.
    pub fn since(&self, at: usize) -> &[u8] {
        self.out.get(at..).unwrap_or_default()
    }

    pub fn len(&self) -> usize {
        self.out.len()
    }

    pub fn into_bytes(self) -> Vec<u8> {
        self.out
    }

    fn comma(&mut self) {
        if self.begun {
            self.out.push(b',');
        }
        self.begun = true;
    }
}

/// Go's `strconv.FormatFloat(math.Round(v*100)/100, 'f', -1, 64)`.
fn write_cents(out: &mut Vec<u8>, v: f64) {
    let r = (v * 100.0).round() / 100.0;
    if r.is_infinite() {
        out.extend_from_slice(if r > 0.0 { b"+Inf" } else { b"-Inf" });
        return;
    }
    // Writing to memory doesn't fail.
    let _ = write!(out, "{r}");
}

/// A number as text, to cents: internal/forecast's `num`.
pub(crate) fn cents(v: f64) -> String {
    let mut out = Vec::new();
    write_cents(&mut out, v);
    String::from_utf8(out).unwrap_or_default()
}

/// Go's `fieldNeedsQuotes`.
fn needs_quotes(field: &str) -> bool {
    if field.is_empty() {
        return false;
    }
    if field == r"\." {
        return true;
    }
    if field
        .bytes()
        .any(|c| matches!(c, b'\n' | b'\r' | b'"' | b','))
    {
        return true;
    }
    field.chars().next().is_some_and(go_space)
}

/// Go's `unicode.IsSpace`.
fn go_space(c: char) -> bool {
    matches!(
        c,
        '\t' | '\n' | '\u{b}' | '\u{c}' | '\r' | ' ' | '\u{85}' | '\u{a0}'
    ) || (c > '\u{ff}' && c.is_whitespace())
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::panic)]
mod tests {
    use super::*;

    #[test]
    fn writes_csv_as_go_does() {
        let mut c = Csv::default();
        c.write(&["a", "", "b,c", "say \"hi\"", " lead", r"\.", "x\ny"]);
        assert_eq!(
            String::from_utf8(c.into_bytes()).unwrap(),
            "a,,\"b,c\",\"say \"\"hi\"\"\",\" lead\",\"\\.\",\"x\ny\"\n"
        );
        assert_eq!(cents(1.005), "1");
        assert_eq!(cents(-0.001), "-0");
        assert_eq!(cents(2.5e15), "2500000000000000");
        assert_eq!(cents(f64::INFINITY), "+Inf");
    }
}
