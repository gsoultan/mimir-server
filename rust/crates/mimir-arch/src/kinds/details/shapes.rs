// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! How a stretch of text is written, as a shape: letters and digits stand
//! for runs of their kind, and any other character for itself.

use mimir_data::schema::word_char;

/// What a character is written as: runs of the same mark are written once
/// when it stands for a kind of character.
fn write(v: &str, mark: impl Fn(char) -> Option<char>, out: &mut String) {
    let mut last = None;
    for c in v.trim().chars() {
        let kind = mark(c).or(c.is_whitespace().then_some(' '));
        if kind.is_some() && kind == last {
            continue;
        }
        out.push(kind.unwrap_or(c));
        last = kind;
    }
}

/// Writes how v is written to out: A for capitals, a for other letters, 9
/// for digits, a space for spaces.
pub fn exact(v: &str, out: &mut String) {
    let mark = |c: char| match c {
        _ if !word_char(c) => None,
        _ if c.is_numeric() => Some('9'),
        _ if c.is_uppercase() => Some('A'),
        _ => Some('a'),
    };
    write(v, mark, out);
}

/// How v is written with w for each run of letters and digits, so that
/// buyer7@mail.com and sam@mail.com are both w@w.w.
pub fn loose(v: &str) -> String {
    let mut out = String::with_capacity(v.len());
    write(v, |c| word_char(c).then_some('w'), &mut out);
    out
}

/// One mark of a shape, as it is looked for.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Mark {
    /// One or more letters or numbers; of capitals; of other letters; of
    /// digits; of spaces and tabs.
    Word,
    Capitals,
    Letters,
    Digits,
    Spaces,
    /// This very character, once.
    One(char),
}

impl Mark {
    fn of(c: char) -> Mark {
        match c {
            'w' => Mark::Word,
            'A' => Mark::Capitals,
            'a' => Mark::Letters,
            '9' => Mark::Digits,
            ' ' => Mark::Spaces,
            _ => Mark::One(c),
        }
    }

    fn fits(self, c: char) -> bool {
        // A capital and a small letter in one, as ǅ, is neither.
        let titled = || !c.to_lowercase().eq([c]) && !c.to_uppercase().eq([c]);
        match self {
            // Numbers such as ½ too, which a word itself has none of.
            Mark::Word => word_char(c) || c.is_numeric(),
            Mark::Capitals => c.is_uppercase() && word_char(c),
            Mark::Letters => word_char(c) && !c.is_numeric() && !c.is_uppercase() && !titled(),
            Mark::Digits => c.is_numeric() && word_char(c),
            Mark::Spaces => c == ' ' || c == '\t',
            Mark::One(one) => c == one,
        }
    }

    fn repeats(self) -> bool {
        !matches!(self, Mark::One(_))
    }
}

/// Finds stretches of a shape.
#[derive(Clone, Debug)]
pub struct Pattern(Vec<Mark>);

impl Pattern {
    pub fn of(shape: &str) -> Pattern {
        Pattern(shape.chars().map(Mark::of).collect())
    }

    /// Where the stretch of this shape that starts text ends, each run in
    /// it as long as can be, the first ones first; None when there is
    /// none.
    pub fn end(&self, text: &str) -> Option<usize> {
        // The ways left to try, the best last: how many marks have been
        // begun, and up to where text fits them.
        let mut ways = vec![(0, 0)];
        // The places where two ways parted. None is worth coming to twice,
        // so the work is bounded by the marks times the text.
        let mut parted = Seen::default();
        while let Some((mut begun, mut at)) = ways.pop() {
            loop {
                if begun == self.0.len() && begun == 0 {
                    return None;
                }
                let next = text.get(at..).and_then(|rest| rest.chars().next());
                let fits = |m: Option<&Mark>| {
                    let m = m.filter(|m| next.is_some_and(|c| m.fits(c)));
                    m.is_some()
                };
                let own = begun.checked_sub(1).and_then(|i| self.0.get(i));
                let more = fits(own.filter(|m| m.repeats()));
                let after = fits(self.0.get(begun));
                let after_at = at + next.map_or(0, char::len_utf8);
                match (more, after) {
                    (true, true) => {
                        if !parted.first(begun, at, self.0.len(), text.len()) {
                            break;
                        }
                        ways.push((begun + 1, after_at));
                    }
                    (true, false) => {}
                    (false, true) => begun += 1,
                    (false, false) if begun == self.0.len() => return Some(at),
                    (false, false) => break,
                }
                at = after_at;
            }
        }
        None
    }
}

/// Pairs of a mark and a place in a text already come to, a bit each; no
/// memory until there is one.
#[derive(Default)]
struct Seen(Vec<u64>);

impl Seen {
    /// Notes the pair, and whether this is the first time.
    fn first(&mut self, mark: usize, at: usize, marks: usize, len: usize) -> bool {
        if self.0.is_empty() {
            self.0.resize((marks + 1) * (len + 1) / 64 + 1, 0);
        }
        let bit = mark * (len + 1) + at;
        let Some(word) = self.0.get_mut(bit / 64) else {
            return false;
        };
        let mask = 1u64 << (bit % 64);
        let first = *word & mask == 0;
        *word |= mask;
        first
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn writes_a_shape() {
        let of = |v: &str| {
            let mut out = String::new();
            exact(v, &mut out);
            (out, loose(v))
        };
        assert_eq!(of("INV-20391"), ("A-9".into(), "w-w".into()));
        assert_eq!(of(" Rp  918.500 "), ("Aa 9.9".into(), "w w.w".into()));
        assert_eq!(of("sam7@mail.com"), ("a9@a.a".into(), "w@w.w".into()));
        assert_eq!(of("--É½ b"), ("--A½ a".into(), "--w½ w".into()));
    }

    #[test]
    fn finds_the_longest_runs() {
        let end = |shape: &str, text: &str| Pattern::of(shape).end(text);
        assert_eq!(end("w-w", "INV-20391, thanks"), Some(9));
        assert_eq!(end("w@w.w", "sam@mail.co.id"), Some(11));
        assert_eq!(end("w w.w", "Rp \t918.500 now"), Some(11));
        assert_eq!(end("w-w", "INV 20391"), None);
        assert_eq!(end("A9", "SO455339"), Some(8));
        assert_eq!(end("$w", "$40"), Some(3));
        assert_eq!(end("", "x"), None);
        assert_eq!(end("w", ""), None);
        // A run gives back what the rest needs.
        assert_eq!(end("w½", "2½"), Some(3));
        assert_eq!(end("w9", "ab123"), Some(5));
        assert_eq!(end("w99", "1234a"), Some(4));
        assert_eq!(end("w-w", "a-"), None);
    }

    #[test]
    fn a_strange_shape_takes_no_forever() {
        let shape = "w".repeat(60) + "!";
        assert_eq!(Pattern::of(&shape).end(&"a".repeat(3000)), None);
    }
}
