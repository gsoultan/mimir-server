// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! A small PDF writer: pages of lines of Helvetica and filled boxes, which
//! is what a report needs. Helvetica is one of the fonts every reader has,
//! so nothing is embedded; its text is written in Windows' Latin letters
//! (WinAnsi), and its letters' widths are Adobe's, to know where lines
//! end. Pages leave as they are finished, so a long report takes no more
//! memory than a page.

use std::fmt::Write as _;
use std::io::{self, Write as _};
use std::ops::Range;

use flate2::write::ZlibEncoder;
use flate2::Compression;

/// Red, green and blue, each from 0 to 1.
pub type Color = [f64; 3];

/// How wide Helvetica's letters from the space on are, in thousandths of
/// the font's size.
#[rustfmt::skip]
const WIDTHS: [u16; 224] = [
    278, 278, 355, 556, 556, 889, 667, 191, 333, 333, 389, 584, 278, 333, 278, 278,
    556, 556, 556, 556, 556, 556, 556, 556, 556, 556, 278, 278, 584, 584, 584, 556,
    1015, 667, 667, 722, 722, 667, 611, 778, 722, 278, 500, 667, 556, 833, 722, 778,
    667, 778, 722, 667, 611, 722, 667, 944, 667, 667, 611, 278, 278, 278, 469, 556,
    333, 556, 556, 500, 556, 556, 278, 556, 556, 222, 222, 500, 222, 833, 556, 556,
    556, 556, 333, 500, 278, 556, 500, 722, 500, 500, 500, 334, 260, 334, 584, 350,
    556, 350, 222, 556, 333, 1000, 556, 556, 333, 1000, 667, 333, 1000, 350, 611, 350,
    350, 222, 222, 333, 333, 350, 556, 1000, 333, 1000, 500, 333, 944, 350, 500, 667,
    278, 333, 556, 556, 556, 556, 260, 556, 333, 737, 370, 556, 584, 333, 737, 333,
    400, 584, 333, 333, 333, 556, 537, 278, 333, 333, 365, 556, 834, 834, 834, 611,
    667, 667, 667, 667, 667, 667, 1000, 722, 667, 667, 667, 667, 278, 278, 278, 278,
    722, 722, 778, 778, 778, 778, 778, 584, 778, 722, 722, 722, 722, 667, 667, 611,
    556, 556, 556, 556, 556, 556, 889, 500, 556, 556, 556, 556, 278, 278, 278, 278,
    556, 556, 556, 556, 556, 556, 556, 584, 611, 556, 556, 556, 556, 500, 556, 500,
];

/// The letters WinAnsi has where Latin-1 has none, besides the dashes and
/// quotes [`encode`] writes plainly.
const MORE: [(char, u8); 21] = [
    ('€', 0x80),
    ('‚', 0x82),
    ('ƒ', 0x83),
    ('„', 0x84),
    ('…', 0x85),
    ('†', 0x86),
    ('‡', 0x87),
    ('ˆ', 0x88),
    ('‰', 0x89),
    ('Š', 0x8a),
    ('‹', 0x8b),
    ('Œ', 0x8c),
    ('Ž', 0x8e),
    ('•', 0x95),
    ('˜', 0x98),
    ('™', 0x99),
    ('š', 0x9a),
    ('›', 0x9b),
    ('œ', 0x9c),
    ('ž', 0x9e),
    ('Ÿ', 0x9f),
];

