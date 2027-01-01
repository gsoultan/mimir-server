// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! What the bytes of a page's text say: each font has its own way of
//! writing letters as numbers.

use std::collections::{BTreeMap, HashMap};
use std::sync::LazyLock;

use super::file::File;
use super::object::{find, Args, Dict, Lexer, Obj, Token};
use crate::held::Share;
use crate::work::Work;

/// The most letters one number of a font may stand for. A ligature has a
/// few; a file could ask for any number of them, again for each letter it
/// shows.
const LETTERS: usize = 32;

/// How many numbers a font's table may explain, and how many of its widths
/// are read: twice what two bytes can say.
const NUMBERS: usize = 1 << 17;

/// What a number that is explained, a letter and a width take, about.
const NUMBER: usize = 120;
const LETTER: usize = 56;
const WIDTH: usize = 20;

/// How many values are kept before a word of a table. No list of one is
/// longer than 100 of three.
const ARGS: usize = 1 << 16;

/// Glyph names and the letters they stand for, one a line, sorted (the
/// Adobe Glyph List).
static GLYPHS: LazyLock<HashMap<&'static str, char>> = LazyLock::new(|| {
    include_str!("glyphs.txt")
        .lines()
        .filter_map(|l| {
            let (name, code) = l.split_once(' ')?;
            Some((name, char::from_u32(u32::from_str_radix(code, 16).ok()?)?))
        })
        .collect()
});

/// The letters of the bytes from 128 on, in Windows' and the Mac's order.
const WINDOWS: &str = "€•‚ƒ„…†‡ˆ‰Š‹Œ•Ž••‘’“”•–—˜™š›œ•žŸ\u{a0}¡¢£¤¥¦§¨©ª«¬-®¯°±²³´µ¶·¸¹º»¼½¾¿ÀÁÂÃÄÅÆÇÈÉÊËÌÍÎÏÐÑÒÓÔÕÖ×ØÙÚÛÜÝÞßàáâãäåæçèéêëìíîïðñòóôõö÷øùúûüýþÿ";
const MAC: &str = "ÄÅÇÉÑÖÜáàâäãåçéèêëíìîïñóòôöõúùûü†°¢£§•¶ß®©™´¨≠ÆØ∞±≤≥¥µ∂∑∏π∫ªºΩæø¿¡¬√ƒ≈∆«»…\u{a0}ÀÃÕŒœ–—“”‘’÷◊ÿŸ⁄€‹›ﬁﬂ‡·‚„‰ÂÊÁËÈÍÎÏÌÓÔ\u{f8ff}ÒÚÛÙıˆ˜¯˘˙˚¸˝˛ˇ";
/// Adobe's own order, from byte 161 on; a dot where there is no letter.
const ADOBE: &str = "¡¢£⁄¥ƒ§¤'“«‹›ﬁﬂ.–†‡·.¶•‚„”»…‰.¿.`´ˆ˜¯˘˙¨.˚¸.˝˛ˇ—................Æ.ª....ŁØŒº.....æ...ı..łøœß....";
/// The Symbol font's, from the space on, a dot where it only has part of a
/// sign.
const SYMBOL: &str = " !∀#∃%&∋()∗+,−./0123456789:;<=>?≅ΑΒΧΔΕΦΓΗΙϑΚΛΜΝΟΠΘΡΣΤΥςΩΞΨΖ[∴]⊥_.αβχδεφγηιϕκλμνοπθρστυϖωξψζ{|}∼..................................ϒ′≤⁄∞ƒ♣♦♥♠↔←↑→↓°±″≥×∝∂•÷≠≡≈…..↵ℵℑℜ℘⊗⊕∅∩∪⊃⊇⊄⊂⊆∈∉∠∇®©™∏√⋅¬∧∨⇔⇐⇑⇒⇓◊〈®©™∑.......... 〉∫";

