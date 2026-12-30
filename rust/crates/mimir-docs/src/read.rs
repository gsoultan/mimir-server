// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! Reads the text out of plain text, Markdown, HTML, Word and PDF files.

use crate::pdf::Broken;
use crate::work::Work;
use crate::{docx, html, pdf};

/// How a document is read.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Kind {
    Text,
    Markdown,
    Html,
    Docx,
    Pdf,
    /// A recording (WAV or MP3), written down by a speech model rather than
    /// read here.
    Audio,
    /// A photo (JPG, PNG or GIF), which goes in a photo collection and is
    /// looked at by a photo search model.
    Photo,
}

/// The most text read from one file, so a small file that unpacks into a
/// huge one can't take the server's memory.
pub const MAX_TEXT: usize = 32 << 20;

impl Kind {
    /// Its name, as the server stores it.
    pub fn name(self) -> &'static str {
        match self {
            Kind::Text => "text",
            Kind::Markdown => "markdown",
            Kind::Html => "html",
            Kind::Docx => "docx",
            Kind::Pdf => "pdf",
            Kind::Audio => "audio",
            Kind::Photo => "photo",
        }
    }

    /// The kind stored under a name.
    pub fn named(name: &str) -> Option<Kind> {
        use Kind::*;
        [Text, Markdown, Html, Docx, Pdf, Audio, Photo]
            .into_iter()
            .find(|k| k.name() == name)
    }

    /// How a file is read, by its name's ending; None for one that can't
    /// be.
    pub fn of_file(name: &str) -> Option<Kind> {
        let (_, ending) = name.rsplit_once('.')?;
        Some(match ending.to_ascii_lowercase().as_str() {
            "txt" | "text" | "csv" | "tsv" | "log" | "json" | "yaml" | "yml" => Kind::Text,
            "md" | "markdown" => Kind::Markdown,
            "html" | "htm" => Kind::Html,
            "docx" => Kind::Docx,
            "pdf" => Kind::Pdf,
            "wav" | "mp3" => Kind::Audio,
            "jpg" | "jpeg" | "png" | "gif" => Kind::Photo,
            _ => return None,
        })
    }
}

/// The text of a file, its paragraphs apart by blank lines. The error says
/// in plain words what was wrong.
///
/// `stop` is asked again and again whether to give up, with an error, so
/// whoever waits for the text says how long it may take: every few
/// milliseconds for nearly any file, and about every second for one made to
/// be slow. Without it a PDF may take as long as looking through a gigabyte,
/// any other file as long as going over it a few times.
pub fn read(kind: Kind, b: &[u8], stop: &dyn Fn() -> bool) -> Result<String, String> {
    let work = Work::new(pdf::MOST, stop);
    let text = text(kind, b, &work);
    if work.stopped() {
        return Err("it takes too long; split it into smaller files and add those".into());
    }
    text
}

fn text(kind: Kind, b: &[u8], work: &Work<'_>) -> Result<String, String> {
    let text = match kind {
        Kind::Text | Kind::Markdown => plain(b)?,
        Kind::Html if b.len() > MAX_TEXT => {
            return Err(format!("it is more than {} MB", MAX_TEXT >> 20));
        }
        Kind::Html => html::text(&readable(b), work),
        Kind::Docx => docx::text(b, work)?,
        Kind::Pdf => of_pdf(b, work)?,
        Kind::Audio | Kind::Photo => return Err("docread: unknown kind".into()),
    };
    let text = tidy(&text, work);
    if text.trim().is_empty() {
        return Err("there is no text in it".into());
    }
    Ok(text)
}

fn too_long<T>() -> Result<T, String> {
    Err(format!("it holds more than {} MB of text", MAX_TEXT >> 20))
}

/// b without the bytes that aren't UTF-8.
pub fn readable(b: &[u8]) -> String {
    b.utf8_chunks().map(|c| c.valid()).collect()
}

fn plain(b: &[u8]) -> Result<String, String> {
    let Ok(s) = std::str::from_utf8(b) else {
        return Err("it isn't UTF-8 text".into());
    };
    let s = s.strip_prefix('\u{feff}').unwrap_or(s);
    if s.len() > MAX_TEXT {
        return too_long();
    }
    Ok(s.to_owned())
}

fn of_pdf(b: &[u8], work: &Work<'_>) -> Result<String, String> {
    // One byte more than may be tells a text that is cut from one that fits.
    let pages = pdf::pages_within(b, MAX_TEXT + 1, work).map_err(|e| match e {
        Broken::Password => "it is a PDF with a password",
        Broken::Unreadable => "it isn't a readable PDF",
    })?;
    if pages.iter().map(String::len).sum::<usize>() > MAX_TEXT {
        return too_long();
    }
    let text = pages.join("\n\n");
    if text.trim().is_empty() {
        let why = "its pages have no text to read, as in a scan; only PDFs with text can be read";
        return Err(why.into());
    }
    Ok(text)
}

