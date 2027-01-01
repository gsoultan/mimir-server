// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! How much memory reading a PDF takes, measured on the process itself. It is
//! one test in a program of its own, so that no other counts.
#![allow(clippy::unwrap_used)]

use std::io::Write;

use mimir_docs::Kind;

/// The most that reading any of these may take: 160 MB and the text of it,
/// with some room for what the allocator keeps.
const MOST: usize = 230 << 20;

/// How much memory this process has, and the most it has had, where the
/// system says.
fn memory() -> Option<(usize, usize)> {
    let status = std::fs::read_to_string("/proc/self/status").ok()?;
    let of = |name: &str| {
        let line = status.lines().find_map(|l| l.strip_prefix(name))?;
        let kb: usize = line.trim().strip_suffix("kB")?.trim().parse().ok()?;
        Some(kb << 10)
    };
    Some((of("VmRSS:")?, of("VmHWM:")?))
}

fn read(b: &[u8]) -> Result<String, String> {
    mimir_docs::read(Kind::Pdf, b, &|| false)
}

/// Object `id`: a stream that holds the objects given, packed.
fn packed(id: u32, how: &str, objects: &[(u32, String)]) -> Vec<u8> {
    let (mut starts, mut all) = (String::new(), String::new());
    for (id, object) in objects {
        starts += &format!("{id} {} ", all.len());
        all += &format!("{object} ");
    }
    let mut z = flate2::write::ZlibEncoder::new(Vec::new(), flate2::Compression::default());
    z.write_all(starts.as_bytes()).unwrap();
    z.write_all(all.as_bytes()).unwrap();
    let z = z.finish().unwrap();
    let (n, first, length) = (objects.len(), starts.len(), z.len());
    let filter = "/Filter[/FlateDecode]";
    let how = format!("/Type/ObjStm/N {n}/First {first}/Length {length}{filter}{how}");
    let start = format!("{id} 0 obj<<{how}>>stream\n");
    [start.as_bytes(), &z, b"\nendstream endobj\n"].concat()
}

/// A list of n names that say nothing: a byte for each, and 56 in memory.
fn names(n: usize) -> String {
    format!("[{}]", "/".repeat(n))
}

fn file(objects: &str, packed: &[Vec<u8>], trailer: &str) -> Vec<u8> {
    let trailer = format!("trailer<</Root 1 0 R{trailer}>>");
    [
        b"%PDF-1.5\n",
        objects.as_bytes(),
        &packed.concat(),
        trailer.as_bytes(),
    ]
    .concat()
}

/// Twelve things said of how a file is encrypted, each of them that list.
fn encrypted() -> Vec<u8> {
    let named: String = (0..12).map(|i| format!("/N{i} 3 0 R")).collect();
    file(
        "1 0 obj<</Type/Catalog/Pages 2 0 R>>endobj 2 0 obj<</Kids[]>>endobj\n",
        &[packed(9, "", &[(3, names(1_000_000))])],
        &format!("/Encrypt<<{named}>>"),
    )
}

/// A tree of pages that is among its own kids.
fn tree() -> Vec<u8> {
    let node = format!("<</Kids[3 0 R]/X{}>>", names(300_000));
    let root = "1 0 obj<</Type/Catalog/Pages 3 0 R>>endobj\n";
    file(root, &[packed(9, "", &[(3, node)])], "")
}

/// A drawing in itself, whose resources and list of drawings are long.
fn drawing() -> Vec<u8> {
    let list = names(400_000);
    let resources = format!("<</XObject 5 0 R/X{list}>>");
    let drawings = format!("<</D 6 0 R/X{list}>>");
    file(
        "1 0 obj<</Type/Catalog/Pages 2 0 R>>endobj
        2 0 obj<</Contents 7 0 R/Resources 4 0 R>>endobj
        6 0 obj<</Subtype/Form/Resources 4 0 R>>stream\n/D Do\nendstream endobj
        7 0 obj<<>>stream\n/D Do\nendstream endobj\n",
        &[packed(9, "", &[(4, resources), (5, drawings)])],
        "",
    )
}