/// Text as the font reads it, its words one space apart: a letter it
/// doesn't have is a question mark. Go's `pdfText`, which had one for
/// [`MORE`] too.
pub fn encode(s: &str) -> Vec<u8> {
    let mut out = Vec::with_capacity(s.len());
    for c in s.chars() {
        let b = match c {
            '\0'..=' ' | '\u{7f}'..='\u{a0}' => {
                if out.last().is_some_and(|b| *b != b' ') {
                    out.push(b' ');
                }
                continue;
            }
            '×' => b'x',
            '÷' => b'/',
            '–' | '—' => b'-',
            '’' | '‘' => b'\'',
            '“' | '”' => b'"',
            c => u8::try_from(c)
                .ok()
                .or_else(|| MORE.iter().find(|(m, _)| *m == c).map(|(_, b)| *b))
                .unwrap_or(b'?'),
        };
        out.push(b);
    }
    if out.last() == Some(&b' ') {
        out.pop();
    }
    out
}

/// How wide a letter is, in thousandths of the font's size.
fn width_of(b: u8) -> u32 {
    let at = usize::from(b).checked_sub(32);
    at.and_then(|i| WIDTHS.get(i)).map_or(0, |w| (*w).into())
}

/// How wide a line of `text`, as [`encode`] made it, is in a font of `size`.
pub fn long(text: &[u8], size: f64) -> f64 {
    let all: u64 = text.iter().map(|b| u64::from(width_of(*b))).sum();
    all as f64 * size / 1000.0
}

/// Where each line of `text`, as [`encode`] made it, starts and ends when
/// it is `width` wide in a font of `size`. Lines end between words; a word
/// longer than a line is cut. There is always a line, and a letter on each.
pub fn wrap(text: &[u8], width: f64, size: f64) -> Vec<Range<usize>> {
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    let most = (width / size * 1000.0 + 0.001) as u32;
    let mut lines = Vec::new();
    // The line's start, how long it is, and its last space with how long
    // it is up to and with that.
    let (mut start, mut long, mut space) = (0, 0_u32, None);
    for (i, &b) in text.iter().enumerate() {
        let w = width_of(b);
        while b != b' ' && i > start && long + w > most {
            match space.take() {
                Some((at, before)) => {
                    lines.push(start..at);
                    start = at + 1;
                    long -= before;
                }
                None => {
                    lines.push(start..i);
                    start = i;
                    long = 0;
                }
            }
        }
        long += w;
        if b == b' ' {
            space = Some((i, long));
        }
    }
    lines.push(start..text.len());
    lines
}

/// A number of a page: no more digits than show.
fn number(v: f64, out: &mut String) {
    let start = out.len();
    let _ = write!(out, "{v:.3}");
    while out.ends_with('0') {
        out.pop();
    }
    if out.ends_with('.') {
        out.pop();
    }
    if out.get(start..) == Some("-0") {
        out.truncate(start);
        out.push('0');
    }
    out.push(' ');
}

/// What is drawn on a page. Places are in points from its lower left.
#[derive(Default)]
pub struct Page {
    marks: Vec<u8>,
    color: Option<Color>,
}

impl Page {
    fn add(&mut self, color: Color, numbers: &[f64], after: &str) {
        let mut s = String::new();
        if self.color.replace(color) != Some(color) {
            for v in color {
                number(v, &mut s);
            }
            s.push_str("rg\n");
        }
        for v in numbers {
            number(*v, &mut s);
        }
        s.push_str(after);
        self.marks.extend_from_slice(s.as_bytes());
    }

    /// A filled box from its lower left corner.
    pub fn fill(&mut self, [x, y]: [f64; 2], [width, height]: [f64; 2], color: Color) {
        self.add(color, &[x, y, width, height], "re f\n");
    }

    /// A line of text, as [`encode`] made it, standing on `y`.
    pub fn text(&mut self, [x, y]: [f64; 2], size: f64, color: Color, text: &[u8]) {
        if text.is_empty() {
            return;
        }
        self.add(color, &[], "BT /F1 ");
        self.add(color, &[size], "Tf ");
        self.add(color, &[x, y], "Td (");
        for &b in text {
            if matches!(b, b'(' | b')' | b'\\') {
                self.marks.push(b'\\');
            }
            self.marks.push(b);
        }
        self.marks.extend_from_slice(b") Tj ET\n");
    }
}

