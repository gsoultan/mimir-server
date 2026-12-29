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
//! cells come out, and the same errors stop a read. What it doesn't
//! carry it leaves to the Go server: number formats other than General
//! and text (dates, decimals, percents), date cells, sheets and shared
//! strings over 16 MB (Go reads those from a temporary file), Strict
//! Open XML name spaces, parts in other encodings, and ZIPs Go reads in
//! a way that depends on how it buffers.

pub mod gostr;
pub mod schema;
mod sheet;
pub mod tables;
pub mod xml;
pub(crate) mod zip;

use std::collections::HashMap;

use schema::{decode, Fail, Node};

/// Why a workbook can't be read.
#[derive(Debug, PartialEq)]
pub enum Bad {
    /// Go's error, for people.
    Why(String),
    /// Something only the Go server reads.
    NotHere(String),
}

/// excelize's `SourceRelationshipOfficeDocument`.
const OFFICE_DOCUMENT: &str =
    "http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument";

fn not_here(why: &str) -> Bad {
    Bad::NotHere(why.to_owned())
}

/// A failed decode of a part OpenReader reads: Go's OpenReader fails,
/// and workbookCSV says the file isn't a workbook.
fn open_failed(f: &Fail) -> Bad {
    match f.message() {
        Some(_) => Bad::Why("it isn't an Excel workbook".into()),
        None => not_here("This Excel file is read by the Go server."),
    }
}

/// A failed decode Go returns as it is (the shared strings, read with
/// the first row).
fn read_failed(f: &Fail) -> Bad {
    match f.message() {
        Some(m) => Bad::Why(m),
        None => not_here("This Excel file is read by the Go server."),
    }
}

/// The workbook as excelize holds it once opened.
pub(crate) struct Book {
    files: HashMap<String, Vec<u8>>,
    styles: Node,
    /// The workbook's relationships, read when the sheets were mapped.
    sheet_map: Vec<(String, String)>,
    sheets: Vec<String>,
}

impl Book {
    fn part(&self, name: &str) -> &[u8] {
        self.files.get(name).map_or(&[], Vec::as_slice)
    }

    /// Go's `Decode` of a part into the struct `ty`; an empty or
    /// missing part reads as an empty struct.
    fn decode(&self, name: &str, ty: usize) -> Result<Node, Fail> {
        decode_part(self.part(name), ty)
    }
}

fn decode_part(b: &[u8], ty: usize) -> Result<Node, Fail> {
    match decode_keeping_eof(b, ty) {
        Ok(n) => Ok(n),
        Err(f) if f.is_eof() => Ok(schema_empty(ty)),
        Err(f) => Err(f),
    }
}

/// `Decode` with `io.EOF` kept as an error: excelize's `workbookReader`
/// returns it, so a workbook part with no element fails to open.
fn decode_keeping_eof(b: &[u8], ty: usize) -> Result<Node, Fail> {
    // namespaceStrictToTransitional rewrites Strict name spaces first.
    if b.windows(13).any(|w| w == b"purl.oclc.org") {
        return Err(Fail::NotHere(
            "Strict Open XML workbooks are read by the Go server.",
        ));
    }
    decode(b, ty)
}

