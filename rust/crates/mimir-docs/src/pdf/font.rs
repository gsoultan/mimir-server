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
use super::object::{Dict, Lexer, Obj, Token};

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
    let parts: Option<String> = name.split('_').map(one).collect();
    parts.filter(|s| !s.is_empty())
}

/// What a table of a file says each number stands for (a CMap).
#[derive(Debug, Default)]
struct Table {
    /// How many bytes a number has: a length, its lowest and its highest.
    spaces: Vec<(usize, u32, u32)>,
    /// By length and lowest number: the highest, and what the lowest is.
    says: BTreeMap<(usize, u32), (u32, Said)>,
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

pub fn utf16(b: &[u8]) -> String {
    let units = b.chunks(2).map(|p| match p {
        [h, l] => u16::from_be_bytes([*h, *l]),
        // One byte alone, as some write a plain letter.
        [c] => u16::from(*c),
        _ => 0,
    });
    char::decode_utf16(units).filter_map(Result::ok).collect()
}

impl Table {
    fn read(b: &[u8]) -> Table {
        let mut t = Table::default();
        let mut l = Lexer::new(b, 0);
        let mut args: Vec<Obj> = Vec::new();
        loop {
            match l.value() {
                Ok(v) => {
                    // No list of a table is longer than 100 of three.
                    if args.len() < 1 << 16 {
                        args.push(v);
                    }
                    continue;
                }
                Err(Token::End) => return t,
                Err(Token::Word(w)) => t.take(w, &args),
                Err(_) => {}
            }
            args.clear();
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
                        self.says.insert((code.len(), n), (n, said));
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
                                let text = Said::Text(utf16(to.bytes()));
                                self.says.insert((len, n), (n, text));
                            }
                        }
                        to => {
                            let text = Said::Text(utf16(to.bytes()));
                            self.says.insert((len, lo), (hi, text));
                        }
                    }
                }
            }
            b"endcidrange" => {
                for [lo, hi, to] in args.as_chunks::<3>().0 {
                    let to = Said::Glyph(to.size().map_or(0, |n| n as u32));
                    let hi = big_endian(hi.bytes());
                    self.says
                        .insert((lo.bytes().len(), big_endian(lo.bytes())), (hi, to));
                }
            }
            b"endcidchar" => {
                for [code, to] in args.as_chunks::<2>().0 {
                    let n = big_endian(code.bytes());
                    let to = Said::Glyph(to.size().map_or(0, |n| n as u32));
                    self.says.insert((code.bytes().len(), n), (n, to));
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
        }
    }

    pub fn read(f: &File<'_>, d: &Dict) -> Font {
        let to_text = f.stream(d.get("ToUnicode")).map(|b| Table::read(&b));
        let to_text = to_text.filter(|t| !t.says.is_empty());
        if f.get(d, "Subtype").name() == b"Type0" {
            return Font::composite(f, d, to_text);
        }
        let name = f.get(d, "BaseFont");
        let name = String::from_utf8_lossy(name.name()).into_owned();
        let mut widths = HashMap::new();
        let first = f.get(d, "FirstChar").size().unwrap_or(0) as u32;
        // A Type 3 font is drawn in units of its own.
        let own = f.get(d, "FontMatrix");
        let unit = own.array().first().and_then(Obj::num);
        let unit = unit.filter(|u| *u > 0.0).unwrap_or(0.001) as f32;
        for (i, w) in f.get(d, "Widths").array().iter().enumerate().take(256) {
            if let Some(w) = f.follow(w).num() {
                widths.insert(first + i as u32, w as f32 * unit);
            }
        }
        let about = f.get(d, "FontDescriptor");
        let missing = about.dict().and_then(|d| f.get(d, "MissingWidth").num());
        let mut usual = missing.unwrap_or(0.0) as f32 * unit;
        if widths.is_empty() {
            let fixed = name.contains("Courier") || name.contains("Mono");
            widths = match () {
                () if fixed => HashMap::new(),
                () if name.contains("Times") => guess(0.9),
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
        }
    }

    fn composite(f: &File<'_>, d: &Dict, to_text: Option<Table>) -> Font {
        let encoding = f.get(d, "Encoding");
        let name = String::from_utf8_lossy(encoding.name()).into_owned();
        let plain = if name.contains("UCS2") || name.contains("UTF16") {
            Plain::Utf16
        } else {
            Plain::Glyphs
        };
        let codes = match encoding {
            Obj::Stream(_) => f.stream(d.get("Encoding")).map(|b| Table::read(&b)),
            _ => None,
        };
        let mut widths = HashMap::new();
        let mut usual = 1.0;
        let below = f.get(d, "DescendantFonts");
        let below = below.array().first().map(|v| f.follow(v));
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
        }
    }

    /// What the bytes of a text show, letter by letter.
    pub fn show(&self, b: &[u8], mut each: impl FnMut(Shown)) {
        let Some(plain) = self.composite else {
            for &c in b {
                let n = u32::from(c);
                let told = self.told(1, n);
                each(Shown {
                    text: told.or_else(|| self.letters.get(usize::from(c))?.clone()),
                    width: self.width(n),
                    space: c == b' ',
                });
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
            each(Shown {
                text: told.or_else(|| (plain == Plain::Utf16).then(|| utf16(code))),
                width: self.width(glyph.unwrap_or(n)),
                space: code == b" ",
            });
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

/// The widths of a composite font: `first [w w w]` and `first last w`.
fn read_widths(f: &File<'_>, w: &Obj, widths: &mut HashMap<u32, f32>) {
    let mut all = w.array().iter();
    while let (Some(first), Some(next)) = (all.next(), all.next()) {
        let Some(first) = f.follow(first).size().map(|n| n as u32) else {
            return;
        };
        let mut put = |i: u32, w: &Obj| {
            if let (Some(w), true) = (w.num(), widths.len() < 1 << 17) {
                widths.insert(first.saturating_add(i), w as f32 / 1000.0);
            }
        };
        match f.follow(next) {
            Obj::Array(each) => {
                for (w, i) in each.iter().zip(0..) {
                    put(i, &f.follow(w));
                }
            }
            last => {
                let (Some(last), Some(w)) = (last.size(), all.next()) else {
                    return;
                };
                let w = f.follow(w);
                let n = (last as u32).saturating_sub(first).min(1 << 16);
                for i in 0..=n {
                    put(i, &w);
                }
            }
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
    let font = f.get(d, "BaseFont");
    let font = String::from_utf8_lossy(font.name()).into_owned();
    let mut all = match base.name() {
        _ if font.contains("Symbol") => letters(SYMBOL, 32),
        // Pictures, of which nearly all are used as a list's bullets.
        _ if font.contains("Dingbats") || font.contains("Wingdings") => {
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
    let differs = encoding.dict().map(|e| f.get(e, "Differences"));
    let mut at = 0usize;
    for v in differs.as_ref().map_or(&[][..], Obj::array) {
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
    use super::*;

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
        let t = Table::read(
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
            Table::read(b.as_bytes());
        }
    }
}
