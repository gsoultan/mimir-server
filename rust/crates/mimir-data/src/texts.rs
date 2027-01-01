// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! What to look for in texts people teach models with: the same text written a
//! little differently, and private details such as phone numbers, which a model
//! could tell anyone once it has learned them.

/// What a word may have at its ends that says nothing: sentence marks and
/// quotes, but not the signs of a sum or a name such as C#.
const MARKS: &[char] = &[
    '.', ',', ';', ':', '!', '?', '"', '\'', '(', ')', '[', ']', '…', '“', '”', '‘', '’', '«', '»',
    '¿', '¡', '。', '，', '、', '！', '？', '；', '：', '「', '」',
];

/// A text as it is told apart from others: its words in lower case with one
/// space between them, without the marks at their ends. Empty for a text that
/// has nothing but marks.
pub fn key(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for word in text.split_whitespace() {
        let word = word.trim_matches(MARKS);
        if word.is_empty() {
            continue;
        }
        if !out.is_empty() {
            out.push(' ');
        }
        for c in word.chars() {
            match c {
                '’' => out.push('\''),
                c => out.extend(c.to_lowercase()),
            }
        }
    }
    out
}

/// How many words a text has. Chinese and Japanese put no spaces between
/// theirs, so there each letter is one.
pub fn words(text: &str) -> usize {
    let of = |word: &str| {
        let alone = word
            .chars()
            .filter(|c| ('\u{3040}'..='\u{9fff}').contains(c));
        match alone.count() {
            0 => usize::from(word.contains(char::is_alphanumeric)),
            n => n,
        }
    };
    text.split_whitespace().map(of).sum()
}

/// A kind of private detail.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Private {
    Email,
    Phone,
    /// The number of a payment card.
    Card,
    /// An Indonesian identity number (NIK).
    Id,
}

impl Private {
    pub const ALL: [Private; 4] = [Private::Email, Private::Phone, Private::Card, Private::Id];

    /// Its name, as it is written in place of one.
    pub fn name(self) -> &'static str {
        match self {
            Private::Email => "email",
            Private::Phone => "phone",
            Private::Card => "card",
            Private::Id => "id",
        }
    }
}

/// The private details in a text, in order: where each is, and what it is.
pub fn private(text: &str) -> Vec<(std::ops::Range<usize>, Private)> {
    let b = text.as_bytes();
    let mut found = Vec::new();
    let (mut at, mut free) = (0, 0);
    while let Some(&c) = b.get(at) {
        let next = match c {
            b'@' => email(b, free, at).map(|r| (r, Private::Email)),
            b'0'..=b'9' | b'+' | b'(' if starts(text, at) => number(b, at),
            _ => None,
        };
        at = match next {
            Some((range, what)) => {
                free = range.end;
                found.push((range, what));
                free
            }
            // The rest of a number that is none of them isn't one either.
            None if c.is_ascii_digit() => at + digits(b, at),
            None => at + 1,
        };
    }
    found
}

/// A text with what was found in it hidden: `[phone]` in place of a phone
/// number.
pub fn hide(text: &str, found: &[(std::ops::Range<usize>, Private)]) -> String {
    let mut out = String::with_capacity(text.len());
    let mut from = 0;
    for (at, what) in found {
        out.push_str(text.get(from..at.start).unwrap_or_default());
        out.push('[');
        out.push_str(what.name());
        out.push(']');
        from = at.end;
    }
    out.push_str(text.get(from..).unwrap_or_default());
    out
}

/// How many digits there are from a place on.
fn digits(b: &[u8], at: usize) -> usize {
    let rest = b.get(at..).unwrap_or_default();
    rest.iter().take_while(|c| c.is_ascii_digit()).count()
}

/// Whether a number of its own can start at a place: not inside a word, a
/// longer number or a code such as INV-0812.
fn starts(text: &str, at: usize) -> bool {
    let before = text.get(..at).and_then(|t| t.chars().next_back());
    before.is_none_or(|c| !c.is_alphanumeric() && !"-_./,#@+=&%$€£\\".contains(c))
}

/// The email address around the @ at a place, which starts at `free` or later.
fn email(b: &[u8], free: usize, at: usize) -> Option<std::ops::Range<usize>> {
    let name = |c: &&u8| c.is_ascii_alphanumeric() || b"._%+-".contains(c);
    let before = b.get(free..at)?.iter().rev().take_while(name).count();
    let mut start = at - before;
    while b.get(start).is_some_and(|c| b"._%+-".contains(c)) && start < at {
        start += 1;
    }
    let host = |c: &&u8| c.is_ascii_alphanumeric() || b".-".contains(c);
    let mut end = at + 1 + b.get(at + 1..)?.iter().take_while(host).count();
    while end > at + 1 && b.get(end - 1).is_some_and(|c| b".-".contains(c)) {
        end -= 1;
    }
    let host = b.get(at + 1..end)?;
    let dot = host.iter().rposition(|&c| c == b'.')?;
    let (site, last) = (host.get(..dot)?, host.get(dot + 1..)?);
    // Addresses that are nobody's, for examples such as this one.
    let site = site.rsplit(|&c| c == b'.').next().unwrap_or(site);
    let nobody = [&b"test"[..], b"example", b"invalid"].contains(&last)
        || site == b"example" && [&b"com"[..], b"org", b"net"].contains(&last);
    let is = start < at
        && !nobody
        && !site.is_empty()
        && last.len() >= 2
        && last.iter().all(u8::is_ascii_alphabetic);
    is.then_some(start..end)
}