/// How wide Helvetica's letters are, from the space on, in thousandths of
/// the font's size: a guess for a font that doesn't say.
const HELVETICA: [u16; 95] = [
    278, 278, 355, 556, 556, 889, 667, 191, 333, 333, 389, 584, 278, 333, 278, 278, 556, 556, 556,
    556, 556, 556, 556, 556, 556, 556, 278, 278, 584, 584, 584, 556, 1015, 667, 667, 722, 722, 667,
    611, 778, 722, 278, 500, 667, 556, 833, 722, 778, 667, 778, 722, 667, 611, 722, 667, 944, 667,
    667, 611, 278, 278, 278, 469, 556, 333, 556, 556, 500, 556, 556, 278, 556, 556, 222, 222, 500,
    222, 833, 556, 556, 556, 556, 333, 500, 278, 556, 500, 722, 500, 500, 500, 334, 260, 334, 584,
];

/// The letters a glyph's name stands for; none when it doesn't say.
fn glyph(name: &[u8]) -> Option<String> {
    let name = std::str::from_utf8(name).ok()?;
    // A variant, such as a.sc for a small capital.
    let name = match name.split_once('.') {
        Some(("", _)) | None => name,
        Some((base, _)) => base,
    };
    let one = |n: &str| -> Option<char> {
        if let Some(c) = GLYPHS.get(n) {
            return Some(*c);
        }
        let hex = n.strip_prefix("uni").or_else(|| n.strip_prefix('u'))?;
        let digits = (4..=6).contains(&hex.len());
        let code = u32::from_str_radix(hex, 16).ok().filter(|_| digits)?;
        char::from_u32(code)
    };
    if let Some(c) = one(name) {
        return Some(c.to_string());
    }
    // A ligature, such as f_i.
    let parts: Option<String> = name.split('_').take(LETTERS).map(one).collect();
    parts.filter(|s| !s.is_empty())
}

/// What a table of a file says each number stands for (a CMap).
#[derive(Debug, Default)]
struct Table {
    /// How many bytes a number has: a length, its lowest and its highest.
    spaces: Vec<(usize, u32, u32)>,
    /// By length and lowest number: the highest, and what the lowest is.
    says: BTreeMap<(usize, u32), (u32, Said)>,
    share: Share,
}

#[derive(Clone, Debug)]
enum Said {
    Text(String),
    /// The font's own number of a glyph.
    Glyph(u32),
}

fn big_endian(b: &[u8]) -> u32 {
    b.iter().take(4).fold(0, |v, &c| v << 8 | u32::from(c))
}

/// The letters written in b, as many as one number may stand for.
fn utf16(b: &[u8]) -> String {
    let units = b.chunks(2).map(|p| match p {
        [h, l] => u16::from_be_bytes([*h, *l]),
        // One byte alone, as some write a plain letter.
        [c] => u16::from(*c),
        _ => 0,
    });
    let letters = char::decode_utf16(units).filter_map(Result::ok);
    letters.take(LETTERS).collect()
}

impl Table {
    /// Reads a table, as far as there is work left for it.
    fn read(b: &[u8], work: &Work<'_>) -> Table {
        let mut t = Table {
            share: Share::of(work.held()),
            ..Table::default()
        };
        let mut l = Lexer::of(b, 0, work.held());
        let mut args = Args::new(ARGS, work.held());
        while work.pass(1) {
            match l.value() {
                Ok(v) => {
                    args.push(v);
                    continue;
                }
                Err(Token::End) => break,
                Err(Token::Word(w)) => t.take(w, &args),
                Err(_) => {}
            }
            args.clear();
        }
        t
    }

    /// Notes what the numbers from lo to hi, len bytes long, stand for.
    fn say(&mut self, len: usize, lo: u32, hi: u32, said: Said) {
        if self.says.len() < NUMBERS && self.says.insert((len, lo), (hi, said)).is_none() {
            self.share.grow(NUMBER);
        }
    }