// The objects every file has; each page's two follow.
const CATALOG: usize = 1;
const PAGES: usize = 2;
const FONT: usize = 3;
const INFO: usize = 4;
const FIRST_PAGE: usize = 5;

/// A file as it is written.
pub struct File {
    /// What is written and not yet taken, and how much was taken.
    ready: Vec<u8>,
    taken: usize,
    /// Where each object starts, by its number.
    starts: Vec<usize>,
    size: [f64; 2],
}

impl File {
    /// A file of pages of `size`, called `title`.
    pub fn new(title: &str, size: [f64; 2]) -> File {
        let mut f = File {
            // The bytes after the version say that it isn't text.
            ready: b"%PDF-1.4\n%\xe2\xe3\xcf\xd3\n".to_vec(),
            taken: 0,
            starts: vec![0; FIRST_PAGE],
            size,
        };
        f.object(CATALOG, "<< /Type /Catalog /Pages 2 0 R >>");
        f.object(
            FONT,
            "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica /Encoding /WinAnsiEncoding >>",
        );
        let mut info = String::from("<< /Title <FEFF");
        for unit in title.encode_utf16() {
            let _ = write!(info, "{unit:04X}");
        }
        info.push_str("> /Producer (mimir-server) >>");
        f.object(INFO, &info);
        f
    }

    fn start(&mut self, number: usize) {
        let at = self.taken + self.ready.len();
        match self.starts.get_mut(number) {
            Some(start) => *start = at,
            None => self.starts.push(at),
        }
        self.put(&format!("{number} 0 obj\n"));
    }

    fn put(&mut self, s: &str) {
        self.ready.extend_from_slice(s.as_bytes());
    }

    fn object(&mut self, number: usize, what: &str) {
        self.start(number);
        self.put(what);
        self.put("\nendobj\n");
    }

    /// Adds a finished page.
    pub fn page(&mut self, page: &Page) -> io::Result<()> {
        let mut packed = ZlibEncoder::new(Vec::new(), Compression::default());
        packed.write_all(&page.marks)?;
        let packed = packed.finish()?;
        let number = self.starts.len();
        self.object(
            number,
            &format!(
                "<< /Type /Page /Parent {PAGES} 0 R /MediaBox [0 0 {} {}] /Resources << /Font << /F1 {FONT} 0 R >> >> /Contents {} 0 R >>",
                self.size[0],
                self.size[1],
                number + 1
            ),
        );
        self.start(number + 1);
        self.put(&format!(
            "<< /Length {} /Filter /FlateDecode >>\nstream\n",
            packed.len()
        ));
        self.ready.extend_from_slice(&packed);
        self.put("\nendstream\nendobj\n");
        Ok(())
    }

    /// Writes what comes after the last page: the list of the pages, and
    /// where every object is.
    pub fn end(&mut self) {
        let numbers = (FIRST_PAGE..self.starts.len()).step_by(2);
        let mut pages = format!("<< /Type /Pages /Count {} /Kids [", numbers.len());
        for n in numbers {
            let _ = write!(pages, "{n} 0 R ");
        }
        pages.push_str("] >>");
        self.object(PAGES, &pages);
        let at = self.taken + self.ready.len();
        let size = self.starts.len();
        let mut xref = format!("xref\n0 {size}\n0000000000 65535 f \n");
        for start in self.starts.iter().skip(CATALOG) {
            let _ = writeln!(xref, "{start:010} 00000 n ");
        }
        let _ = write!(
            xref,
            "trailer\n<< /Size {size} /Root {CATALOG} 0 R /Info {INFO} 0 R >>\nstartxref\n{at}\n%%EOF\n"
        );
        self.put(&xref);
    }

    /// Moves what is written so far to `out`.
    pub fn take(&mut self, out: &mut Vec<u8>) {
        self.taken += self.ready.len();
        out.append(&mut self.ready);
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::indexing_slicing)]
mod tests {
    use super::*;

