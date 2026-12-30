// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! Reads documents made by other programs, whole and broken.
#![allow(clippy::unwrap_used)]

use std::time::{Duration, Instant};

use mimir_docs::{pdf, split, Kind};

/// The text of a file, however long that takes.
fn read(kind: Kind, b: &[u8]) -> Result<String, String> {
    mimir_docs::read(kind, b, &|| false)
}

fn file(name: &str) -> Vec<u8> {
    let dir = concat!(env!("CARGO_MANIFEST_DIR"), "/testdata/");
    std::fs::read(format!("{dir}{name}")).unwrap()
}

/// A one-page PDF that shows lines of text, with its objects listed at the
/// end or, broken, without that list.
fn page_of(lines: &[&str], listed: bool) -> Vec<u8> {
    let mut page = String::from("BT /F1 12 Tf 72 720 Td 14 TL\n");
    for l in lines {
        page.push_str(&format!("({l}) Tj T*\n"));
    }
    page.push_str("ET");
    let font = "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>";
    drawn(&page, &[font.to_owned()], listed)
}

fn stream(b: &str) -> String {
    format!("<< /Length {} >>\nstream\n{b}\nendstream", b.len())
}

/// A PDF of one page, drawn by page with the font F1, which is object 5: the
/// first of more objects.
fn drawn(page: &str, more: &[String], listed: bool) -> Vec<u8> {
    let mut all = vec![
        "<< /Type /Catalog /Pages 2 0 R >>".to_owned(),
        "<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_owned(),
        "<< /Type /Page /Parent 2 0 R /Contents 4 0 R /Resources << /Font << /F1 5 0 R >> >> >>"
            .to_owned(),
        stream(page),
    ];
    all.extend_from_slice(more);
    let mut out = "%PDF-1.4\n".to_owned();
    let mut list = String::from("0000000000 65535 f \n");
    for (i, o) in all.iter().enumerate() {
        list.push_str(&format!("{:010} 00000 n \n", out.len()));
        out.push_str(&format!("{} 0 obj\n{o}\nendobj\n", i + 1));
    }
    let (at, n) = (out.len(), all.len() + 1);
    if listed {
        out.push_str(&format!(
            "xref\n0 {n}\n{list}trailer\n<< /Size {n} /Root 1 0 R >>\nstartxref\n{at}\n%%EOF\n"
        ));
    }
    out.into_bytes()
}

#[test]
fn a_small_pdf_is_read_with_and_without_its_list() {
    for listed in [true, false] {
        let b = page_of(&["Opening hours", "We open at nine."], listed);
        assert_eq!(
            read(Kind::Pdf, &b).unwrap(),
            "Opening hours\nWe open at nine.\n"
        );
    }
    let whole = page_of(&[], true);
    for bad in [&b"%PDF-1.4\ngarbage"[..], b""] {
        assert_eq!(read(Kind::Pdf, bad).unwrap_err(), "it isn't a readable PDF");
    }
    assert!(read(Kind::Pdf, whole.get(..200).unwrap()).is_err());
    assert!(read(Kind::Pdf, &whole)
        .unwrap_err()
        .starts_with("its pages have no text"));
}

#[test]
fn what_other_programs_write_is_read() {
    let hours = "Opening hours\nWe open at nine.\n";
    for (name, want) in [
        ("sealed-rc4-128.pdf", hours),
        ("sealed-aes-256.pdf", hours),
        (
            "browser.pdf",
            "Office naïve “café” €45\n\nРусский 日本\n\nOne\n",
        ),
        (
            "odd.pdf",
            "Inside a form\n\nTurned text here\nand more of it\n\nspaced out letters
wide words here\nnarrow words here\n\nFake bold\n\neach word placed alone on its line\n\n•••\n",
        ),
    ] {
        assert_eq!(read(Kind::Pdf, &file(name)).unwrap(), want, "{name}");
    }
    let locked = read(Kind::Pdf, &file("locked.pdf"));
    assert_eq!(locked.unwrap_err(), "it is a PDF with a password");
}

/// A font whose B stands for five thousand letters, as each way of saying it
/// allows, takes no more memory for each B a page shows than a ligature may.
#[test]
fn a_letter_says_no_more_than_a_few() {
    let table = format!(
        "2 beginbfchar <41> <006600660069> <42> <{}> endbfchar",
        "0078".repeat(5000)
    );
    let named = format!(
        "<< /Type /Font /Subtype /Type1 /Encoding << /Differences [65 /f_f_i /{}x] >> >>",
        "x_".repeat(4999)
    );
    let told = "<< /Type /Font /Subtype /Type1 /ToUnicode 6 0 R >>".to_owned();
    for more in [vec![told, stream(&table)], vec![named]] {
        let page = format!("/F1 12 Tf ({}) Tj", "AB".repeat(1000));
        let text = read(Kind::Pdf, &drawn(&page, &more, true)).unwrap();
        assert_eq!(
            text,
            ("ffi".to_owned() + &"x".repeat(32)).repeat(1000) + "\n"
        );
    }
}