    fn take(&mut self, word: &[u8], args: &[Obj]) {
        match word {
            b"endcodespacerange" => {
                for p in args.as_chunks::<2>().0 {
                    let [lo, hi] = [&p[0], &p[1]].map(Obj::bytes);
                    if (1..=4).contains(&lo.len()) && self.spaces.len() < 64 {
                        self.spaces.push((lo.len(), big_endian(lo), big_endian(hi)));
                    }
                }
            }
            b"endbfchar" => {
                for [code, to] in args.as_chunks::<2>().0 {
                    let code = code.bytes();
                    let said = match to {
                        Obj::Name(n) => glyph(n).map(Said::Text),
                        to => Some(Said::Text(utf16(to.bytes()))),
                    };
                    if let Some(said) = said {
                        let n = big_endian(code);
                        self.say(code.len(), n, n, said);
                    }
                }
            }
            b"endbfrange" => {
                for [lo, hi, to] in args.as_chunks::<3>().0 {
                    let (len, lo, hi) = (
                        lo.bytes().len(),
                        big_endian(lo.bytes()),
                        big_endian(hi.bytes()),
                    );
                    match to {
                        Obj::Array(all) => {
                            for (i, to) in all.iter().enumerate().take(256) {
                                let n = lo.saturating_add(i as u32);
                                self.say(len, n, n, Said::Text(utf16(to.bytes())));
                            }
                        }
                        to => self.say(len, lo, hi, Said::Text(utf16(to.bytes()))),
                    }
                }
            }
            b"endcidrange" => {
                for [lo, hi, to] in args.as_chunks::<3>().0 {
                    let to = Said::Glyph(to.size().map_or(0, |n| n as u32));
                    let [low, high] = [lo, hi].map(|n| big_endian(n.bytes()));
                    self.say(lo.bytes().len(), low, high, to);
                }
            }
            b"endcidchar" => {
                for [code, to] in args.as_chunks::<2>().0 {
                    let n = big_endian(code.bytes());
                    let to = Said::Glyph(to.size().map_or(0, |n| n as u32));
                    self.say(code.bytes().len(), n, n, to);
                }
            }
            _ => {}
        }
    }

    /// How many bytes the number at the start of b has.
    fn length(&self, b: &[u8], usual: usize) -> usize {
        for len in 1..=4.min(b.len()) {
            let n = big_endian(b.get(..len).unwrap_or_default());
            let fits = |&&(l, lo, hi): &&(usize, u32, u32)| l == len && n >= lo && n <= hi;
            if self.spaces.iter().find(fits).is_some() {
                return len;
            }
        }
        // Not in any: as long as the shortest, or as is usual.
        self.spaces.iter().map(|s| s.0).min().unwrap_or(usual)
    }

    fn said(&self, len: usize, n: u32) -> Option<(u32, &Said)> {
        let before = self.says.range((len, 0)..=(len, n)).next_back();
        let ((_, lo), (hi, said)) = before?;
        (n <= *hi).then_some((n - lo, said))
    }

    fn text(&self, len: usize, n: u32) -> Option<String> {
        // Some write one-byte numbers in a table of two-byte ones.
        let found = self
            .said(len, n)
            .or_else(|| self.said(2, n).filter(|_| len == 1))
            .or_else(|| self.said(1, n).filter(|_| len == 2));
        match found? {
            (0, Said::Text(s)) => Some(s.clone()),
            (i, Said::Text(s)) => {
                let mut s = s.clone();
                let last = s.pop()?;
                s.push(char::from_u32(u32::from(last).checked_add(i)?)?);
                Some(s)
            }
            (_, Said::Glyph(_)) => None,
        }
    }

    fn glyph(&self, len: usize, n: u32) -> Option<u32> {
        match self.said(len, n)? {
            (i, Said::Glyph(g)) => g.checked_add(i),
            _ => None,
        }
    }
}

/// How the bytes of a composite font become numbers, for one that brings no
/// table of the letters.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Plain {
    /// They are the letters, in UTF-16.
    Utf16,
    /// They number the font's glyphs, which say nothing.
    Glyphs,
}