/// The most groups of digits a number is written in.
const GROUPS: usize = 8;

/// A number as it is written: its digits, in groups with something between.
#[derive(Default)]
struct Written {
    plus: bool,
    /// Whether its first group is in brackets.
    brackets: bool,
    digits: Vec<u8>,
    /// How many digits each group has, where it ends in the text, and what
    /// comes before it.
    groups: Vec<(usize, usize, u8)>,
}

/// The private number that starts at a place, the longest there is.
fn number(b: &[u8], at: usize) -> Option<(std::ops::Range<usize>, Private)> {
    let mut w = Written::default();
    let mut i = at;
    if b.get(i) == Some(&b'+') {
        w.plus = true;
        i += 1;
    }
    if b.get(i) == Some(&b'(') {
        w.brackets = true;
        i += 1;
    }
    let mut between = 0;
    while w.groups.len() < GROUPS {
        let n = digits(b, i);
        if n == 0 {
            break;
        }
        w.digits.extend(b.get(i..i + n)?);
        i += n;
        w.groups.push((n, i, between));
        // A bracket may close or open beside what is between two groups.
        let skip = |i: &mut usize, c: u8| {
            if b.get(*i) == Some(&c) {
                *i += 1;
            }
        };
        skip(&mut i, b')');
        between = match b.get(i) {
            Some(&c) if b" -.".contains(&c) => {
                i += 1;
                c
            }
            _ => 0,
        };
        skip(&mut i, b'(');
    }
    while let Some(&(_, end, _)) = w.groups.last() {
        // It isn't the start of a longer number, word or code.
        let next = b.get(end);
        let ends = next.is_none_or(|c| !c.is_ascii_alphanumeric() && !b"_%@".contains(c));
        if let Some(what) = w.what().filter(|_| ends) {
            let bracket = || b.get(at..end)?.iter().position(|&c| c == b'(');
            let whole = b.get(at..end).is_some_and(|n| n.contains(&b')'));
            // One that closes after the number, or never, isn't part of it.
            let skip = bracket().filter(|_| w.brackets && !whole);
            return Some((at + skip.map_or(0, |n| n + 1)..end, what));
        }
        let (n, ..) = w.groups.pop()?;
        w.digits.truncate(w.digits.len() - n);
    }
    None
}

impl Written {
    fn what(&self) -> Option<Private> {
        if self.is_card() {
            Some(Private::Card)
        } else if self.is_id() {
            Some(Private::Id)
        } else if self.is_phone() {
            Some(Private::Phone)
        } else if !self.plus && self.sizes() == [4, 4, 4, 4] {
            // A card with a digit wrong: nothing else is written like that.
            Some(Private::Card)
        } else {
            None
        }
    }

    /// The number two of its digits make, from a place on.
    fn two(&self, at: usize) -> u8 {
        let digit = |i| self.digits.get(i).map_or(0, |d| d - b'0');
        digit(at) * 10 + digit(at + 1)
    }

    fn sizes(&self) -> Vec<usize> {
        self.groups.iter().map(|&(n, ..)| n).collect()
    }

    /// Whether the same is between all its groups, or one of these.
    fn between(&self, any: &[u8]) -> bool {
        let mut all = self.groups.iter().skip(1).map(|&(.., c)| c);
        let first = all.clone().next();
        all.clone().all(|c| Some(c) == first) || all.all(|c| any.contains(&c))
    }

    /// 13 to 19 digits, in one piece or in fours, whose last one checks the
    /// others.
    fn is_card(&self) -> bool {
        let sizes = self.sizes();
        let grouped = matches!(sizes.as_slice(), [_] | [4, 4, 4, 4] | [4, 6, 5]);
        let first = self.digits.first();
        let sum: u32 = self
            .digits
            .iter()
            .rev()
            .enumerate()
            .map(|(i, d)| {
                let d = u32::from(d - b'0') * if i % 2 == 1 { 2 } else { 1 };
                d / 10 + d % 10
            })
            .sum();
        !self.plus
            && grouped
            && (13..=19).contains(&self.digits.len())
            && first.is_some_and(|d| (b'3'..=b'6').contains(d))
            && sum % 10 == 0
    }

    /// 16 digits: a province, a place in it, a day of birth (40 later for
    /// women), month and year, and a count.
    fn is_id(&self) -> bool {
        let (day, month) = (self.two(6), self.two(8));
        !self.plus
            && self.digits.len() == 16
            && matches!(self.sizes().as_slice(), [16] | [4, 4, 4, 4] | [6, 6, 4])
            && (11..=97).contains(&self.two(0))
            && (matches!(day, 1..=31 | 41..=71))
            && (1..=12).contains(&month)
    }

