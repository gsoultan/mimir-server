// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! The texts a workbook's cells share, kept one after another in one
//! string: a big workbook has millions of short ones.

use super::schema::{decode_each, decode_element, Fail, Node};
use super::xml::{Decoder, Tok};
use super::{tables, transitional, zip::Zip, Bad};

const PART: &str = "xl/sharedStrings.xml";
/// excelize's `StreamChunkSize`: a bigger part it unpacks to a file, and
/// reads more leniently.
const LARGE: u64 = 16 << 20;
/// The most the texts take, and how many there may be.
const MOST_BYTES: usize = 256 << 20;
const MOST_TEXTS: usize = 16 << 20;

#[derive(Default)]
pub struct Texts {
    all: String,
    /// Where each text ends.
    ends: Vec<usize>,
}

/// excelize's `bstrUnmarshal`: `_xHHHH_` escapes read as characters.
fn unescaped(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut rest = s;
    while let Some(at) = rest.find("_x") {
        let (before, escape) = rest.split_at(at);
        out.push_str(before);
        let hex = escape
            .get(2..6)
            .filter(|h| h.bytes().all(|b| b.is_ascii_hexdigit()));
        match hex.filter(|_| escape.as_bytes().get(6) == Some(&b'_')) {
            Some(hex) => {
                // Half of a surrogate pair reads as nothing.
                out.extend(u32::from_str_radix(hex, 16).ok().and_then(char::from_u32));
                rest = escape.get(7..).unwrap_or_default();
            }
            None => {
                out.push('_');
                rest = escape.get(1..).unwrap_or_default();
            }
        }
    }
    out.push_str(rest);
    out
}

/// The text of an item: its own, and that of its runs (`xlsxSI.String`).
pub fn text_of(item: &Node) -> String {
    let own = item.node("T").into_iter();
    let runs = item.nodes("R").filter_map(|r| r.node("T"));
    let all: String = own.chain(runs).filter_map(|t| t.str("Val")).collect();
    unescaped(&all)
}

impl Texts {
    /// The workbook's texts. Errors that Go returns are returned as Go
    /// writes them.
    pub fn read(zip: &Zip<'_>) -> Result<Texts, Bad> {
        let mut texts = Texts::default();
        if zip.size(PART) > LARGE {
            texts.read_large(zip).map_err(|f| Bad(f.to_string()))?;
            return Ok(texts);
        }
        let part = zip.part(PART).map_err(|e| Bad(e.to_string()))?;
        match decode_each(&transitional(part), tables::SST, "SI", |t| texts.add(&t)) {
            Err(f) if !f.is_eof() => Err(Bad(f.to_string())),
            _ => Ok(texts),
        }
    }

    /// excelize's `getFromStringItem`, which takes every item it finds and
    /// stops without a word where the part breaks.
    fn read_large(&mut self, zip: &Zip<'_>) -> Result<(), Fail> {
        let mut d = Decoder::of(zip.pieces(PART)?);
        while let Ok(token) = d.token() {
            let Tok::Start(start) = token else {
                continue;
            };
            if start.name.local != "si" {
                continue;
            }
            let mut item = Node::default();
            match decode_element(&mut d, tables::SI, &start, &mut item) {
                Err(f) if f.refusal().is_some() => return Err(f),
                _ => self.add(&item)?,
            }
        }
        match d.refusal() {
            Some(why) => Err(Fail::refused(why)),
            None => Ok(()),
        }
    }

    fn add(&mut self, item: &Node) -> Result<(), Fail> {
        self.all.push_str(&text_of(item));
        self.ends.push(self.all.len());
        if self.all.len() > MOST_BYTES || self.ends.len() > MOST_TEXTS {
            return Err(Fail::refused("it holds too many different texts"));
        }
        Ok(())
    }

    pub fn get(&self, i: usize) -> Option<&str> {
        let end = *self.ends.get(i)?;
        let start = match i.checked_sub(1) {
            Some(before) => *self.ends.get(before)?,
            None => 0,
        };
        self.all.get(start..end)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_escapes_as_excelize_does() {
        for (text, want) in [
            ("a_x0041_b", "aAb"),
            ("_x005F_x0041_", "_x0041_"),
            ("_xD800_x", "x"),
            ("_x00e9_", "é"),
            ("_x00e", "_x00e"),
            ("__x0041_", "_A"),
            ("_x004é_", "_x004é_"),
            ("plain", "plain"),
        ] {
            assert_eq!(unescaped(text), want);
        }
    }

    #[test]
    fn keeps_texts_apart() {
        let mut texts = Texts::default();
        for t in ["one", "", "three"] {
            texts.all.push_str(t);
            texts.ends.push(texts.all.len());
        }
        assert_eq!(texts.get(0), Some("one"));
        assert_eq!(texts.get(1), Some(""));
        assert_eq!(texts.get(2), Some("three"));
        assert_eq!(texts.get(3), None);
    }
}