/// One font of a page.
#[derive(Debug)]
pub struct Font {
    to_text: Option<Table>,
    /// For a simple font, each byte's letters.
    letters: Vec<Option<String>>,
    /// For a composite one, how its numbers are written.
    composite: Option<Plain>,
    codes: Option<Table>,
    widths: HashMap<u32, f32>,
    usual: f32,
    /// What it takes beside its tables.
    share: Share,
}

/// One letter shown: what it says, how wide it is in sizes of the font, and
/// whether it is the byte 32, which a page can widen.
pub struct Shown {
    pub text: Option<String>,
    pub width: f32,
    pub space: bool,
}

impl Font {
    /// A font that isn't in the file: its bytes are taken as they are.
    pub fn missing() -> Font {
        Font {
            to_text: None,
            letters: letters(WINDOWS, 128),
            composite: None,
            codes: None,
            widths: guess(1.0),
            usual: 0.556,
            share: Share::default(),
        }
    }

    pub fn read(f: &File<'_>, d: &Dict) -> Font {
        let to_text = f.stream(d.get("ToUnicode"));
        let to_text = to_text.map(|b| Table::read(&b, f.work));
        let to_text = to_text.filter(|t| !t.says.is_empty());
        let mut font = if f.get(d, "Subtype").name() == b"Type0" {
            Font::composite(f, d, to_text)
        } else {
            Font::plain(f, d, to_text)
        };
        font.share = Share::of(f.work.held());
        let (letters, widths) = (font.letters.len(), font.widths.len());
        font.share.grow(letters * LETTER + widths * WIDTH);
        font
    }

    fn plain(f: &File<'_>, d: &Dict, to_text: Option<Table>) -> Font {
        let name = f.get(d, "BaseFont");
        let mut widths = HashMap::new();
        let first = f.get(d, "FirstChar").size().unwrap_or(0) as u32;
        // A Type 3 font is drawn in units of its own.
        let unit = f.get(d, "FontMatrix").array().first().and_then(Obj::num);
        let unit = unit.filter(|u| *u > 0.0).unwrap_or(0.001) as f32;
        for (i, w) in f.get(d, "Widths").array().iter().enumerate().take(256) {
            if let Some(w) = f.follow(w).num() {
                widths.insert(first.saturating_add(i as u32), w as f32 * unit);
            }
        }
        let missing = f.get(d, "FontDescriptor");
        let missing = missing.dict().and_then(|d| f.get(d, "MissingWidth").num());
        let mut usual = missing.unwrap_or(0.0) as f32 * unit;
        if widths.is_empty() {
            let fixed = named(&name, "Courier") || named(&name, "Mono");
            widths = match () {
                () if fixed => HashMap::new(),
                () if named(&name, "Times") => guess(0.9),
                () => guess(1.0),
            };
            usual = if fixed { 0.6 } else { 0.556 };
        }
        Font {
            to_text,
            letters: simple(f, d),
            composite: None,
            codes: None,
            widths,
            usual,
            share: Share::default(),
        }
    }

    fn composite(f: &File<'_>, d: &Dict, to_text: Option<Table>) -> Font {
        let encoding = f.get(d, "Encoding");
        let plain = if named(&encoding, "UCS2") || named(&encoding, "UTF16") {
            Plain::Utf16
        } else {
            Plain::Glyphs
        };
        let codes = match encoding {
            Obj::Stream(_) => f.stream(d.get("Encoding")),
            _ => None,
        };
        let codes = codes.map(|b| Table::read(&b, f.work));
        let mut widths = HashMap::new();
        let mut usual = 1.0;
        let below = f.get(d, "DescendantFonts").array().first().cloned();
        let below = below.map(|v| f.follow(&v));
        if let Some(d) = below.as_ref().and_then(Obj::dict) {
            usual = f.get(d, "DW").num().unwrap_or(1000.0) as f32 / 1000.0;
            read_widths(f, &f.get(d, "W"), &mut widths);
        }
        Font {
            to_text,
            letters: Vec::new(),
            composite: Some(plain),
            codes,
            widths,
            usual,
            share: Share::default(),
        }
    }

