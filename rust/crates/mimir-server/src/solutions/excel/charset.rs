// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! Text in other encodings read as UTF-8: every encoding the web names
//! (the WHATWG list), which is what Go's `charset.NewReaderLabel` reads
//! and so what a workbook's part may declare. A character that doesn't
//! exist in its encoding reads as U+FFFD, as there.
//!
//! The tables are `charsets.gz`, a line for each: `=label<TAB>encoding`,
//! and `encoding<TAB>characters` in the order the encoding numbers them,
//! NUL where it has none. They are unpacked when a file first needs them.

use std::collections::HashMap;
use std::io::Read;
use std::sync::LazyLock;

struct Tables {
    /// The encoding each label names.
    labels: HashMap<String, String>,
    chars: HashMap<String, Vec<char>>,
}

static TABLES: LazyLock<Tables> = LazyLock::new(|| {
    let mut text = String::new();
    let packed: &[u8] = include_bytes!("charsets.gz");
    // The file is built in; if it didn't unpack, no encoding is known.
    if flate2::read::GzDecoder::new(packed)
        .read_to_string(&mut text)
        .is_err()
    {
        text.clear();
    }
    let mut t = Tables {
        labels: HashMap::new(),
        chars: HashMap::new(),
    };
    for line in text.split('\n') {
        let Some((name, rest)) = line.split_once('\t') else {
            continue;
        };
        match name.strip_prefix('=') {
            Some(label) => t.labels.insert(label.to_owned(), rest.to_owned()),
            None => {
                t.chars.insert(name.to_owned(), rest.chars().collect());
                None
            }
        };
    }
    t
});

/// The characters of one encoding, by number.
type Chars = &'static [char];

fn chars(name: &str) -> Chars {
    TABLES.chars.get(name).map_or(&[], Vec::as_slice)
}

enum Kind {
    Utf8,
    Utf16 {
        big: bool,
    },
    /// One byte a character; those below 128 are ASCII's.
    Single(Chars),
    /// GBK, and the four-byte codes of GB18030.
    Gbk {
        gbk: Chars,
        ranges: Option<Chars>,
    },
    Big5(Chars),
    EucKr(Chars),
    ShiftJis(Chars),
    EucJp {
        jis0208: Chars,
        jis0212: Chars,
    },
    Iso2022Jp {
        jis0208: Chars,
        jis0212: Chars,
        state: Jis,
    },
    /// Encodings nobody should read: one U+FFFD for the whole text.
    Replacement,
}

/// What ISO-2022-JP's escapes have switched to.
#[derive(Clone, Copy, PartialEq)]
enum Jis {
    Ascii,
    Katakana,
    Jis0208,
    Jis0212,
}

/// Reads one encoding as UTF-8, a piece at a time.
pub struct Reader {
    kind: Kind,
}

/// One character read: what it is, and how many bytes it took.
type Step = (char, usize);

const BAD: char = '\u{FFFD}';

/// `None` when the bytes that finish the character haven't come yet.
fn at(src: &[u8], i: usize, last: bool) -> Option<Option<u8>> {
    match src.get(i) {
        Some(b) => Some(Some(*b)),
        None if last => Some(None),
        None => None,
    }
}

fn pick(table: Chars, i: usize) -> char {
    match table.get(i) {
        Some('\0') | None => BAD,
        Some(c) => *c,
    }
}

fn half_katakana(b: u8, from: u8) -> char {
    char::from_u32(0xFF61 + u32::from(b.wrapping_sub(from))).unwrap_or(BAD)
}

impl Reader {
    /// The reader of the encoding a label names; case and spaces around it
    /// don't matter.
    pub fn new(label: &str) -> Option<Reader> {
        let label = label.trim().to_lowercase();
        let name = TABLES.labels.get(&label)?.as_str();
        let kind = match name {
            "utf-8" => Kind::Utf8,
            "utf-16be" => Kind::Utf16 { big: true },
            "utf-16le" => Kind::Utf16 { big: false },
            "gbk" => Kind::Gbk {
                gbk: chars("gbk"),
                ranges: None,
            },
            "gb18030" => Kind::Gbk {
                gbk: chars("gbk"),
                ranges: Some(chars("gb18030-ranges")),
            },
            "big5" => Kind::Big5(chars(name)),
            "euc-kr" => Kind::EucKr(chars(name)),
            "shift_jis" => Kind::ShiftJis(chars("jis0208")),
            "euc-jp" => Kind::EucJp {
                jis0208: chars("jis0208"),
                jis0212: chars("jis0212"),
            },
            "iso-2022-jp" => Kind::Iso2022Jp {
                jis0208: chars("jis0208"),
                jis0212: chars("jis0212"),
                state: Jis::Ascii,
            },
            "replacement" => Kind::Replacement,
            // The same letters, kept in the order they are read.
            "iso-8859-8-i" => Kind::Single(chars("iso-8859-8")),
            _ => Kind::Single(chars(name)),
        };
        Some(Reader { kind })
    }