/// A page whose bytes were packed in eight ways, each named by a long list,
/// and settings that lie in a stream which was packed so too.
fn filters() -> Vec<u8> {
    let list = "3 0 R ".repeat(8);
    let how = |last: u32| format!("/DecodeParms[{}{last} 0 R]", "3 0 R ".repeat(7));
    let page = format!("<</Filter[{list}]{}>>", how(7));
    let page = format!("4 0 obj{page}stream\nx\nendstream endobj\n");
    file(
        &format!(
            "1 0 obj<</Type/Catalog/Pages 2 0 R>>endobj
            2 0 obj<</Contents 4 0 R>>endobj\n{page}"
        ),
        &[
            packed(8, "", &[(3, names(400_000))]),
            packed(9, &how(3), &[(7, "1".to_owned())]),
        ],
        "",
    )
}

/// A report of three thousand pages with photos and a table of 200,000
/// objects.
fn report() -> (Vec<u8>, String) {
    let (pages, photos, others) = (3000, 30, 200_000);
    let mut b = b"%PDF-1.4\n".to_vec();
    let mut at = Vec::new();
    let mut add = |b: &mut Vec<u8>, object: &[u8]| {
        at.push(b.len());
        b.extend(format!("{} 0 obj\n", at.len()).into_bytes());
        b.extend(object);
        b.extend(b"\nendobj\n");
    };
    let first = 4 + photos;
    let kids: String = (0..pages)
        .map(|i| format!("{} 0 R ", first + 2 * i))
        .collect();
    let drawn: String = (0..photos)
        .map(|i| format!("/P{i} {} 0 R", 4 + i))
        .collect();
    add(&mut b, b"<</Type/Catalog/Pages 2 0 R>>");
    let tree =
        format!("<</Type/Pages/Kids[{kids}]/Resources<</Font<</F 3 0 R>>/XObject<<{drawn}>>>>>>");
    add(&mut b, tree.as_bytes());
    add(&mut b, b"<</Type/Font/Subtype/Type1/BaseFont/Helvetica>>");
    let photo = vec![0xff; 1 << 20];
    for _ in 0..photos {
        let how = format!(
            "<</Subtype/Image/Filter/DCTDecode/Length {}>>stream\n",
            photo.len()
        );
        add(&mut b, &[how.as_bytes(), &photo, b"\nendstream"].concat());
    }
    let mut text = String::new();
    for i in 0..pages {
        let page = format!("/P{} Do BT /F 12 Tf (Page {i})Tj ET", i % photos);
        text += &format!("Page {i}\n\n");
        add(
            &mut b,
            format!("<</Type/Page/Contents {} 0 R>>", first + 2 * i + 1).as_bytes(),
        );
        add(
            &mut b,
            format!("<</Length {}>>stream\n{page}\nendstream", page.len()).as_bytes(),
        );
    }
    for i in 0..others {
        add(&mut b, format!("[{i}]").as_bytes());
    }
    let start = b.len();
    let lines: String = at.iter().map(|at| format!("{at:010} 00000 n \n")).collect();
    let end = format!(
        "xref\n0 {}\n0000000000 65535 f \n{lines}trailer\n<</Root 1 0 R>>\nstartxref\n{start}\n",
        at.len() + 1
    );
    b.extend(end.into_bytes());
    (b, text.trim_end().to_owned() + "\n")
}

/// Reads a file that comes to `want`, and says by how much the memory of the
/// process went above what it was at first.
fn measured(what: &str, b: &[u8], want: Result<&str, &str>, first: usize) {
    // From here on the most it has had is counted anew.
    let _ = std::fs::write("/proc/self/clear_refs", "5");
    let got = read(b);
    let got = got.as_deref().map_err(String::as_str);
    assert!(got == want, "{what}: {:.200}", format!("{got:?}"));
    let took = memory().map_or(0, |(_, most)| most.saturating_sub(first));
    println!("{what}: {} KB take {} MB", b.len() >> 10, took >> 20);
    assert!(took < MOST, "{what} takes {} MB", took >> 20);
}

#[test]
fn no_pdf_takes_more_than_so_much_memory() {
    let now = || memory().map_or(0, |(now, _)| now);
    // A few kilobytes each. Without a bound on all that is there at once they
    // take from half a gigabyte to a whole one.
    let first = now();
    let no_text = "its pages have no text to read, as in a scan; only PDFs with text can be read";
    for (what, b, why) in [
        ("encrypted", encrypted(), "it is a PDF with a password"),
        ("tree", tree(), no_text),
        ("filters", filters(), no_text),
        ("drawing", drawing(), "it isn't a readable PDF"),
    ] {
        measured(what, &b, Err(why), first);
    }
    // A large one that asks for nothing out of the way is still read.
    let (report, text) = report();
    measured("report", &report, Ok(&text), now());
}