    /// How many letters and widths it holds, and one more for itself: what
    /// memory it takes grows with these.
    pub fn size(&self) -> usize {
        let tables = [&self.to_text, &self.codes].into_iter().flatten();
        let numbers: usize = tables.map(|t| t.says.len()).sum();
        1 + self.letters.len() + self.widths.len() + numbers
    }

    /// What the bytes of a text show, letter by letter, until each says to
    /// stop.
    pub fn show(&self, b: &[u8], mut each: impl FnMut(Shown) -> bool) {
        let Some(plain) = self.composite else {
            for &c in b {
                let n = u32::from(c);
                let told = self.told(1, n);
                let shown = Shown {
                    text: told.or_else(|| self.letters.get(usize::from(c))?.clone()),
                    width: self.width(n),
                    space: c == b' ',
                };
                if !each(shown) {
                    return;
                }
            }
            return;
        };
        let mut rest = b;
        while !rest.is_empty() {
            let of = self.codes.as_ref().or(match plain {
                Plain::Glyphs => self.to_text.as_ref(),
                Plain::Utf16 => None,
            });
            let len = of.map_or(2, |t| t.length(rest, 2)).clamp(1, rest.len());
            let (code, more) = rest.split_at_checked(len).unwrap_or((rest, &[]));
            rest = more;
            let n = big_endian(code);
            let told = self.told(len, n);
            let glyph = self.codes.as_ref().and_then(|t| t.glyph(len, n));
            let shown = Shown {
                text: told.or_else(|| (plain == Plain::Utf16).then(|| utf16(code))),
                width: self.width(glyph.unwrap_or(n)),
                space: code == b" ",
            };
            if !each(shown) {
                return;
            }
        }
    }

    /// What the font's own table says a number stands for.
    fn told(&self, len: usize, n: u32) -> Option<String> {
        let said = self.to_text.as_ref()?.text(len, n)?;
        Some(if said.contains(is_private) {
            said.replace(is_private, "•")
        } else {
            said
        })
    }

    fn width(&self, n: u32) -> f32 {
        self.widths.get(&n).copied().unwrap_or(self.usual)
    }
}

/// Helvetica's widths, scaled.
fn guess(by: f32) -> HashMap<u32, f32> {
    let all = HELVETICA.iter().zip(32u32..);
    all.map(|(w, c)| (c, f32::from(*w) / 1000.0 * by)).collect()
}

/// Whether what is in a font's name.
fn named(name: &Obj, what: &str) -> bool {
    find(name.name(), what.as_bytes()).is_some()
}

/// The widths of a composite font: `first [w w w]` and `first last w`. A
/// number has one, so it ends after so many, however often the file says
/// the same ones.
fn read_widths(f: &File<'_>, w: &Obj, widths: &mut HashMap<u32, f32>) {
    let mut left = NUMBERS;
    let mut put = |n: u32, w: &Obj| {
        if let Some(w) = w.num() {
            widths.insert(n, w as f32 / 1000.0);
        }
        left = left.saturating_sub(1);
        left > 0 && f.work.pass(1)
    };
    let mut all = w.array().iter();
    while let (Some(first), Some(next)) = (all.next(), all.next()) {
        // A list may have none.
        if !f.work.pass(1) {
            return;
        }
        let Some(first) = f.follow(first).size().map(|n| n as u32) else {
            return;
        };
        let more = match f.follow(next) {
            Obj::Array(each) => {
                let mut each = each.iter().zip(0..);
                each.all(|(w, i)| put(first.saturating_add(i), &f.follow(w)))
            }
            last => {
                let (Some(last), Some(w)) = (last.size(), all.next()) else {
                    return;
                };
                let w = f.follow(w);
                let n = (last as u32).saturating_sub(first).min(1 << 16);
                (0..=n).all(|i| put(first.saturating_add(i), &w))
            }
        };
        if !more {
            return;
        }
    }
}