    /// Reads `src` into `out`, and says how many bytes it used. Unless this
    /// is the `last` of the text, bytes that begin a character without
    /// ending it are left for the next call.
    pub fn read(&mut self, src: &[u8], last: bool, out: &mut Vec<u8>) -> usize {
        match &mut self.kind {
            Kind::Utf8 => return read_utf8(src, last, out),
            Kind::Single(table) => {
                for &b in src {
                    put(out, single(table, b));
                }
                return src.len();
            }
            Kind::Replacement => {
                if last {
                    put(out, BAD);
                }
                return src.len();
            }
            _ => {}
        }
        let mut done = 0;
        while let Some(rest) = src.get(done..).filter(|r| !r.is_empty()) {
            let step = match &mut self.kind {
                Kind::Utf16 { big } => utf16(rest, last, *big),
                Kind::Gbk { gbk, ranges } => read_gbk(rest, last, gbk, *ranges),
                Kind::Big5(table) => {
                    let Some((c, mark, n)) = big5(rest, last, table) else {
                        return done;
                    };
                    put(out, c);
                    if let Some(mark) = mark {
                        put(out, mark);
                    }
                    done += n;
                    continue;
                }
                Kind::EucKr(table) => euc_kr(rest, last, table),
                Kind::ShiftJis(table) => shift_jis(rest, last, table),
                Kind::EucJp { jis0208, jis0212 } => euc_jp(rest, last, jis0208, jis0212),
                Kind::Iso2022Jp {
                    jis0208,
                    jis0212,
                    state,
                } => match iso2022_jp(rest, last, jis0208, jis0212, state) {
                    Some((None, n)) => {
                        done += n;
                        continue;
                    }
                    Some((Some(c), n)) => Some((c, n)),
                    None => None,
                },
                Kind::Utf8 | Kind::Single(_) | Kind::Replacement => return src.len(),
            };
            let Some((c, n)) = step else {
                return done;
            };
            put(out, c);
            done += n;
        }
        done
    }
}

fn put(out: &mut Vec<u8>, c: char) {
    let mut b = [0; 4];
    out.extend_from_slice(c.encode_utf8(&mut b).as_bytes());
}

fn single(table: Chars, b: u8) -> char {
    match b.checked_sub(0x80) {
        Some(i) => pick(table, usize::from(i)),
        None => char::from(b),
    }
}

fn read_utf8(src: &[u8], last: bool, out: &mut Vec<u8>) -> usize {
    let mut done = 0;
    let mut chunks = src.utf8_chunks().peekable();
    while let Some(c) = chunks.next() {
        out.extend_from_slice(c.valid().as_bytes());
        done += c.valid().len();
        let bad = c.invalid();
        if bad.is_empty() {
            continue;
        }
        // At the end, it may only be cut short.
        let cut = chunks.peek().is_none()
            && std::str::from_utf8(bad).is_err_and(|e| e.error_len().is_none());
        if cut && !last {
            break;
        }
        put(out, BAD);
        done += bad.len();
    }
    done
}

fn utf16(src: &[u8], last: bool, big: bool) -> Option<Step> {
    let unit = |i: usize| -> Option<Option<u32>> {
        let (Some(a), Some(b)) = (at(src, i, last)?, at(src, i + 1, last)?) else {
            return Some(None);
        };
        let b = if big { [a, b] } else { [b, a] };
        Some(Some(u32::from(u16::from_be_bytes(b))))
    };
    let Some(x) = unit(0)? else {
        return Some((BAD, 1));
    };
    if let Some(c) = char::from_u32(x) {
        return Some((c, 2));
    }
    let low = unit(2)?;
    match low {
        Some(y) if (0xDC00..0xE000).contains(&y) => {
            let c = (x < 0xDC00)
                .then(|| 0x10000 + ((x - 0xD800) << 10) + (y - 0xDC00))
                .and_then(char::from_u32);
            Some((c.unwrap_or(BAD), 4))
        }
        _ => Some((BAD, 2)),
    }
}

