// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! The checks against excelize itself: what it said of the same values and
//! the same workbooks, kept in testdata. Temporary Go tests over excelize
//! v2.11.1 wrote the answers.

use std::io::Read;

use base64::Engine;
use serde::de::DeserializeOwned;
use serde::Deserialize;

use super::{codes, numfmt, workbook_csv, Bad};

fn answers<T: DeserializeOwned>(name: &str) -> T {
    let kept = format!("{}/testdata/{name}.json.gz", env!("CARGO_MANIFEST_DIR"));
    // A longer list than the one kept can be checked too.
    let path = std::env::var(format!("GO_{}", name.to_uppercase())).unwrap_or(kept);
    let packed = std::fs::read(&path).unwrap();
    let mut json = Vec::new();
    flate2::read::GzDecoder::new(&packed[..])
        .read_to_end(&mut json)
        .unwrap();
    serde_json::from_slice(&json).unwrap()
}

/// Shows the first differences, and fails when there are any.
fn none_differ(what: &str, wrong: &[String], of: usize) {
    let first = wrong.iter().take(60).cloned().collect::<Vec<_>>();
    assert!(
        wrong.is_empty(),
        "{} of {of} {what} differ:\n{}",
        wrong.len(),
        first.join("\n")
    );
}

#[derive(Deserialize)]
struct Value {
    v: String,
    /// Whether the cell holds a number.
    n: bool,
}

/// Whether a value is so far off that Go's dates run over, and this
/// server leaves it a number.
fn too_far(sections: &[codes::Section], value: &str) -> bool {
    let dated = |s: &codes::Section| s.items.iter().any(|t| numfmt::is_date(t.kind));
    let far = |n: f64| !n.is_finite() || n.abs() > 1e14;
    sections.iter().any(dated) && value.parse().is_ok_and(far)
}

/// Every format with every value, in both of Excel's calendars.
#[derive(Deserialize)]
struct Formats {
    formats: Vec<String>,
    values: Vec<Value>,
    shown: Vec<Vec<String>>,
    /// Null where the calendar makes no difference.
    since1904: Vec<Option<Vec<String>>>,
}

#[test]
fn numbers_and_dates_are_shown_as_excelize_shows_them() {
    let all: Formats = answers("excel_formats");
    let (mut wrong, mut of) = (Vec::new(), 0);
    for (i, code) in all.formats.iter().enumerate() {
        let sections = codes::parse(code);
        let later = all.since1904[i].as_ref().unwrap_or(&all.shown[i]);
        for (since1904, want) in [(false, &all.shown[i]), (true, later)] {
            for (v, want) in all.values.iter().zip(want) {
                // Where excelize panics or never ends, nothing is kept.
                if want == "\0" || too_far(&sections, &v.v) {
                    continue;
                }
                of += 1;
                let got = numfmt::show(&sections, &v.v, since1904, v.n);
                if got != *want {
                    wrong.push(format!(
                        "{code:?} {:?} {since1904}: {got:?} not {want:?}",
                        v.v
                    ));
                }
            }
        }
    }
    none_differ("values", &wrong, of);
}

/// The names of months and days in every language excelize knows.
#[test]
fn every_language_names_its_months_and_days() {
    let all: std::collections::BTreeMap<String, String> = answers("excel_languages");
    let mut wrong = Vec::new();
    for (id, want) in &all {
        let sections = codes::parse(&format!("[$-{id}]mmm|mmmm|mmmmm|ddd|dddd|AM/PM|"));
        let day = |m: usize| {
            let day = (45292 + m * 31).to_string();
            let half = if m % 2 == 1 { ".75" } else { "" };
            numfmt::show(&sections, &(day + half), false, true)
        };
        let got = (0..12).map(day).collect::<Vec<_>>().join("\n");
        if got != *want {
            wrong.push(format!("{id}: {got:?} not {want:?}"));
        }
    }
    assert!(all.len() > 400);
    none_differ("languages", &wrong, all.len());
}

