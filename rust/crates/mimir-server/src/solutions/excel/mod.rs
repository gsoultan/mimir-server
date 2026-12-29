// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! An Excel workbook's first sheet as CSV, as Go's `workbookCSV`
//! (solutionfiles.go) reads it with excelize v2.11.1: `OpenReader`, the
//! first name `GetSheetList` gives, and `Rows` with `Columns` read
//! row by row.
//!
//! The port follows excelize's steps one by one over the same parts,
//! decoded the way Go's encoding/xml decodes them (xml.rs, schema.rs and
//! the struct table in tables.rs), so the same workbooks read, the same
//! cells come out, and the same errors stop a read. A few things differ,
//! each where excelize goes wrong or has no bound:
//!
//! - A number format that names its language by tag (`[$-id-ID]`) is written
//!   in that language (languages.rs says what excelize does).
//! - What takes memory is bounded: the sheet and the shared texts are
//!   unpacked as they are read, up to 1 GB, and the texts keep 256 MB at
//!   most; other parts may be 64 MB (zip.rs, texts.rs). The table itself
//!   may be as large as the caller says.
//! - Of two sheets whose names differ in case alone, Go takes either by
//!   chance; here it is the one asked for.
//! - A part that isn't read may be broken.

mod charset;
mod codes;
mod dates;
#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod go;
pub mod gostr;
mod languages;
mod names;
mod numfmt;
pub mod schema;
mod sheet;
mod styles;
pub mod tables;
mod texts;
pub mod xml;
pub(crate) mod zip;

use std::collections::HashMap;

use schema::{decode, decode_each, Fail, Node};
use zip::{not_workbook, Zip};

/// Why a workbook can't be read, in words for people.
#[derive(Clone, Debug, PartialEq)]
pub struct Bad(pub String);

/// excelize's `SourceRelationshipOfficeDocument`.
const OFFICE_DOCUMENT: &str =
    "http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument";

/// How an OLE compound document starts: an older Excel file (.xls), or a
/// workbook that a password locks.
pub const OLE: &[u8] = b"\xd0\xcf\x11\xe0\xa1\xb1\x1a\xe1";

/// The name spaces of Strict Open XML workbooks, and those the others have
/// for the same.
const STRICT: [(&str, &str); 5] = [
    (
        "http://purl.oclc.org/ooxml/officeDocument/docPropsVTypes",
        "http://schemas.openxmlformats.org/officeDocument/2006/docPropsVTypes",
    ),
    (
        "http://purl.oclc.org/ooxml/drawingml/main",
        "http://schemas.openxmlformats.org/drawingml/2006/main",
    ),
    (
        "http://purl.oclc.org/ooxml/officeDocument/extendedProperties",
        "http://schemas.openxmlformats.org/officeDocument/2006/extended-properties",
    ),
    (
        "http://purl.oclc.org/ooxml/spreadsheetml/main",
        "http://schemas.openxmlformats.org/spreadsheetml/2006/main",
    ),
    (
        "http://purl.oclc.org/ooxml/officeDocument/relationships",
        "http://schemas.openxmlformats.org/officeDocument/2006/relationships",
    ),
];

/// Go's OpenReader fails on a part it can't decode, and workbookCSV says
/// the file isn't a workbook. A limit of this server's says what it is.
fn open_failed(f: &Fail) -> Bad {
    match f.refusal() {
        Some(why) => Bad(why.to_owned()),
        None => not_workbook(),
    }
}

/// The workbook as excelize holds it once opened.
struct Book<'a> {
    zip: Zip<'a>,
    styles: Node,
    /// Whether its dates count from 1904.
    date1904: bool,
    sheets: Vec<String>,
    /// Where the first sheet is.
    first: Option<String>,
}

impl Book<'_> {
    fn decode(&self, name: &str, ty: usize) -> Result<Node, Fail> {
        read(&self.zip, name, ty)
    }
}

/// excelize's `namespaceStrictToTransitional`.
fn transitional(part: Vec<u8>) -> Vec<u8> {
    const MARK: &[u8] = b"purl.oclc.org";
    if !part.windows(MARK.len()).any(|w| w == MARK) {
        return part;
    }
    let mut out = Vec::with_capacity(part.len() + part.len() / 8);
    let mut rest = part.as_slice();
    while let Some(first) = rest.first() {
        let strict = STRICT.iter().find(|(s, _)| rest.starts_with(s.as_bytes()));
        let skip = match strict {
            Some((s, t)) => {
                out.extend_from_slice(t.as_bytes());
                s.len()
            }
            None => {
                out.push(*first);
                1
            }
        };
        rest = rest.get(skip..).unwrap_or_default();
    }
    out
}

