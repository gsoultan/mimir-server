// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! The text of a Word document: a ZIP file with the text in one XML file.

use crate::html::letters;
use crate::pdf::inflate;
use crate::read::{readable, MAX_TEXT};
use crate::work::Work;

fn number<const N: usize>(b: &[u8], at: usize) -> Option<usize> {
    let b = b.get(at..at.checked_add(N)?)?;
    Some(b.iter().rev().fold(0, |v, &c| v << 8 | usize::from(c)))
}

/// Unpacks the file called name from a ZIP, to at most most bytes.
fn unzip(b: &[u8], name: &str, most: usize) -> Option<Vec<u8>> {
    // The list of files is at the end, before a comment of at most 64 KiB.
    let from = b.len().saturating_sub(22 + 0xffff);
    let tail = b.get(from..)?;
    let end = tail.windows(4).rposition(|w| w == b"PK\x05\x06")?;
    let files = number::<2>(tail, end + 10)?;
    let mut at = number::<4>(tail, end + 16)?;
    let mut found = None;
    for _ in 0..files {
        if b.get(at..at.checked_add(4)?)? != b"PK\x01\x02" {
            break;
        }
        let len = |i| number::<2>(b, at + i);
        let (named, extra, comment) = (len(28)?, len(30)?, len(32)?);
        if b.get(at + 46..at + 46 + named)? == name.as_bytes() {
            found = Some((len(10)?, number::<4>(b, at + 20)?, number::<4>(b, at + 42)?));
        }
        at += 46 + named + extra + comment;
    }
    let (how, packed, start) = found?;
    if b.get(start..start.checked_add(4)?)? != b"PK\x03\x04" {
        return None;
    }
    let data = start + 30 + number::<2>(b, start + 26)? + number::<2>(b, start + 28)?;
    let raw = b.get(data..data.checked_add(packed)?)?;
    match how {
        0 => raw.get(..raw.len().min(most)).map(<[u8]>::to_vec),
        8 => Some(inflate(raw, false, most)),
        _ => None,
    }
}

pub fn text(b: &[u8], work: &Work<'_>) -> Result<String, String> {
    let Some(xml) = unzip(b, "word/document.xml", MAX_TEXT) else {
        return Err("it isn't a Word document".into());
    };
    words(&readable(&xml), work).ok_or_else(|| "it isn't a readable Word document".into())
}

/// The text of a Word document's XML; None when it breaks off or there is no
/// work left for it. Nothing is looked at twice, so it takes as long as the
/// XML is.
fn words(xml: &str, work: &Work<'_>) -> Option<String> {
    let mut out = String::new();
    let mut inside = false;
    let mut open = 0usize;
    let mut rest = xml;
    while let Some(i) = rest.find('<') {
        if !work.pass(i + 1) {
            return None;
        }
        if inside {
            letters(rest.get(..i)?, &mut out);
        }
        let tag = rest.get(i + 1..)?;
        for (start, end) in [("!--", "-->"), ("![CDATA[", "]]>"), ("?", "?>"), ("!", ">")] {
            if let Some(body) = tag.strip_prefix(start) {
                let (body, after) = body.split_once(end)?;
                if inside && start == "![CDATA[" {
                    out.push_str(body);
                }
                rest = after;
                break;
            }
        }
        if tag.starts_with(['!', '?']) {
            continue;
        }
        let end = tag_end(tag)?;
        let (tag, after) = (tag.get(..end)?, tag.get(end + 1..)?);
        rest = after;
        let (closing, tag) = match tag.strip_prefix('/') {
            Some(t) => (true, t),
            None => (false, tag),
        };
        let alone = tag.ends_with('/');
        let name = tag.split(|c: char| c.is_whitespace() || c == '/').next()?;
        let name = name.rsplit(':').next()?;
        if !closing {
            match name {
                "t" => inside = true,
                "tab" => out.push('\t'),
                "br" | "cr" => out.push('\n'),
                "tc" => out.push(' '),
                _ => {}
            }
            open += 1;
        }
        if closing || alone {
            match name {
                "t" => inside = false,
                "p" => out.push_str("\n\n"),
                _ => {}
            }
            open = open.checked_sub(1)?;
        }
    }
    (open == 0).then_some(out)
}

/// Where the > that ends a tag is; one in quotes doesn't.
fn tag_end(s: &str) -> Option<usize> {
    let mut quote = None;
    s.char_indices().find_map(|(i, c)| {
        match (quote, c) {
            (Some(q), c) if c == q => quote = None,
            (None, '"' | '\'') => quote = Some(c),
            (None, '>') => return Some(i),
            _ => {}
        }
        None
    })
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
pub mod tests {
    use std::io::Write;

    use super::*;

    fn text(b: &[u8]) -> Result<String, String> {
        super::text(b, &Work::new(0, &|| false))
    }

    /// A ZIP of one file.
    pub fn zip(name: &str, body: &[u8], pack: bool) -> Vec<u8> {
        let packed = if pack {
            let mut z =
                flate2::write::DeflateEncoder::new(Vec::new(), flate2::Compression::default());
            z.write_all(body).unwrap();
            z.finish().unwrap()
        } else {
            body.to_vec()
        };
        let how: u16 = if pack { 8 } else { 0 };
        let mut both = Vec::new();
        both.extend([20, 0, 0, 0]);
        both.extend(how.to_le_bytes());
        both.extend([0; 8]);
        both.extend((packed.len() as u32).to_le_bytes());
        both.extend((body.len() as u32).to_le_bytes());
        both.extend((name.len() as u16).to_le_bytes());
        both.extend([0, 0]);
        let mut out = b"PK\x03\x04".to_vec();
        out.extend(&both);
        out.extend(name.as_bytes());
        out.extend(&packed);
        let list = out.len() as u32;
        out.extend(b"PK\x01\x02\x14\x00");
        out.extend(&both);
        out.extend([0; 14]);
        out.extend(name.as_bytes());
        let size = out.len() as u32 - list;
        out.extend(b"PK\x05\x06\0\0\0\0\x01\0\x01\0");
        out.extend(size.to_le_bytes());
        out.extend(list.to_le_bytes());
        out.extend([0, 0]);
        out
    }

    const XML: &str = r#"<?xml version="1.0"?><w:document xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main"><w:body>
<w:p><w:r><w:t>Refund policy</w:t></w:r></w:p>
<w:p/><w:p><w:r><w:t xml:space="preserve">Damaged items are </w:t></w:r><w:r><w:t>refunded &amp; <![CDATA[<paid>]]> in full.</w:t></w:r></w:p>
</w:body></w:document>"#;

    #[test]
    fn a_word_document_is_read() {
        let want = "Refund policy\n\n\n\nDamaged items are refunded & <paid> in full.\n\n";
        for pack in [false, true] {
            let b = zip("word/document.xml", XML.as_bytes(), pack);
            assert_eq!(text(&b).unwrap(), want);
            // However it is cut or changed, it is read or refused.
            for i in 0..b.len() {
                let _ = text(b.get(..i).unwrap());
                let mut c = b.clone();
                *c.get_mut(i).unwrap() ^= 0x55;
                let _ = text(&c);
            }
        }
        assert!(text(b"not a zip").is_err());
        assert!(text(&zip("other.xml", b"", false)).is_err());
        let cut = XML.split_at(XML.len() - 30).0;
        assert_eq!(
            text(&zip("word/document.xml", cut.as_bytes(), true)).unwrap_err(),
            "it isn't a readable Word document"
        );
    }
}