fn read_gbk(src: &[u8], last: bool, gbk: Chars, ranges: Option<Chars>) -> Option<Step> {
    let c0 = *src.first()?;
    let lead = match c0 {
        0..0x80 => return Some((char::from(c0), 1)),
        0x80 => return Some(('€', 1)),
        0xFF => return Some((BAD, 1)),
        _ => usize::from(c0 - 0x81),
    };
    let Some(c1) = at(src, 1, last)? else {
        return Some((BAD, 1));
    };
    let trail = match (c1, ranges) {
        (0x40..=0x7E, _) => c1 - 0x40,
        (0x80..=0xFE, _) => c1 - 0x41,
        (0x30..=0x3F, Some(ranges)) => return gb18030(src, last, lead, c1, ranges),
        _ => return Some((BAD, 1)),
    };
    Some((pick(gbk, lead * 190 + usize::from(trail)), 2))
}

/// The four-byte codes, which number the rest of Unicode in order.
fn gb18030(src: &[u8], last: bool, lead: usize, c1: u8, ranges: Chars) -> Option<Step> {
    let Some(c3) = at(src, 3, last)? else {
        return Some((BAD, 1));
    };
    let c2 = src.get(2).copied().unwrap_or(0);
    if !(0x81..0xFF).contains(&c2) || !c3.is_ascii_digit() {
        return Some((BAD, 1));
    }
    let lead = u32::try_from(lead).unwrap_or(0);
    let n = ((lead * 10 + u32::from(c1 - 0x30)) * 126 + u32::from(c2 - 0x81)) * 10
        + u32::from(c3 - b'0');
    if n < 39_420 {
        // Pairs of a number and the character it stands for.
        let mut from = (0, 0);
        for [a, b] in ranges.as_chunks::<2>().0 {
            if u32::from(*a) > n {
                break;
            }
            from = (u32::from(*a), u32::from(*b));
        }
        let c = char::from_u32(n - from.0 + from.1);
        return Some((c.unwrap_or(BAD), 4));
    }
    match n.checked_sub(189_000).filter(|n| *n < 0x10_0000) {
        Some(n) => Some((char::from_u32(n + 0x1_0000).unwrap_or(BAD), 4)),
        None => Some((BAD, 1)),
    }
}

/// Big5: four of its codes are a letter and an accent of its own.
fn big5(src: &[u8], last: bool, table: Chars) -> Option<(char, Option<char>, usize)> {
    let c0 = *src.first()?;
    if c0 < 0x80 {
        return Some((char::from(c0), None, 1));
    }
    if !(0x81..0xFF).contains(&c0) {
        return Some((BAD, None, 1));
    }
    let Some(c1) = at(src, 1, last)? else {
        return Some((BAD, None, 1));
    };
    let trail = match c1 {
        0x40..=0x7E => c1 - 0x40,
        0xA1..=0xFE => c1 - 0x62,
        0..0x40 => return Some((BAD, None, 1)),
        _ => return Some((BAD, None, 2)),
    };
    let i = usize::from(c0 - 0x81) * 157 + usize::from(trail);
    Some(match i {
        1133 => ('\u{CA}', Some('\u{304}'), 2),
        1135 => ('\u{CA}', Some('\u{30C}'), 2),
        1164 => ('\u{EA}', Some('\u{304}'), 2),
        1166 => ('\u{EA}', Some('\u{30C}'), 2),
        _ => (pick(table, i), None, 2),
    })
}

fn euc_kr(src: &[u8], last: bool, table: Chars) -> Option<Step> {
    let c0 = *src.first()?;
    if c0 < 0x80 {
        return Some((char::from(c0), 1));
    }
    if !(0x81..0xFF).contains(&c0) {
        return Some((BAD, 1));
    }
    let Some(c1) = at(src, 1, last)? else {
        return Some((BAD, 1));
    };
    let i = if c0 < 0xC7 {
        let row = 178 * usize::from(c0 - 0x81);
        match c1 {
            b'A'..=b'Z' => Some(row + usize::from(c1 - b'A')),
            b'a'..=b'z' => Some(row + 26 + usize::from(c1 - b'a')),
            0x81..=0xFE => Some(row + 52 + usize::from(c1 - 0x81)),
            _ => None,
        }
    } else if (0xA1..0xFF).contains(&c1) {
        Some(178 * (0xC7 - 0x81) + usize::from(c0 - 0xC7) * 94 + usize::from(c1 - 0xA1))
    } else {
        None
    };
    match i.map_or(BAD, |i| pick(table, i)) {
        // A letter after a broken byte is read on its own.
        BAD if c1 < 0x80 => Some((BAD, 1)),
        c => Some((c, 2)),
    }
}