/// A part as excelize decodes it into the struct `ty`; an empty or missing
/// one gives an empty struct.
fn read(zip: &Zip<'_>, name: &str, ty: usize) -> Result<Node, Fail> {
    match decode(&transitional(zip.part(name)?), ty) {
        Err(f) if f.is_eof() => Ok(Node::new(ty)),
        read => read,
    }
}

/// Go's `filepath.Clean`, on slash paths.
fn clean(p: &str) -> String {
    if p.is_empty() {
        return ".".into();
    }
    let rooted = p.starts_with('/');
    let mut parts: Vec<&str> = Vec::new();
    for part in p.split('/') {
        match part {
            "" | "." => {}
            ".." => {
                if parts.last().is_some_and(|l| *l != "..") {
                    parts.pop();
                } else if !rooted {
                    parts.push("..");
                }
            }
            _ => parts.push(part),
        }
    }
    let joined = parts.join("/");
    match (rooted, joined.is_empty()) {
        (true, _) => format!("/{joined}"),
        (false, true) => ".".into(),
        (false, false) => joined,
    }
}

/// Go's `filepath.Dir`.
fn dir(p: &str) -> String {
    match p.rfind('/') {
        Some(i) => clean(p.get(..=i).unwrap_or_default()),
        None => clean(""),
    }
}

/// Go's `filepath.Base`.
fn base(p: &str) -> String {
    if p.is_empty() {
        return ".".into();
    }
    let t = p.trim_end_matches('/');
    if t.is_empty() {
        return "/".into();
    }
    match t.rfind('/') {
        Some(i) => t.get(i + 1..).unwrap_or_default().to_owned(),
        None => t.to_owned(),
    }
}

/// excelize's `getWorkbookPath`: from the package's relationships.
fn workbook_path(zip: &Zip<'_>) -> Result<String, Bad> {
    let rels = match read(zip, "_rels/.rels", tables::RELATIONSHIPS) {
        Ok(rels) => rels,
        Err(f) if f.refusal().is_some() => return Err(open_failed(&f)),
        // Go goes on without them.
        Err(_) => return Ok(String::new()),
    };
    let office = |r: &&Node| r.str("Type") == Some(OFFICE_DOCUMENT);
    let target = rels.nodes("Relationships").find(office);
    let path = target.and_then(|r| r.str("Target")).unwrap_or_default();
    Ok(path.strip_prefix('/').unwrap_or(path).to_owned())
}

/// excelize's `getWorkbookRelsPath`.
fn workbook_rels_path(wb: &str) -> String {
    let d = dir(wb);
    if d == "." {
        return format!("_rels/{}.rels", base(wb));
    }
    let p = format!("{d}/_rels/{}.rels", base(wb));
    p.strip_prefix('/').unwrap_or(&p).to_owned()
}

/// excelize's `getWorksheetPath`.
fn worksheet_path(wb: &str, target: &str) -> String {
    if target.starts_with('/') {
        let c = clean(target).replace('\\', "/");
        return c.strip_prefix('/').unwrap_or(&c).to_owned();
    }
    let c = clean(&format!("{}/{target}", dir(wb))).replace('\\', "/");
    c.strip_prefix('/').unwrap_or(&c).to_owned()
}

/// excelize's `OpenReader`.
fn open(b: &[u8]) -> Result<Book<'_>, Bad> {
    // excelize decrypts these with a password it isn't given here.
    if b.starts_with(OLE) {
        return Err(not_workbook());
    }
    let zip = Zip::open(b)?;
    let failed = |f: Fail| open_failed(&f);
    // The order formulas are worked out in, which can be long: only that it
    // reads matters.
    let chain = zip.part("xl/calcChain.xml").map_err(Fail::from);
    let chain = transitional(chain.map_err(failed)?);
    match decode_each(&chain, tables::CALC_CHAIN, "C", |_| Ok(())) {
        Err(f) if !f.is_eof() => return Err(open_failed(&f)),
        _ => {}
    }
    let path = workbook_path(&zip)?;
    // An empty workbook doesn't open, unlike any other part.
    let workbook = zip.part(&path).map_err(Fail::from).map_err(failed)?;
    let workbook = decode(&transitional(workbook), tables::WORKBOOK).map_err(failed)?;
    let rels = workbook_rels_path(&path);
    let rels = read(&zip, &rels, tables::RELATIONSHIPS).map_err(failed)?;
    let first = first_sheet(&zip, &path, &workbook, &rels);
    let styles = read(&zip, "xl/styles.xml", tables::STYLES).map_err(failed)?;
    read(&zip, "xl/theme/theme1.xml", tables::THEME).map_err(failed)?;
    let settings = workbook.node("WorkbookPr");
    let date1904 = settings.and_then(|p| p.str("Date1904"));
    Ok(Book {
        styles,
        date1904: date1904.is_some_and(|v| gostr::parse_bool(v.trim()).unwrap_or(false)),
        sheets: sheets(&workbook)
            .map(|s| s.str("Name").unwrap_or_default().to_owned())
            .collect(),
        first,
        zip,
    })
}