#[derive(Deserialize)]
struct One {
    f: String,
    v: String,
    n: bool,
    d: bool,
    s: String,
}

/// Formats put together at random, most of which mean nothing.
#[test]
fn odd_formats_are_read_as_excelize_reads_them() {
    let all: Vec<One> = answers("excel_random");
    let mut wrong = Vec::new();
    for one in &all {
        let sections = codes::parse(&one.f);
        let got = numfmt::show(&sections, &one.v, one.d, one.n);
        if got != one.s && !too_far(&sections, &one.v) {
            wrong.push(format!(
                "{:?} {:?} {}: {got:?} not {:?}",
                one.f, one.v, one.d, one.s
            ));
        }
    }
    none_differ("formats", &wrong, all.len());
}

#[derive(Deserialize)]
struct Book {
    name: String,
    file: String,
    #[serde(default)]
    csv: String,
    #[serde(default)]
    err: String,
}

/// Whole workbooks: some excelize made, and some put together by hand that
/// Excel and other programs make (Strict name spaces, date cells, parts in
/// other encodings) or shouldn't.
#[test]
fn workbooks_read_as_excelize_reads_them() {
    let all: Vec<Book> = answers("excel_books");
    let mut wrong = Vec::new();
    for book in &all {
        let file = base64::engine::general_purpose::STANDARD
            .decode(&book.file)
            .unwrap();
        let got = workbook_csv(&file, 1 << 20).map(|csv| String::from_utf8(csv).unwrap());
        let want = match book.err.as_str() {
            "" => Ok(book.csv.clone()),
            why => Err(Bad(why.to_owned())),
        };
        if got != want {
            wrong.push(format!("{}:\n{got:?}\nnot\n{want:?}", book.name));
        }
    }
    none_differ("workbooks", &wrong, all.len());
}

#[derive(Deserialize)]
struct Charset {
    label: String,
    all: String,
    mixed: String,
}

/// Every encoding a part may be declared in, on every byte and on a
/// megabyte of made-up ones, read in pieces.
#[test]
fn encodings_read_as_go_reads_them() {
    let kept = include_str!("../../../testdata/excel_charsets.json");
    let all: Vec<Charset> = serde_json::from_str(kept).unwrap();
    let every: Vec<u8> = (0..=255).collect();
    let mut mixed = Vec::new();
    let mut x = 1u32;
    while mixed.len() < 1 << 20 {
        x = x.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
        let odd = b"\x1b$B(J@DI09~ \x8e\x8f"[(x >> 8 & 255) as usize % 14];
        mixed.push(if x >> 16 & 7 == 0 {
            odd
        } else {
            (x >> 24) as u8
        });
    }
    let read = |label: &str, bytes: &[u8], piece: usize| {
        let mut reader = super::charset::Reader::new(label).unwrap();
        let (mut out, mut left) = (Vec::new(), Vec::new());
        for p in bytes.chunks(piece) {
            left.extend_from_slice(p);
            let used = reader.read(&left, false, &mut out);
            left.drain(..used);
        }
        reader.read(&left, true, &mut out);
        let hash = out.iter().fold(0xcbf2_9ce4_8422_2325_u64, |h, b| {
            (h ^ u64::from(*b)).wrapping_mul(0x100_0000_01b3)
        });
        format!("{hash:016x} {}", out.len())
    };
    let mut wrong = Vec::new();
    for c in &all {
        for (bytes, piece, want) in [
            (&every, 7, &c.all),
            (&mixed, 4093, &c.mixed),
            (&mixed, 64 << 10, &c.mixed),
        ] {
            let got = read(&c.label, bytes, piece);
            if got != *want {
                wrong.push(format!("{} by {piece}: {got} not {want}", c.label));
            }
        }
    }
    none_differ("encodings", &wrong, all.len());
}
