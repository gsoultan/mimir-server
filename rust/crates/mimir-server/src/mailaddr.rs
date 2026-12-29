// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! Email addresses as people write them, read as Go's net/mail reads them
//! (RFC 5322): `ann@example.com`, `Ann <ann@example.com>`, quoted names,
//! comments and groups of one.

use std::net::IpAddr;

/// The address in `s`, without the name and comments around it, or none
/// when `s` isn't one address: Go's `mail.ParseAddress`.
pub fn address(s: &str) -> Option<String> {
    let mut p = Parser { s };
    let mut found = p.mailboxes(true)?;
    if !p.skip_comments() || !p.s.is_empty() || found.len() != 1 {
        return None;
    }
    found.pop()
}

/// What an RFC 2047 encoded word (`=?utf-8?q?Ann?=`) says.
#[derive(PartialEq)]
enum Encoded {
    /// It isn't one: read as it is.
    Not,
    /// It is one, and says nothing.
    Empty,
    Text,
    /// It is one in letters that can't be read.
    Unknown,
}

struct Parser<'a> {
    /// What is still to be read.
    s: &'a str,
}

impl<'a> Parser<'a> {
    /// One mailbox, or with `groups` the mailboxes of a named group.
    fn mailboxes(&mut self, groups: bool) -> Option<Vec<String>> {
        self.skip_space();
        if self.s.is_empty() {
            return None;
        }
        let start = self.s;
        if let Some(spec) = self.spec() {
            self.skip_space();
            if self.s.starts_with('(') && !self.name_comment() {
                return None;
            }
            return Some(vec![spec]);
        }
        self.s = start;
        if !self.s.starts_with('<') {
            self.phrase()?;
        }
        self.skip_space();
        if groups && self.take(':') {
            return self.group();
        }
        if !self.take('<') {
            return None;
        }
        let spec = self.spec()?;
        self.take('>').then(|| vec![spec])
    }

    /// A group's mailboxes, up to its `;`.
    fn group(&mut self) -> Option<Vec<String>> {
        let mut all = Vec::new();
        self.skip_space();
        if self.take(';') {
            return self.skip_comments().then_some(all);
        }
        loop {
            all.extend(self.mailboxes(false)?);
            if !self.skip_comments() {
                return None;
            }
            if self.take(';') {
                return self.skip_comments().then_some(all);
            }
            if !self.take(',') {
                return None;
            }
        }
    }

    /// `local@domain`. What was read of one that isn't is gone.
    fn spec(&mut self) -> Option<String> {
        self.skip_space();
        let local = if self.s.starts_with('"') {
            self.quoted().filter(|q| !q.is_empty())?
        } else {
            self.dotted()?.to_owned()
        };
        if !self.take('@') {
            return None;
        }
        self.skip_space();
        let domain = if self.s.starts_with('[') {
            self.literal()?
        } else {
            self.dotted()?
        };
        Some(format!("{local}@{domain}"))
    }

    /// The name in front of `<`, whose words nobody needs: whether there is
    /// one.
    fn phrase(&mut self) -> Option<()> {
        let (mut words, mut encoded) = (false, false);
        loop {
            if words && !self.skip_comments() {
                return None;
            }
            self.skip_space();
            if self.s.is_empty() {
                return Some(());
            }
            let word = if self.s.starts_with('"') {
                self.quoted().map(|_| Encoded::Not)
            } else {
                self.atom().map(encoded_word)
            };
            match word {
                Some(Encoded::Not) => words = true,
                Some(Encoded::Text) => encoded = true,
                Some(Encoded::Empty) => {}
                // What can't be read ends a name that has begun.
                Some(Encoded::Unknown) | None => return (words || encoded).then_some(()),
            }
        }
    }

    /// A string in quotes, without them.
    fn quoted(&mut self) -> Option<String> {
        let inner = self.s.strip_prefix('"')?;
        let mut text = String::new();
        let mut escaped = false;
        for (at, c) in inner.char_indices() {
            match c {
                '"' if !escaped => {
                    self.s = inner.get(at + 1..)?;
                    return Some(text);
                }
                '\\' if !escaped => {
                    escaped = true;
                    continue;
                }
                c if visible(c) || blank(c) => text.push(c),
                _ => return None,
            }
            escaped = false;
        }
        None
    }