fn sheets(workbook: &Node) -> impl Iterator<Item = &Node> {
    workbook
        .nodes("Sheets")
        .take(1)
        .flat_map(|s| s.nodes("Sheet"))
}

/// Where the workbook's first sheet is, by excelize's `getSheetMap` and
/// `getSheetXMLPath`: among the sheets that have a part, the last with that
/// name, or else the first whose name differs only in case.
fn first_sheet(zip: &Zip<'_>, path: &str, workbook: &Node, rels: &Node) -> Option<String> {
    let mut parts: HashMap<&str, String> = HashMap::new();
    for r in rels.nodes("Relationships") {
        let part = worksheet_path(path, r.str("Target").unwrap_or_default());
        if zip.has(&part) {
            parts.insert(r.str("ID").unwrap_or_default(), part);
        }
    }
    let name = |s: &Node| s.str("Name").unwrap_or_default().to_owned();
    let part = |s: &Node| parts.get(s.str("ID").unwrap_or_default()).cloned();
    let first = name(sheets(workbook).next()?);
    let exact = sheets(workbook).filter(|s| s.str("Name").unwrap_or_default() == first);
    exact.filter_map(part).last().or_else(|| {
        sheets(workbook)
            .filter(|s| crate::solutions::cond::eq_fold(&name(s), &first))
            .find_map(part)
    })
}

/// excelize's `checkSheetName`.
fn check_sheet_name(name: &str) -> Result<(), Bad> {
    if name.is_empty() {
        return Err(Bad("the sheet name can not be blank".into()));
    }
    if name.encode_utf16().count() > 31 {
        return Err(Bad(
            "the sheet name length exceeds the 31 characters limit".into()
        ));
    }
    if name.starts_with('\'') || name.ends_with('\'') {
        return Err(Bad(
            "the first or last character of the sheet name can not be a single quote".into(),
        ));
    }
    if name.contains([':', '\\', '/', '?', '*', '[', ']']) {
        return Err(Bad(
            "the sheet can not contain any of the characters :\\/?*[or]".into(),
        ));
    }
    Ok(())
}

/// Go's `workbookCSV`: the first sheet's rows as CSV, blank rows above
/// the header left out and every row as wide as the header.
pub fn workbook_csv(b: &[u8], max: usize) -> Result<Vec<u8>, Bad> {
    let book = open(b)?;
    let Some(first) = book.sheets.first() else {
        return Err(Bad("it has no sheets".into()));
    };
    check_sheet_name(first)?;
    match &book.first {
        Some(path) => sheet::csv(&book, path, max),
        None => Err(Bad(format!("sheet {first} does not exist"))),
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::panic)]
mod tests {
    use super::*;

    /// The check against Go: with EXCEL_CORPUS naming a folder of
    /// .xlsx files, writes how each reads (one JSON line per file, the
    /// CSV, or why it doesn't) to EXCEL_CORPUS_OUT, to
    /// compare with what Go's workbookCSV gives for the same files.
    #[test]
    #[ignore = "needs a folder of workbooks"]
    fn corpus() {
        let dir = std::env::var("EXCEL_CORPUS").unwrap();
        let mut names: Vec<_> = std::fs::read_dir(&dir)
            .unwrap()
            .map(|e| e.unwrap().path())
            .filter(|p| p.extension().is_some_and(|x| x == "xlsx"))
            .collect();
        names.sort();
        let mut out = String::new();
        for n in names {
            let b = std::fs::read(&n).unwrap();
            let file = n.file_name().unwrap().to_string_lossy().into_owned();
            let line = match workbook_csv(&b, 64 << 20) {
                Ok(csv) => {
                    serde_json::json!({"file": file, "csv": String::from_utf8(csv).unwrap()})
                }
                Err(Bad(e)) => serde_json::json!({"file": file, "err": e}),
            };
            out.push_str(&line.to_string());
            out.push('\n');
        }
        std::fs::write(std::env::var("EXCEL_CORPUS_OUT").unwrap(), out).unwrap();
    }