/// A letter only its own font knows, as Word numbers those of the symbol
/// fonts it makes bullets of.
fn is_private(c: char) -> bool {
    matches!(c, '\u{f000}'..='\u{f0ff}')
}

/// The letters of all 256 bytes: ASCII's, and those of high from byte on.
fn letters(high: &str, from: usize) -> Vec<Option<String>> {
    let mut all: Vec<Option<String>> = (0..256u32)
        .map(|c| (32..127).contains(&c).then(|| char::from_u32(c))?)
        .map(|c| c.map(String::from))
        .collect();
    for (c, to) in high.chars().zip(all.iter_mut().skip(from)) {
        if c != '.' {
            *to = Some(c.to_string());
        }
    }
    all
}

/// The letters of a simple font's bytes, as its encoding says.
fn simple(f: &File<'_>, d: &Dict) -> Vec<Option<String>> {
    let encoding = f.get(d, "Encoding");
    let base = match &encoding {
        Obj::Dict(e) => f.get(e, "BaseEncoding"),
        e => e.clone(),
    };
    // Of the encoding only this is needed further on.
    let differs = encoding.dict().map(|e| e.get("Differences").clone());
    drop(encoding);
    let font = f.get(d, "BaseFont");
    let mut all = match base.name() {
        _ if named(&font, "Symbol") => letters(SYMBOL, 32),
        // Pictures, of which nearly all are used as a list's bullets.
        _ if named(&font, "Dingbats") || named(&font, "Wingdings") => {
            vec![Some("•".to_owned()); 256]
        }
        b"MacRomanEncoding" => letters(MAC, 128),
        b"WinAnsiEncoding" => letters(WINDOWS, 128),
        // TrueType fonts say nothing of it when they mean Windows'.
        _ if f.get(d, "Subtype").name() == b"TrueType" => letters(WINDOWS, 128),
        _ => {
            let mut all = letters(ADOBE, 161);
            for (at, c) in [(39, "’"), (96, "‘")] {
                if let Some(to) = all.get_mut(at) {
                    *to = Some(c.to_owned());
                }
            }
            all
        }
    };
    let differs = differs.map(|v| f.follow(&v));
    let mut at = 0usize;
    for v in differs.as_ref().map_or(&[][..], Obj::array) {
        if !f.work.pass(1) {
            break;
        }
        match f.follow(v) {
            Obj::Name(name) => {
                if let Some(to) = all.get_mut(at) {
                    *to = glyph(&name);
                }
                at = at.saturating_add(1);
            }
            v => at = v.size().unwrap_or(at),
        }
    }
    all
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use std::cell::Cell;

    use super::super::file::MOST;
    use super::*;

    fn table(b: &[u8]) -> Table {
        Table::read(b, &Work::new(0, &|| false))
    }

    #[test]
    fn glyph_names_say_their_letters() {
        for (name, want) in [
            ("a", Some("a")),
            ("eacute", Some("é")),
            ("uni20AC", Some("€")),
            ("u1F600", Some("😀")),
            ("f_i", Some("fi")),
            ("a.sc", Some("a")),
            ("g123", None),
            (".notdef", None),
            ("", None),
        ] {
            assert_eq!(glyph(name.as_bytes()).as_deref(), want, "{name}");
        }
    }

    #[test]
    fn the_orders_have_a_letter_for_every_byte() {
        assert_eq!(WINDOWS.chars().count(), 128);
        assert_eq!(MAC.chars().count(), 128);
        assert_eq!(ADOBE.chars().count(), 95);
        let symbol = letters(SYMBOL, 32);
        for (i, c) in [
            (97, "α"),
            (90, "Ζ"),
            (126, "∼"),
            (161, "ϒ"),
            (183, "•"),
            (192, "ℵ"),
            (213, "∏"),
            (229, "∑"),
            (242, "∫"),
        ] {
            assert_eq!(symbol.get(i).unwrap().as_deref(), Some(c));
        }
        let adobe = letters(ADOBE, 161);
        let at = |i: usize| adobe.get(i).unwrap().as_deref();
        assert_eq!(
            [at(65), at(0xAE), at(0xE1), at(0xFB)],
            [Some("A"), Some("ﬁ"), Some("Æ"), Some("ß")]
        );
        assert_eq!(
            [at(0xD0), at(0xF5), at(0xE8)],
            [Some("—"), Some("ı"), Some("Ł")]
        );
    }

    #[test]
    fn a_table_says_what_numbers_stand_for() {
        let t = table(
            b"/CIDInit /ProcSet findresource begin 1 begincodespacerange <0000> <FFFF> endcodespacerange
            2 beginbfchar <0003> <0020> <0005> <00660069> endbfchar
            2 beginbfrange <0010> <0012> <0041> <0020> <0021> [<0061> <D83DDE00>] endbfrange end",
        );
        let text = |n: u32| t.text(2, n);
        assert_eq!(text(5).as_deref(), Some("fi"));
        assert_eq!(text(0x12).as_deref(), Some("C"));
        assert_eq!(text(0x13), None);
        assert_eq!(text(0x21).as_deref(), Some("😀"));
        assert_eq!(t.length(&[0, 3, 0], 1), 2);
        // Broken ones end.
        for b in [
            "1 beginbfrange <00",
            "endbfchar endbfrange",
            "[",
            "<01> <02> endcidrange",
        ] {
            table(b.as_bytes());
        }
    }

    #[test]
    fn a_number_stands_for_a_few_letters_at_most() {
        let long = "0078".repeat(5000);
        let t = table(
            format!(
                "2 beginbfchar <01> <006600660069> <02> <{long}> endbfchar
                2 beginbfrange <03> <04> <{long}> <05> <05> [<{long}>] endbfrange"
            )
            .as_bytes(),
        );
        let x = |n: usize| Some("x".repeat(n));
        assert_eq!(t.text(1, 1).as_deref(), Some("ffi"));
        assert_eq!(t.text(1, 2), x(32));
        assert_eq!(t.text(1, 4), x(31).map(|s| s + "y"));
        assert_eq!(t.text(1, 5), x(32));
        assert_eq!(glyph("x_".repeat(5000).as_bytes()), x(32));
    }

    #[test]
    fn a_table_explains_no_more_than_so_many_numbers() {
        let one = |i: usize| format!("<{:06x}><0041>", i);
        let some = |i: usize| (i..i + 1000).map(one).collect::<String>() + "endbfchar ";
        let all: String = (0..NUMBERS + 2000).step_by(1000).map(some).collect();
        let t = table(all.as_bytes());
        assert_eq!(t.says.len(), NUMBERS);
        assert_eq!(t.text(3, 0xffff).as_deref(), Some("A"));
    }

    #[test]
    fn a_font_says_so_many_widths_at_most() {
        let asked = Cell::new(0);
        let stop = || {
            asked.set(asked.get() + 1);
            false
        };
        let work = Work::new(MOST, &stop);
        let f = File::open(b"1 0 obj<</Type/Catalog>>endobj", &work).unwrap();
        let widths = |w: &str| {
            let mut all = HashMap::new();
            let w = Lexer::new(w.as_bytes(), 0).value().unwrap();
            read_widths(&f, &w, &mut all);
            all
        };
        let all = widths("[1 [500 600] 7 9 700]");
        assert_eq!(
            all,
            [(1, 0.5), (2, 0.6), (7, 0.7), (8, 0.7), (9, 0.7)].into()
        );
        // It ends when every number may have had one, twice.
        let before = asked.get();
        let all = widths("[0 65535 500 0 65535 600 7 [700]]");
        assert_eq!((all.len(), all.get(&7)), (65536, Some(&0.6)));
        // It was asked meanwhile whether to stop, and is where there are none.
        let then = asked.get();
        assert!(then > before);
        assert!(widths(&format!("[{}]", "1[]".repeat(1 << 17))).is_empty());
        assert!(asked.get() > then);
    }
}