fn schema_empty(ty: usize) -> Node {
    let n = tables::TYPES.get(ty).map_or(0, |t| t.fields.len());
    Node {
        ty,
        slots: vec![Vec::new(); n],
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
fn workbook_path(files: &HashMap<String, Vec<u8>>) -> Result<String, Bad> {
    let Some(b) = files.get("_rels/.rels") else {
        return Ok(String::new());
    };
    let rels = match decode_part(b, tables::RELATIONSHIPS) {
        Ok(r) => r,
        Err(Fail::NotHere(_) | Fail::Xml(xml::XmlErr::NotHere(_))) => {
            return Err(not_here("This Excel file is read by the Go server."));
        }
        // Go ignores the error here.
        Err(_) => return Ok(String::new()),
    };
    for r in rels.nodes("Relationships") {
        if r.str("Type").unwrap_or("") == OFFICE_DOCUMENT {
            let t = r.str("Target").unwrap_or("");
            return Ok(t.strip_prefix('/').unwrap_or(t).to_owned());
        }
    }
    Ok(String::new())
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
fn open(b: &[u8]) -> Result<Book, Bad> {
    // excelize decrypts files that start as OLE compound documents
    // (password-protected workbooks, and .xls files, which it then
    // refuses).
    if b.starts_with(&[0xd0, 0xcf, 0x11, 0xe0, 0xa1, 0xb1, 0x1a, 0xe1]) {
        return Err(not_here(
            "Encrypted and older Excel files are read by the Go server.",
        ));
    }
    let files = zip::files(b)?;
    let probe = Book {
        files,
        styles: Node::default(),
        sheet_map: Vec::new(),
        sheets: Vec::new(),
    };
    probe
        .decode("xl/calcChain.xml", tables::CALC_CHAIN)
        .map_err(|f| open_failed(&f))?;
    // getSheetMap: the workbook, then its relationships.
    let wb_path = workbook_path(&probe.files)?;
    let wb =
        decode_keeping_eof(probe.part(&wb_path), tables::WORKBOOK).map_err(|f| open_failed(&f))?;
    let rels_path = workbook_rels_path(&wb_path);
    let rels = match probe.files.get(&rels_path) {
        Some(b) => Some(decode_part(b, tables::RELATIONSHIPS).map_err(|f| open_failed(&f))?),
        None => None,
    };
    let sheet_nodes: Vec<&Node> = wb
        .node("Sheets")
        .map(|s| s.nodes("Sheet").collect())
        .unwrap_or_default();
    let mut sheet_map: Vec<(String, String)> = Vec::new();
    if let Some(rels) = &rels {
        for s in &sheet_nodes {
            for r in rels.nodes("Relationships") {
                if r.str("ID").unwrap_or("") == s.str("ID").unwrap_or("") {
                    let path = worksheet_path(&wb_path, r.str("Target").unwrap_or(""));
                    if probe.files.contains_key(&path) {
                        let name = s.str("Name").unwrap_or("").to_owned();
                        match sheet_map.iter_mut().find(|(n, _)| *n == name) {
                            Some(e) => e.1 = path,
                            None => sheet_map.push((name, path)),
                        }
                    }
                }
            }
        }
    }
    let styles = probe
        .decode("xl/styles.xml", tables::STYLES)
        .map_err(|f| open_failed(&f))?;
    if probe.files.contains_key("xl/theme/theme1.xml") {
        probe
            .decode("xl/theme/theme1.xml", tables::THEME)
            .map_err(|f| open_failed(&f))?;
    }
    let sheets = sheet_nodes
        .iter()
        .map(|s| s.str("Name").unwrap_or("").to_owned())
        .collect();
    Ok(Book {
        files: probe.files,
        styles,
        sheet_map,
        sheets,
    })
}

/// excelize's `checkSheetName`.
fn check_sheet_name(name: &str) -> Result<(), Bad> {
    if name.is_empty() {
        return Err(Bad::Why("the sheet name can not be blank".into()));
    }
    if name.encode_utf16().count() > 31 {
        return Err(Bad::Why(
            "the sheet name length exceeds the 31 characters limit".into(),
        ));
    }
    if name.starts_with('\'') || name.ends_with('\'') {
        return Err(Bad::Why(
            "the first or last character of the sheet name can not be a single quote".into(),
        ));
    }
    if name.contains([':', '\\', '/', '?', '*', '[', ']']) {
        return Err(Bad::Why(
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
        return Err(Bad::Why("it has no sheets".into()));
    };
    check_sheet_name(first)?;
    // getSheetXMLPath walks a Go map: with two names that differ only
    // in case the path it finds is a matter of chance.
    let found: Vec<&String> = book
        .sheet_map
        .iter()
        .filter(|(n, _)| crate::solutions::cond::eq_fold(n, first))
        .map(|(_, p)| p)
        .collect();
    let Some(path) = found.first() else {
        return Err(Bad::Why(format!("sheet {first} does not exist")));
    };
    if found.iter().any(|p| p != path) {
        return Err(not_here("This Excel file is read by the Go server."));
    }
    sheet::csv(&book, path, max)
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::panic)]
mod tests {
    use super::*;

    /// The check against Go: with EXCEL_CORPUS naming a folder of
    /// .xlsx files, writes how each reads (one JSON line per file, the
    /// CSV, Go's error or why it is left to Go) to EXCEL_CORPUS_OUT, to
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
                Err(Bad::Why(e)) => serde_json::json!({"file": file, "err": e}),
                Err(Bad::NotHere(w)) => serde_json::json!({"file": file, "pass": w}),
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
            Err(Bad::Why(e)) => e,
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
        let mut ole = vec![0xd0, 0xcf, 0x11, 0xe0, 0xa1, 0xb1, 0x1a, 0xe1];
        ole.resize(600, 0);
        assert!(matches!(read(&ole), Err(Bad::NotHere(_))));
        let dated = rows(r#"<row><c t="d"><v>2026-01-02T00:00:00Z</v></c></row>"#);
        assert!(matches!(
            read(&book(&[(sheet, &dated)], &[])),
            Err(Bad::NotHere(_))
        ));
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