    /// A workbook of the given parts over a plain one-sheet book.
    fn book(change: &[(&str, &str)], drop: &[&str]) -> Vec<u8> {
        const MAIN: &str = "http://schemas.openxmlformats.org/spreadsheetml/2006/main";
        const DOC: &str = "http://schemas.openxmlformats.org/officeDocument/2006/relationships";
        const RELS: &str = "http://schemas.openxmlformats.org/package/2006/relationships";
        let mut parts = vec![
            (
                "_rels/.rels",
                format!(
                    r#"<Relationships xmlns="{RELS}"><Relationship Id="rId1" Type="{DOC}/officeDocument" Target="xl/workbook.xml"/></Relationships>"#
                ),
            ),
            (
                "xl/workbook.xml",
                format!(
                    r#"<workbook xmlns="{MAIN}" xmlns:r="{DOC}"><sheets><sheet name="Sheet1" sheetId="1" r:id="rId1"/></sheets></workbook>"#
                ),
            ),
            (
                "xl/_rels/workbook.xml.rels",
                format!(
                    r#"<Relationships xmlns="{RELS}"><Relationship Id="rId1" Type="{DOC}/worksheet" Target="worksheets/sheet1.xml"/></Relationships>"#
                ),
            ),
            (
                "xl/sharedStrings.xml",
                format!(
                    r#"<sst xmlns="{MAIN}"><si><t>alpha</t></si><si><r><t>be</t></r><r><t xml:space="preserve">ta </t></r></si><si><t>_x0041_&amp;&lt;</t></si></sst>"#
                ),
            ),
            (
                "xl/worksheets/sheet1.xml",
                format!(
                    r#"<worksheet xmlns="{MAIN}"><sheetData><row r="1"><c r="A1" t="s"><v>0</v></c><c r="B1" t="s"><v>1</v></c></row><row r="2"><c r="A2"><v>1</v></c><c r="B2" t="s"><v>2</v></c></row></sheetData></worksheet>"#
                ),
            ),
        ];
        parts.retain(|(n, _)| !drop.contains(n));
        for (n, b) in change {
            match parts.iter_mut().find(|(p, _)| p == n) {
                Some(p) => p.1 = (*b).to_owned(),
                None => parts.push((n, (*b).to_owned())),
            }
        }
        let files: Vec<(&str, &[u8])> = parts.iter().map(|(n, b)| (*n, b.as_bytes())).collect();
        zip::tests::stored(&files)
    }