fn shift_jis(src: &[u8], last: bool, table: Chars) -> Option<Step> {
    let c0 = *src.first()?;
    let lead = match c0 {
        0..=0x80 => return Some((char::from(c0), 1)),
        0xA1..=0xDF => return Some((half_katakana(c0, 0xA1), 1)),
        0x81..=0x9F => c0 - 0x70,
        0xE0..=0xFC => c0 - 0xB0,
        _ => return Some((BAD, 1)),
    };
    let row = 2 * usize::from(lead) - 0x21;
    let Some(c1) = at(src, 1, last)? else {
        return Some((BAD, 1));
    };
    let (row, col) = match c1 {
        0x40..=0x7E => (row.wrapping_sub(1), c1 - 0x40),
        0x80..=0x9E => (row.wrapping_sub(1), c1 - 0x41),
        0x9F..=0xFC => (row, c1 - 0x9F),
        0xFD.. => return Some((BAD, 2)),
        _ => return Some((BAD, 1)),
    };
    let i = row.checked_mul(94).map(|r| r + usize::from(col));
    Some((i.map_or(BAD, |i| pick(table, i)), 2))
}

fn euc_jp(src: &[u8], last: bool, jis0208: Chars, jis0212: Chars) -> Option<Step> {
    let c0 = *src.first()?;
    let kanji = 0xA1..=0xFE;
    match c0 {
        0..0x80 => Some((char::from(c0), 1)),
        0x8E => Some(match at(src, 1, last)? {
            Some(c1 @ 0xA1..=0xDF) => (half_katakana(c1, 0xA1), 2),
            Some(0xE0..=0xFE) => (BAD, 2),
            _ => (BAD, 1),
        }),
        0x8F => {
            let Some(c2) = at(src, 2, last)? else {
                let half = src.get(1).is_some_and(|c| (0xA1..0xFE).contains(c));
                return Some((BAD, if half { 2 } else { 1 }));
            };
            let c1 = src.get(1).copied().unwrap_or(0);
            if !kanji.contains(&c1) {
                return Some((BAD, 1));
            }
            if !kanji.contains(&c2) {
                return Some((BAD, 2));
            }
            let i = usize::from(c1 - 0xA1) * 94 + usize::from(c2 - 0xA1);
            Some((pick(jis0212, i), 3))
        }
        0xA1..=0xFE => Some(match at(src, 1, last)? {
            Some(c1) if kanji.contains(&c1) => {
                let i = usize::from(c0 - 0xA1) * 94 + usize::from(c1 - 0xA1);
                (pick(jis0208, i), 2)
            }
            _ => (BAD, 1),
        }),
        _ => Some((BAD, 1)),
    }
}

/// ISO-2022-JP, whose escapes give no character.
fn iso2022_jp(
    src: &[u8],
    last: bool,
    jis0208: Chars,
    jis0212: Chars,
    state: &mut Jis,
) -> Option<(Option<char>, usize)> {
    let c0 = *src.first()?;
    let bad = Some((Some(BAD), 1));
    if c0 >= 0x80 {
        return bad;
    }
    if c0 == 0x1B {
        let Some(c2) = at(src, 2, last)? else {
            return bad;
        };
        let to = match (src.get(1).copied().unwrap_or(0), c2) {
            (b'$', b'@' | b'B') => Jis::Jis0208,
            (b'(', b'B' | b'J') => Jis::Ascii,
            (b'(', b'I') => Jis::Katakana,
            (b'$', b'(') => {
                if at(src, 3, last)? != Some(b'D') {
                    return bad;
                }
                *state = Jis::Jis0212;
                return Some((None, 4));
            }
            _ => return bad,
        };
        *state = to;
        return Some((None, 3));
    }
    let table = match *state {
        Jis::Ascii => return Some((Some(char::from(c0)), 1)),
        Jis::Katakana => {
            let c = (0x21..0x60).contains(&c0).then(|| half_katakana(c0, 0x21));
            return Some((Some(c.unwrap_or(BAD)), 1));
        }
        Jis::Jis0208 => jis0208,
        Jis::Jis0212 => jis0212,
    };
    if c0 == b'\n' {
        *state = Jis::Ascii;
        return Some((Some('\n'), 1));
    }
    let Some(c1) = at(src, 1, last)? else {
        return bad;
    };
    // The codes number rows of 94 from "!".
    let row = |c: u8| usize::from(c.wrapping_sub(0x21));
    Some((Some(pick(table, row(c0) * 94 + row(c1))), 2))
}