/// Makes line ends plain, drops control characters and the spaces at the
/// ends of lines, and keeps at most one blank line between paragraphs. It
/// goes as far as there is work left for it.
fn tidy(s: &str, work: &Work<'_>) -> String {
    let mut out = String::with_capacity(s.len());
    let mut gap = false;
    // \r\n ends one line; the empty one it makes too is only a gap where
    // there was one.
    let s = s.replace("\r\n", "\n");
    for line in s.split(['\n', '\r']) {
        if !work.pass(line.len() + 1) {
            break;
        }
        let start = out.len();
        for c in line.chars() {
            match c {
                '\u{a0}' => out.push(' '),
                '\t' => out.push('\t'),
                c if c.is_control() => {}
                c => out.push(c),
            }
        }
        let whole = out.get(start..).unwrap_or_default();
        let kept = whole.trim_end().len();
        out.truncate(start + kept);
        if kept == 0 {
            gap = start > 0;
            continue;
        }
        if gap {
            out.insert(start, '\n');
            gap = false;
        }
        out.push('\n');
    }
    out
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use std::cell::Cell;

    use super::*;
    use crate::docx::tests::zip;

    fn read(kind: Kind, b: &[u8]) -> Result<String, String> {
        super::read(kind, b, &|| false)
    }

    #[test]
    fn a_file_is_read_by_its_ending() {
        for (name, want) in [
            ("a.TXT", Some(Kind::Text)),
            ("notes.md", Some(Kind::Markdown)),
            ("page.htm", Some(Kind::Html)),
            ("Policy.docx", Some(Kind::Docx)),
            ("x.pdf", Some(Kind::Pdf)),
            ("photo.png", Some(Kind::Photo)),
            ("call.WAV", Some(Kind::Audio)),
            ("a.mp3", Some(Kind::Audio)),
            ("p.jpeg", Some(Kind::Photo)),
            ("p.webp", None),
            ("clip.webm", None),
            ("noext", None),
        ] {
            assert_eq!(Kind::of_file(name), want, "{name}");
            assert_eq!(want.and_then(|k| Kind::named(k.name())), want);
        }
    }

    #[test]
    fn plain_text_is_tidied() {
        let b = "\u{feff}line one\r\nline two\r\n\r\n\r\n\r\nnext\0 para  \n";
        assert_eq!(
            read(Kind::Text, b.as_bytes()).unwrap(),
            "line one\nline two\n\nnext para\n"
        );
        assert_eq!(
            read(Kind::Text, b"\n\n a\xc2\xa0b\rc").unwrap(),
            " a b\nc\n"
        );
        assert!(read(Kind::Text, &[0xff, 0xfe, 0]).is_err());
        assert!(read(Kind::Text, b"  \n\n ").is_err());
        assert!(read(Kind::Photo, b"x").is_err());
    }

    #[test]
    fn a_page_gives_its_own_text() {
        let page = "<html><head><title>Returns</title><style>p{color:red}</style></head>
<body><h1>Returns</h1><p>Items can be returned within <b>30&nbsp;days</b> &amp; no later.</p><script>alert('<p>1</p>')</script><ul><li>Keep the receipt</li></ul></body></html>";
        let got = read(Kind::Html, page.as_bytes()).unwrap();
        assert_eq!(
            got,
            "Returns\n\nReturns\n\nItems can be returned within 30 days & no later.\n\nKeep the receipt\n"
        );
    }

    #[test]
    fn whoever_waits_for_it_may_give_up() {
        let n = 200_000;
        let words = "<w:r/>".repeat(n);
        let words = format!("<w:p xmlns:w='w'>{words}<w:t>x</w:t></w:p>");
        let page = "q Q ".repeat(n) + "(x)Tj";
        let pdf = format!(
            "1 0 obj<</Type/Catalog/Pages 2 0 R>>endobj
            2 0 obj<</Kids[3 0 R]>>endobj
            3 0 obj<</Contents 4 0 R>>endobj
            4 0 obj<<>>stream\n{page}\nendstream endobj"
        );
        for (kind, b) in [
            (Kind::Text, "x\n".repeat(n).into_bytes()),
            (Kind::Html, ("<b>".repeat(n) + "x").into_bytes()),
            (
                Kind::Docx,
                zip("word/document.xml", words.as_bytes(), false),
            ),
            (Kind::Pdf, pdf.into_bytes()),
        ] {
            let asked = Cell::new(0);
            let read_for = |looks: usize| {
                asked.set(0);
                let stop = || {
                    asked.set(asked.get() + 1);
                    asked.get() > looks
                };
                super::read(kind, &b, &stop)
            };
            assert!(read_for(usize::MAX).unwrap().starts_with("x\n"));
            // It was asked all along, and ends whenever it is told to.
            let all = asked.get();
            assert!(all > 3, "{kind:?} asked {all} times");
            for looks in [0, all / 2, all - 1] {
                let why = read_for(looks).unwrap_err();
                assert!(why.starts_with("it takes too long;"), "{kind:?}: {why}");
                assert_eq!(asked.get(), looks + 1, "{kind:?}");
            }
        }
    }
}