    /// Answers checked against Go's workbookCSV on the same files.
    #[test]
    fn reads_workbooks_as_go_reads_them() {
        let read = |b: &[u8]| workbook_csv(b, 64 << 20);
        let why = |b: &[u8]| match read(b) {
            Err(Bad(e)) => e,
            other => panic!("{:?}", other.map(String::from_utf8)),
        };
        assert_eq!(read(&book(&[], &[])).unwrap(), b"alpha,beta \n1,A&<\n");
        let sheet = "xl/worksheets/sheet1.xml";
        let rows = |r: &str| {
            format!(
                r#"<worksheet xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main"><sheetData>{r}</sheetData></worksheet>"#
            )
        };
        let refs = rows(
            r#"<row r="2"><c r="C2"><v>1</v></c><c r="A2"><v>2</v></c></row><row r="5"><c r="B5"><v>3</v></c></row><row r="3"><c r="A3"><v>4</v></c></row><row><c><v>5</v></c></row>"#,
        );
        assert_eq!(
            read(&book(&[(sheet, &refs)], &[])).unwrap(),
            b",,1,2\n,,,\n,,,\n,3,4,5\n"
        );
        let bad_row = rows(r#"<row r="1"><c><v>1</v></c></row><row r="x"><c><v>2</v></c></row>"#);
        assert_eq!(
            why(&book(&[(sheet, &bad_row)], &[])),
            r#"strconv.Atoi: parsing "x": invalid syntax"#
        );
        assert_eq!(
            why(&book(&[(sheet, &rows(""))], &[])),
            "its first sheet is empty"
        );
        assert_eq!(why(&book(&[], &[sheet])), "sheet Sheet1 does not exist");
        // excelize's workbookReader returns io.EOF for an empty workbook.
        for b in [
            book(&[("xl/workbook.xml", "")], &[]),
            book(&[], &["xl/workbook.xml"]),
            book(&[], &["_rels/.rels"]),
        ] {
            assert_eq!(why(&b), "it isn't an Excel workbook");
        }
        let none = r#"<workbook xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main"><sheets/></workbook>"#;
        assert_eq!(
            why(&book(&[("xl/workbook.xml", none)], &[])),
            "it has no sheets"
        );
        let mut ole = OLE.to_vec();
        ole.resize(600, 0);
        assert_eq!(why(&ole), "it isn't an Excel workbook");
        let dated = rows(
            r#"<row><c t="d"><v>2026-01-02T12:00:00Z</v></c><c t="d"><v>2026-01-02</v></c></row>"#,
        );
        assert_eq!(
            read(&book(&[(sheet, &dated)], &[])).unwrap(),
            b"46024.5,2026-01-02\n"
        );
    }

    /// A sheet and shared texts over 16 MB each, which are read in pieces.
    #[test]
    fn reads_big_workbooks_in_pieces() {
        const MAIN: &str = "http://schemas.openxmlformats.org/spreadsheetml/2006/main";
        let filler = "x".repeat(400);
        let items: String = (0..45_000)
            .map(|i| format!("<si><t>text {i}</t><rPh><t>{filler}</t></rPh></si>"))
            .collect();
        let texts = format!(r#"<sst xmlns="{MAIN}">{items}</sst>"#);
        let rows: String = (0..45_000)
            .map(|i| {
                format!(r#"<row spans="{filler}"><c t="s"><v>{i}</v></c><c><v>{i}</v></c></row>"#)
            })
            .collect();
        let sheet =
            format!(r#"<worksheet xmlns="{MAIN}"><sheetData>{rows}</sheetData></worksheet>"#);
        assert!(texts.len() > 16 << 20 && sheet.len() > 16 << 20);
        let b = book(
            &[
                ("xl/sharedStrings.xml", &texts),
                ("xl/worksheets/sheet1.xml", &sheet),
            ],
            &[],
        );
        let csv = String::from_utf8(workbook_csv(&b, 64 << 20).unwrap()).unwrap();
        assert_eq!(csv.lines().count(), 45_000);
        assert!(
            csv.ends_with("text 44999,44999\n"),
            "{:?}",
            csv.lines().last()
        );
        assert_eq!(
            workbook_csv(&b, 1 << 16).unwrap_err().0,
            "it's bigger than 0 MB as a table"
        );
    }

    /// Whatever bytes change, a workbook reads or is refused.
    #[test]
    fn broken_workbooks_are_refused_calmly() {
        let whole = book(&[], &[]);
        let mut x = 7u64;
        let mut next = |below: usize| {
            x ^= x << 13;
            x ^= x >> 7;
            x ^= x << 17;
            usize::try_from(x % below as u64).unwrap()
        };
        for _ in 0..4000 {
            let mut b = whole.clone();
            for _ in 0..=next(4) {
                let at = next(b.len());
                match next(4) {
                    0 => b[at] = u8::try_from(next(256)).unwrap(),
                    1 => b[at] = b"<>/&;\"'=[]\xff\0"[next(12)],
                    2 => {
                        b.remove(at);
                    }
                    _ => b.truncate(at.max(1)),
                }
            }
            let _ = workbook_csv(&b, 1 << 20);
        }
    }

    #[test]
    fn paths_as_go_writes_them() {
        assert_eq!(
            clean("xl/./worksheets/../worksheets//sheet1.xml"),
            "xl/worksheets/sheet1.xml"
        );
        assert_eq!(clean("/../a"), "/a");
        assert_eq!(clean("../a"), "../a");
        assert_eq!(dir("xl/workbook.xml"), "xl");
        assert_eq!(dir("workbook.xml"), ".");
        assert_eq!(dir(""), ".");
        assert_eq!(base(""), ".");
        assert_eq!(
            workbook_rels_path("xl/workbook.xml"),
            "xl/_rels/workbook.xml.rels"
        );
        assert_eq!(workbook_rels_path(""), "_rels/..rels");
        assert_eq!(
            worksheet_path("xl/workbook.xml", "worksheets/sheet1.xml"),
            "xl/worksheets/sheet1.xml"
        );
        assert_eq!(
            worksheet_path("xl/workbook.xml", "/xl/worksheets/sheet1.xml"),
            "xl/worksheets/sheet1.xml"
        );
        assert_eq!(worksheet_path("", "../x.xml"), "../x.xml");
    }
}