    fn lines(text: &str, width: f64) -> Vec<String> {
        let b = encode(text);
        wrap(&b, width, 10.0)
            .into_iter()
            .map(|r| String::from_utf8(b[r].to_vec()).unwrap())
            .collect()
    }

    #[test]
    fn text_is_in_the_font_s_letters() {
        assert_eq!(encode(" a\t\n b\u{a0}c "), b"a b c");
        assert_eq!(encode("2×3÷4 – ‘x’ “y”—"), b"2x3/4 - 'x' \"y\"-");
        assert_eq!(encode("Café €5 … 東"), b"Caf\xe9 \x805 \x85 ?");
        assert!(encode(" \n").is_empty());
        assert_eq!(long(b"Hello", 10.0), 22.78);
    }

    #[test]
    fn lines_end_between_words() {
        assert_eq!(lines("", 50.0), [""]);
        assert_eq!(lines("Hello", 22.78), ["Hello"]);
        assert_eq!(lines("Hello", 22.7), ["Hell", "o"]);
        assert_eq!(lines("Hello Hello", 23.0), ["Hello", "Hello"]);
        assert_eq!(lines("a Hello a a", 24.0), ["a", "Hello", "a a"]);
        // However narrow, a letter goes on each line.
        assert_eq!(lines("WW i", 1.0), ["W", "W", "i"]);
        let text = "Call the owner's sister, who keeps the order book of ".repeat(40)
            + &"W".repeat(300)
            + " and knows iiiiiiiiiiiiiiiiiiiiiiiiiiiiiii what sells";
        for width in [12.0, 33.3, 90.0, 400.0] {
            let all = lines(&text, width);
            assert!(all
                .iter()
                .all(|l| long(l.as_bytes(), 10.0) <= width && !l.is_empty()));
            let same = |s: &str| s.replace(' ', "");
            assert_eq!(same(&all.concat()), same(&text));
        }
    }

    #[test]
    fn numbers_are_short() {
        let mut s = String::new();
        for v in [0.13, 555.0, 7.123_456, -0.000_1, 0.0] {
            number(v, &mut s);
        }
        assert_eq!(s, "0.13 555 7.123 0 0 ");
    }

    /// The file says where each object is, and each is there, though it
    /// was taken in pieces.
    #[test]
    fn says_where_everything_is() {
        let mut f = File::new("Best – ünits", [595.0, 842.0]);
        let mut b = Vec::new();
        for n in 0..3 {
            let mut page = Page::default();
            page.fill([10.0, 20.0], [30.0, 5.5], [0.1, 0.2, 0.3]);
            page.text(
                [40.0, 700.0],
                12.0,
                [0.0; 3],
                &encode(&format!("Page (\\{n})")),
            );
            f.page(&page).unwrap();
            f.take(&mut b);
        }
        f.end();
        f.take(&mut b);
        let find = |what: &[u8]| b.windows(what.len()).rposition(|w| w == what).unwrap();
        let number = |at: usize| -> usize {
            let digits = b[at..].iter().take_while(|b| b.is_ascii_digit());
            String::from_utf8(digits.copied().collect())
                .unwrap()
                .parse()
                .unwrap()
        };
        let xref = number(find(b"startxref\n") + 10);
        assert!(b[xref..].starts_with(b"xref\n0 11\n0000000000 65535 f \n"));
        for n in 1..11 {
            let entry = xref + 10 + n * 20;
            assert_eq!(&b[entry + 10..entry + 20], b" 00000 n \n");
            let at = number(entry);
            assert!(
                b[at..].starts_with(format!("{n} 0 obj\n").as_bytes()),
                "{n}"
            );
        }
        assert_eq!(
            mimir_docs::pdf::pages(&b, 1 << 20).unwrap_or_default(),
            ["Page (\\0)", "Page (\\1)", "Page (\\2)"]
        );
    }
}