    fn is_phone(&self) -> bool {
        let sizes = self.sizes();
        let n = self.digits.len();
        let second = self.digits.get(1).copied().unwrap_or(b'0');
        match self.digits.first() {
            // +62 812-3456-7890
            Some(b'1'..=b'9') if self.plus => (8..=15).contains(&n) && sizes.len() <= 6,
            // 0812-3456-7890, (021) 555 1234, 081234567890
            Some(b'0') if second != b'0' => match sizes.as_slice() {
                [_] => (10..=13).contains(&n),
                // 01-02-2024 1530 is a time.
                [2, 2, 4, ..] => false,
                _ => {
                    (9..=13).contains(&n)
                        && sizes.iter().all(|n| (2..=5).contains(n))
                        && self.between(b" -")
                }
            },
            // 6281234567890
            Some(b'6') if sizes.len() == 1 => {
                self.digits.starts_with(b"628") && (11..=14).contains(&n)
            }
            // (555) 123-4567, 555-123-4567, 1-800-555-0199
            Some(b'1'..=b'9') => {
                let dashed = |from: usize| {
                    let mut rest = self.groups.iter().skip(from);
                    rest.all(|&(.., c)| c == b'-' || c == b'.')
                };
                match sizes.as_slice() {
                    [3, 3, 4] => dashed(if self.brackets { 2 } else { 1 }),
                    [1, 3, 3, 4] => self.digits.first() == Some(&b'1') && dashed(1),
                    _ => false,
                }
            }
            _ => false,
        }
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    #[test]
    fn a_text_is_the_same_however_it_is_written() {
        assert_eq!(key("  Where's my ORDER?! "), "where's my order");
        assert_eq!(key("where’s  “my order”…"), "where's my order");
        assert_eq!(key("... - !"), "-");
        assert_eq!(key(" …?! "), "");
        // What changes the meaning stays.
        for (a, b) in [("2+3?", "2-3?"), ("-5", "5"), ("C", "C#"), ("1.5", "15")] {
            assert_ne!(key(a), key(b));
        }
        assert_eq!(words("Hello - there, 2 of them ..."), 5);
        assert_eq!(words("你好，世界"), 4);
    }

    #[test]
    fn private_details_are_hidden() {
        for (text, hid) in [
            ("Write to ana.b+x@mail.toko.co.id.", "Write to [email]."),
            ("<joe_1@site.org>,sue@site.org", "<[email]>,[email]"),
            ("Call 0812-3456-7890 now", "Call [phone] now"),
            ("WA 081234567890/6281234567890", "WA [phone]/6281234567890"),
            (
                "+62 812 3456 7890 or (021) 555-1234.",
                "[phone] or [phone].",
            ),
            ("+1 (415) 555-0132, 415-555-0132", "[phone], [phone]"),
            ("(415) 555-0132 or 1-800-555-0199!", "[phone] or [phone]!"),
            ("0812 3456 7890 2 times", "[phone] 2 times"),
            ("call 2 0812 3456 7890", "call 2 [phone]"),
            (
                "card 4111 1111 1111 1111 exp 12/27",
                "card [card] exp 12/27",
            ),
            ("5500005555555559", "[card]"),
            ("on 9811 0680 7227 1736.", "on [card]."),
            (
                "(0812-3456-7890) (or 0812-3456-7891",
                "([phone]) (or [phone]",
            ),
            ("(0812-3456-7890 or", "([phone] or"),
            ("NIK 3174015201900001", "NIK [id]"),
            (
                "é0812-3456-7890 é 0812-3456-7890é",
                "é0812-3456-7890 é [phone]é",
            ),
        ] {
            assert_eq!(hide(text, &private(text)), hid, "{text}");
        }
        assert_eq!(private("a@b.co 0812-3456-7890").len(), 2);
        assert_eq!(
            private("x a@b.co"),
            [(2..8, Private::Email)],
            "where it is in the text"
        );
    }

    #[test]
    fn other_numbers_stay() {
        for text in [
            "It costs Rp 1.250.000 or $1,234,567.89",
            "on 01-02-2024 1530, 2024-01-02 08:30 or 01/02/2024",
            "order 20240102123456, INV-081234567890, #0812345678",
            "pi is 3.14159265358979 and 0.8123456789",
            "192.168.100.200:8080 and 10.0.0.1",
            "ISBN 978-3-16-148410-0",
            "00123456789 and 100 200 3000",
            "user@localhost, @name, a@b, me @ home.com",
            "ana@example.com, a@mail.example.org and b@shop.test",
            "model X0812345678 and 0812345678kg",
            "1234567890123456",
            "99% of 1000000000 in 2026",
            "",
        ] {
            assert_eq!(private(text), [], "{text}");
        }
    }
}