/// However a page shows its text, no more of it is made than is wanted.
#[test]
fn a_page_ends_where_the_text_wanted_does() {
    let font = "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>".to_owned();
    let line = "All work and no play. ".repeat(10);
    for page in [
        format!("({}) Tj", line.repeat(100)),
        format!("[{}] TJ", format!("({line}) 5 ").repeat(100)),
        format!("({line}) Tj 0 -20 Td ").repeat(100),
    ] {
        let b = drawn(
            &format!("/F1 9 Tf {page}"),
            std::slice::from_ref(&font),
            true,
        );
        let text = |most: usize| pdf::pages(&b, most).unwrap_or_default().concat();
        let whole = text(1 << 20);
        assert!(whole.len() >= 22_000);
        for most in [1, 100, 5000] {
            let cut = text(most);
            assert!(whole.starts_with(&cut));
            assert!((most..=most + 2).contains(&cut.len()), "{}", cut.len());
        }
    }
}

/// Three hundred thousand letters that say 128 bytes each.
#[test]
fn a_small_file_of_too_much_text_is_refused() {
    let table = format!("1 beginbfchar <41> <{}> endbfchar", "D83DDE00".repeat(32));
    let font = "<< /Type /Font /Subtype /Type1 /ToUnicode 6 0 R >>".to_owned();
    let page = format!("/F1 12 Tf ({}) Tj", "A".repeat(300_000));
    let b = drawn(&page, &[font, stream(&table)], true);
    let why = read(Kind::Pdf, &b).unwrap_err();
    assert_eq!(why, "it holds more than 32 MB of text");
}

/// Numbers no font has are read like any other.
#[test]
fn a_font_with_odd_numbers_is_read() {
    let font = "<< /Type /Font /Subtype /Type1 /FirstChar 4294967295 /Widths [500 500] >>";
    let b = drawn("/F1 12 Tf (Hello) Tj", &[font.to_owned()], true);
    assert_eq!(read(Kind::Pdf, &b).unwrap(), "Hello\n");
}

/// The next number of a splitmix64 sequence.
fn next(seed: &mut u64) -> u64 {
    *seed = seed.wrapping_add(0x9e37_79b9_7f4a_7c15);
    let z = (*seed ^ (*seed >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
    let z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
    z ^ (z >> 31)
}

/// However a file is broken, reading it ends, with a text or an error.
/// FUZZ sets how many of each kind are tried.
#[test]
fn broken_files_do_no_harm() {
    let rounds = std::env::var("FUZZ")
        .ok()
        .and_then(|n| n.parse().ok())
        .unwrap_or(400);
    let page =
        b"<html><title>x</title><p>One &amp; two<table><tr><td a='>'>3</td></table><!-- c -->";
    let all = [
        (
            Kind::Pdf,
            page_of(&["Opening hours", "We open at nine."], true),
        ),
        (Kind::Pdf, file("odd.pdf")),
        (Kind::Pdf, file("browser.pdf")),
        (Kind::Pdf, file("sealed-rc4-128.pdf")),
        (Kind::Pdf, file("sealed-aes-256.pdf")),
        (Kind::Html, page.to_vec()),
        (Kind::Markdown, b"# One\n\nTwo\n\n# Three".to_vec()),
    ];
    // Words that mean something to a reader, so that changes go deep.
    let words: [&[u8]; 16] = [
        b"<<",
        b">>",
        b"[",
        b"]",
        b"(",
        b")",
        b"4 0 R",
        b"99999999999",
        b"-1",
        b"/Kids",
        b"/Prev",
        b"/W",
        b"/Parent 3 0 R",
        b"q",
        b"stream\n",
        b"<",
    ];
    let mut seed = 1;
    let mut slowest = Duration::ZERO;
    for (kind, whole) in &all {
        for round in 0..rounds {
            let mut b = whole.clone();
            for _ in 0..=next(&mut seed) % 8 {
                let at = (next(&mut seed) as usize) % (b.len() + 1);
                let to = (at + (next(&mut seed) as usize) % 24).min(b.len());
                match next(&mut seed) % 6 {
                    0 => b.truncate(at),
                    1 => drop(b.drain(at..to)),
                    2 => {
                        let word = words.get((next(&mut seed) % 16) as usize).unwrap();
                        b.splice(at..to, word.iter().copied());
                    }
                    3 => {
                        let part = b.get(at..to).unwrap().to_vec();
                        let from = (next(&mut seed) as usize) % (b.len() + 1);
                        b.splice(from..from, part);
                    }
                    _ => {
                        if let Some(x) = b.get_mut(at) {
                            *x = next(&mut seed) as u8;
                        }
                    }
                }
            }
            let start = Instant::now();
            if let Ok(text) = read(*kind, &b) {
                split(&text, *kind, 1000);
            }
            let took = start.elapsed();
            assert!(
                took < Duration::from_secs(20),
                "{kind:?}, round {round}: {took:?}"
            );
            slowest = slowest.max(took);
        }
    }
    println!("the slowest took {slowest:?}");
}