    /// A run of the characters addresses are made of, and dots.
    fn atom(&mut self) -> Option<&'a str> {
        let end = self.s.find(|c| !in_atom(c)).unwrap_or(self.s.len());
        let (atom, rest) = self.s.split_at_checked(end)?;
        self.s = rest;
        (!atom.is_empty()).then_some(atom)
    }

    /// An atom whose dots each stand between two other characters.
    fn dotted(&mut self) -> Option<&'a str> {
        self.atom()
            .filter(|a| !a.starts_with('.') && !a.ends_with('.') && !a.contains(".."))
    }

    /// A domain given as an IP address in square brackets, with them.
    fn literal(&mut self) -> Option<&'a str> {
        let end = self.s.find(']')? + 1;
        let (whole, rest) = self.s.split_at_checked(end)?;
        let inner = whole.strip_prefix('[')?.strip_suffix(']')?;
        let known = match inner.strip_prefix("IPv6:") {
            Some(v6) => v6.parse::<IpAddr>().is_ok(),
            None => inner.parse::<IpAddr>().is_ok_and(is_v4),
        };
        self.s = rest;
        known.then_some(whole)
    }

    /// The name given as a comment after an address: whether it reads.
    fn name_comment(&mut self) -> bool {
        self.take('(')
            && self.comment().is_some_and(|text| {
                text.split(blank)
                    .all(|word| encoded_word(word) != Encoded::Unknown)
            })
    }

    /// A comment whose `(` was read, up to its `)`; comments nest.
    fn comment(&mut self) -> Option<String> {
        let mut text = String::new();
        let mut depth = 1usize;
        let mut chars = self.s.chars();
        while depth > 0 {
            let Some(mut c) = chars.next() else { break };
            match c {
                '\\' => c = chars.next().unwrap_or(c),
                '(' => depth += 1,
                ')' => depth -= 1,
                _ => {}
            }
            if depth > 0 {
                text.push(c);
            }
        }
        self.s = chars.as_str();
        (depth == 0).then_some(text)
    }

    /// Skips spaces and comments; false when a comment doesn't end.
    fn skip_comments(&mut self) -> bool {
        self.skip_space();
        while self.take('(') {
            if self.comment().is_none() {
                return false;
            }
            self.skip_space();
        }
        true
    }

    fn skip_space(&mut self) {
        self.s = self.s.trim_start_matches(blank);
    }

    fn take(&mut self, c: char) -> bool {
        let rest = self.s.strip_prefix(c);
        self.s = rest.unwrap_or(self.s);
        rest.is_some()
    }
}

fn is_v4(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(_) => true,
        IpAddr::V6(ip) => ip.to_ipv4_mapped().is_some(),
    }
}

fn blank(c: char) -> bool {
    c == ' ' || c == '\t'
}

fn visible(c: char) -> bool {
    c.is_ascii_graphic() || !c.is_ascii()
}

fn in_atom(c: char) -> bool {
    visible(c) && !r#"()<>[]:;@\,""#.contains(c)
}

fn encoded_word(word: &str) -> Encoded {
    if word.len() < 8 || word.matches('?').count() != 4 {
        return Encoded::Not;
    }
    let inner = word
        .strip_prefix("=?")
        .and_then(|rest| rest.strip_suffix("?="));
    let mut parts = inner.unwrap_or_default().split('?');
    let (Some(letters), Some(how), Some(text)) = (parts.next(), parts.next(), parts.next()) else {
        return Encoded::Not;
    };
    let reads = match how {
        "b" | "B" => is_base64(text),
        "q" | "Q" => is_quoted_printable(text),
        _ => false,
    };
    if letters.is_empty() || !reads {
        return Encoded::Not;
    }
    let known = ["utf-8", "iso-8859-1", "us-ascii"];
    if !known.iter().any(|k| k.eq_ignore_ascii_case(letters)) {
        return Encoded::Unknown;
    }
    match text.is_empty() {
        true => Encoded::Empty,
        false => Encoded::Text,
    }
}

/// Whether Go's `base64.StdEncoding` reads `text`, which skips line ends.
fn is_base64(text: &str) -> bool {
    let text: String = text.chars().filter(|c| !matches!(c, '\r' | '\n')).collect();
    let digits = text
        .strip_suffix("==")
        .or_else(|| text.strip_suffix('='))
        .unwrap_or(&text);
    text.len().is_multiple_of(4)
        && digits
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '+' || c == '/')
}

/// Whether the letters of a "Q" encoded word are ones it may have.
fn is_quoted_printable(text: &str) -> bool {
    let mut bytes = text.bytes();
    let hex = |b: Option<u8>| b.is_some_and(|b| b.is_ascii_hexdigit());
    while let Some(b) = bytes.next() {
        let fine = match b {
            b'=' => hex(bytes.next()) && hex(bytes.next()),
            b' '..=b'~' | b'\n' | b'\r' | b'\t' => true,
            _ => false,
        };
        if !fine {
            return false;
        }
    }
    true
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::panic)]
mod tests {
    use super::*;

    /// What Go's `mail.ParseAddress` made of each of these.
    #[test]
    fn as_go_reads_them() {
        let said: Vec<(String, Option<String>)> =
            serde_json::from_str(include_str!("../testdata/mailaddr.json")).unwrap();
        assert!(said.len() > 80);
        for (typed, want) in said {
            assert_eq!(address(&typed), want, "{typed:?}");
        }
    }

    #[test]
    fn anything_is_read_without_a_panic() {
        let bits = [
            "\"",
            "\\",
            "(",
            ")",
            "<",
            ">",
            "[",
            "]",
            ":",
            ";",
            "@",
            ",",
            ".",
            " ",
            "a",
            "é",
            "=?utf-8?q?",
            "?=",
            "IPv6:",
            "\n",
        ];
        for a in bits {
            for b in bits {
                for c in bits {
                    for d in bits {
                        let typed = format!("{a}{b}{c}{d}");
                        if let Some(found) = address(&typed) {
                            assert!(found.contains('@'), "{typed:?}");
                        }
                    }
                }
            }
        }
    }
}
