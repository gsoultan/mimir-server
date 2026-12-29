// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! A result as an Excel workbook with one sheet, as Go's `writeExcel` makes
//! it: a bold header that stays in sight, columns as wide as their names,
//! numbers as numbers, and a filter on every column. The rows go into the
//! file as they are read, so a long result takes no more memory than a
//! short one.

use std::fmt::Write as _;
use std::io;

use kinetio_http::compress::crc32;

use super::reply::Make;
use crate::csv::Record;
use crate::rows::Rows;
use crate::solutions::lookup::cell;
use crate::templates::flate::Deflate;

/// How many rows a sheet holds, after its header. Go's `maxExcelRows`.
const MAX_ROWS: u64 = 1_048_575;

/// The most characters Excel takes in a cell; the rest is cut, as the Go
/// server's library cuts it.
const MAX_CELL: usize = 32_767;

const CONTENT_TYPES: &str = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types"><Default Extension="rels" ContentType="application/vnd.openxmlformats-package.relationships+xml"/><Default Extension="xml" ContentType="application/xml"/><Override PartName="/xl/workbook.xml" ContentType="application/vnd.openxmlformats-officedocument.spreadsheetml.sheet.main+xml"/><Override PartName="/xl/worksheets/sheet1.xml" ContentType="application/vnd.openxmlformats-officedocument.spreadsheetml.worksheet+xml"/><Override PartName="/xl/styles.xml" ContentType="application/vnd.openxmlformats-officedocument.spreadsheetml.styles+xml"/></Types>"#;

const RELS: &str = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument" Target="xl/workbook.xml"/></Relationships>"#;

const WORKBOOK_RELS: &str = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/worksheet" Target="worksheets/sheet1.xml"/><Relationship Id="rId2" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/styles" Target="styles.xml"/></Relationships>"#;

/// Style 1 is the header's: bold white on the app's blue.
const STYLES: &str = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<styleSheet xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main"><fonts count="2"><font><sz val="11"/><name val="Calibri"/><family val="2"/></font><font><b/><sz val="11"/><color rgb="FFFFFFFF"/><name val="Calibri"/><family val="2"/></font></fonts><fills count="3"><fill><patternFill patternType="none"/></fill><fill><patternFill patternType="gray125"/></fill><fill><patternFill patternType="solid"><fgColor rgb="FF2F6FDE"/></patternFill></fill></fills><borders count="1"><border><left/><right/><top/><bottom/><diagonal/></border></borders><cellStyleXfs count="1"><xf numFmtId="0" fontId="0" fillId="0" borderId="0"/></cellStyleXfs><cellXfs count="2"><xf numFmtId="0" fontId="0" fillId="0" borderId="0" xfId="0"/><xf numFmtId="0" fontId="1" fillId="2" borderId="0" xfId="0" applyFont="1" applyFill="1"/></cellXfs><cellStyles count="1"><cellStyle name="Normal" xfId="0" builtinId="0"/></cellStyles></styleSheet>"#;

/// One file of the workbook, as the archive's directory lists it.
struct Part {
    name: &'static str,
    crc: u32,
    size: u64,
    packed: u64,
    offset: u64,
}

/// The workbook as it is made: see [`Make`].
pub struct Workbook {
    title: String,
    columns: Vec<String>,
    /// The columns' names in a cell's reference: A, B, ... AA.
    letters: Vec<String>,
    rows: Rows,
    row: Record,
    /// Rows written, the header with them.
    written: u64,
    parts: Vec<Part>,
    /// Bytes of the archive handed out.
    sent: u64,
    /// The sheet being written; none before it starts and after it ends.
    sheet: Option<Sheet>,
    done: bool,
}

struct Sheet {
    part: Part,
    deflate: Deflate,
    /// XML made and not deflated yet.
    text: String,
}

/// Go's `excelSheetName`: a name Excel takes for a sheet.
pub fn sheet_name(name: &str) -> String {
    let name: String = name
        .chars()
        .map(|c| if "[]:*?/\\".contains(c) { ' ' } else { c })
        .collect();
    let name: String = name.trim().chars().take(31).collect();
    if name.is_empty() {
        return "Result".into();
    }
    name
}

/// A column's name in a cell's reference, counted from 0: A, Z, AA.
fn letters(mut i: usize) -> String {
    let mut out = Vec::new();
    loop {
        out.push(char::from(b'A' + u8::try_from(i % 26).unwrap_or_default()));
        if i < 26 {
            break;
        }
        i = i / 26 - 1;
    }
    out.iter().rev().collect()
}

/// `s` as XML text, without the characters XML can't hold.
fn text_into(out: &mut String, s: &str) {
    for c in s.chars().take(MAX_CELL) {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&#34;"),
            '\t' => out.push_str("&#x9;"),
            '\n' => out.push_str("&#xA;"),
            '\r' => out.push_str("&#xD;"),
            '\0'..='\u{1f}' | '\u{fffe}' | '\u{ffff}' => out.push('\u{fffd}'),
            c => out.push(c),
        }
    }
}

impl Workbook {
    /// The workbook of `rows` under `columns`, its sheet named after
    /// `title`.
    pub fn new(title: &str, columns: Vec<String>, rows: Rows) -> Workbook {
        Workbook {
            title: sheet_name(title),
            letters: (0..columns.len()).map(letters).collect(),
            columns,
            rows,
            row: Record::default(),
            written: 0,
            parts: Vec::new(),
            sent: 0,
            sheet: None,
            done: false,
        }
    }

    /// A file's local header, its sizes left for after its data.
    fn begin(&self, name: &'static str, out: &mut Vec<u8>) -> Part {
        let offset = self.sent + out.len() as u64;
        out.extend_from_slice(&0x0403_4b50_u32.to_le_bytes());
        // Version 2.0, sizes after the data, deflated, no time, no sizes.
        out.extend_from_slice(&[20, 0, 8, 0, 8, 0]);
        out.extend_from_slice(&[0; 16]);
        out.extend_from_slice(&u16::try_from(name.len()).unwrap_or(0).to_le_bytes());
        out.extend_from_slice(&[0, 0]);
        out.extend_from_slice(name.as_bytes());
        Part {
            name,
            crc: 0,
            size: 0,
            packed: 0,
            offset,
        }
    }

    /// The CRC and sizes that follow a file's data.
    fn end(&mut self, part: Part, out: &mut Vec<u8>) -> io::Result<()> {
        out.extend_from_slice(&0x0807_4b50_u32.to_le_bytes());
        out.extend_from_slice(&part.crc.to_le_bytes());
        out.extend_from_slice(&small(part.packed)?);
        out.extend_from_slice(&small(part.size)?);
        self.parts.push(part);
        Ok(())
    }

    /// A small file, whole.
    fn whole(&mut self, name: &'static str, text: &str, out: &mut Vec<u8>) -> io::Result<()> {
        let mut part = self.begin(name, out);
        let packed = crate::templates::flate::compress(text.as_bytes());
        part.crc = crc32(0, text.as_bytes());
        part.size = text.len() as u64;
        part.packed = packed.len() as u64;
        out.extend_from_slice(&packed);
        self.end(part, out)
    }

    /// Everything before the first row.
    fn start(&mut self, out: &mut Vec<u8>) -> io::Result<()> {
        self.whole("[Content_Types].xml", CONTENT_TYPES, out)?;
        self.whole("_rels/.rels", RELS, out)?;
        self.whole("xl/_rels/workbook.xml.rels", WORKBOOK_RELS, out)?;
        self.whole("xl/styles.xml", STYLES, out)?;
        let mut book = String::from(
            "<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>\n<workbook xmlns=\"http://schemas.openxmlformats.org/spreadsheetml/2006/main\" xmlns:r=\"http://schemas.openxmlformats.org/officeDocument/2006/relationships\"><sheets><sheet name=\"",
        );
        text_into(&mut book, &self.title);
        book.push_str("\" sheetId=\"1\" r:id=\"rId1\"/></sheets></workbook>");
        self.whole("xl/workbook.xml", &book, out)?;
        let mut text = String::from(
            "<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>\n<worksheet xmlns=\"http://schemas.openxmlformats.org/spreadsheetml/2006/main\"><sheetViews><sheetView workbookViewId=\"0\"><pane ySplit=\"1\" topLeftCell=\"A2\" activePane=\"bottomLeft\" state=\"frozen\"/></sheetView></sheetViews>",
        );
        if !self.columns.is_empty() {
            text.push_str("<cols>");
            for (i, c) in self.columns.iter().enumerate() {
                let width = (c.chars().count() + 2).clamp(10, 40);
                let n = i + 1;
                // Writing to a string can't fail.
                let _ = write!(
                    text,
                    "<col min=\"{n}\" max=\"{n}\" width=\"{width}\" customWidth=\"1\"/>"
                );
            }
            text.push_str("</cols>");
        }
        text.push_str("<sheetData>");
        self.written = 1;
        text.push_str("<row r=\"1\">");
        for (c, at) in self.columns.iter().zip(&self.letters) {
            let _ = write!(text, "<c r=\"{at}1\" s=\"1\" t=\"inlineStr\"><is><t>");
            text_into(&mut text, c);
            text.push_str("</t></is></c>");
        }
        text.push_str("</row>");
        self.sheet = Some(Sheet {
            part: self.begin("xl/worksheets/sheet1.xml", out),
            deflate: Deflate::new(),
            text,
        });
        Ok(())
    }

    /// The next row into the sheet; false after the last.
    fn row(&mut self, text: &mut String) -> io::Result<bool> {
        if !self.rows.next(&mut self.row)? {
            return Ok(false);
        }
        if self.written > MAX_ROWS {
            return Err(io::Error::other(format!(
                "the result has more rows than Excel holds ({MAX_ROWS}); download it as CSV"
            )));
        }
        self.written += 1;
        let n = self.written;
        let _ = write!(text, "<row r=\"{n}\">");
        for (i, at) in self.letters.iter().enumerate() {
            let v = cell(self.row.fields(), i);
            if super::reply::plain_number(&v) {
                let _ = write!(text, "<c r=\"{at}{n}\"><v>{v}</v></c>");
                continue;
            }
            let _ = write!(
                text,
                "<c r=\"{at}{n}\" t=\"inlineStr\"><is><t xml:space=\"preserve\">"
            );
            text_into(text, &v);
            text.push_str("</t></is></c>");
        }
        text.push_str("</row>");
        Ok(true)
    }

    /// The archive's directory and end.
    fn directory(&self, out: &mut Vec<u8>) -> io::Result<()> {
        let start = self.sent + out.len() as u64;
        for p in &self.parts {
            out.extend_from_slice(&0x0201_4b50_u32.to_le_bytes());
            out.extend_from_slice(&[20, 0, 20, 0, 8, 0, 8, 0, 0, 0, 0, 0]);
            out.extend_from_slice(&p.crc.to_le_bytes());
            out.extend_from_slice(&small(p.packed)?);
            out.extend_from_slice(&small(p.size)?);
            out.extend_from_slice(&u16::try_from(p.name.len()).unwrap_or(0).to_le_bytes());
            out.extend_from_slice(&[0; 12]);
            out.extend_from_slice(&small(p.offset)?);
            out.extend_from_slice(p.name.as_bytes());
        }
        let size = self.sent + out.len() as u64 - start;
        let count = u16::try_from(self.parts.len()).unwrap_or(0).to_le_bytes();
        out.extend_from_slice(&0x0605_4b50_u32.to_le_bytes());
        out.extend_from_slice(&[0; 4]);
        out.extend_from_slice(&count);
        out.extend_from_slice(&count);
        out.extend_from_slice(&small(size)?);
        out.extend_from_slice(&small(start)?);
        out.extend_from_slice(&[0, 0]);
        Ok(())
    }

    fn step(&mut self, most: usize, out: &mut Vec<u8>) -> io::Result<()> {
        let Some(mut sheet) = self.sheet.take() else {
            return self.start(out);
        };
        loop {
            let more = self.row(&mut sheet.text)?;
            if !more {
                sheet.text.push_str("</sheetData>");
                if let Some(last) = self.letters.last().filter(|_| self.written > 1) {
                    let _ = write!(
                        sheet.text,
                        "<autoFilter ref=\"A1:{last}{}\"/>",
                        self.written
                    );
                }
                sheet.text.push_str("</worksheet>");
            }
            if !more || sheet.text.len() >= 64 << 10 {
                let b = sheet.text.as_bytes();
                sheet.part.crc = crc32(sheet.part.crc, b);
                sheet.part.size += b.len() as u64;
                sheet.deflate.write(b);
                sheet.text.clear();
                let packed = sheet.deflate.take();
                sheet.part.packed += packed.len() as u64;
                out.extend_from_slice(&packed);
            }
            if !more {
                let packed = sheet.deflate.finish();
                sheet.part.packed += packed.len() as u64;
                out.extend_from_slice(&packed);
                self.end(sheet.part, out)?;
                self.directory(out)?;
                self.done = true;
                return Ok(());
            }
            if out.len() >= most {
                self.sheet = Some(sheet);
                return Ok(());
            }
        }
    }
}

/// A size as the archive keeps it, in 32 bits.
fn small(n: u64) -> io::Result<[u8; 4]> {
    u32::try_from(n)
        .map(u32::to_le_bytes)
        .map_err(|_| io::Error::other("the workbook is too large; download it as CSV"))
}

impl Make for Workbook {
    fn more(&mut self, most: usize, out: &mut Vec<u8>) -> io::Result<bool> {
        if self.done {
            return Ok(false);
        }
        let before = out.len();
        self.step(most, out)?;
        self.sent += (out.len() - before) as u64;
        Ok(!self.done)
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::panic)]
mod tests {
    use super::*;
    use crate::solutions::excel::workbook_csv;

    fn made(title: &str, csv: &str) -> Vec<u8> {
        let path = std::env::temp_dir().join(format!(
            "mimir-book-{}-{}.csv",
            std::process::id(),
            csv.len()
        ));
        std::fs::write(&path, csv).unwrap();
        let (header, rows) = Rows::open(&path).unwrap();
        let mut book = Workbook::new(title, header, rows);
        let mut out = Vec::new();
        loop {
            let mut piece = Vec::new();
            let more = book.more(1 << 16, &mut piece).unwrap();
            out.append(&mut piece);
            if !more {
                break;
            }
        }
        std::fs::remove_file(&path).unwrap();
        out
    }

    #[test]
    fn a_workbook_reads_back_as_its_rows() {
        let csv = "id,\"a <b>, \"\"c\"\" & d\",n\n007, spaced ,1.50\n8,\"two\nlines\",-3\n9,,x\n";
        let back = workbook_csv(&made("a/b", csv), 1 << 20).unwrap();
        assert_eq!(
            String::from_utf8(back).unwrap(),
            "id,\"a <b>, \"\"c\"\" & d\",n\n007,spaced,1.5\n8,\"two\nlines\",-3\n9,,x\n"
        );
        let mut long = String::from("id,name\n");
        for i in 0..50_000 {
            long.push_str(&format!("{i},person number {i}\n"));
        }
        let back = workbook_csv(&made("long", &long), 64 << 20).unwrap();
        assert!(back == long.as_bytes());
        // A header alone.
        assert_eq!(workbook_csv(&made("", "a,b\n"), 100).unwrap(), b"a,b\n");
    }

    #[test]
    fn names_sheets_and_columns_as_go_does() {
        assert_eq!(sheet_name(" [a]:b "), "a  b");
        assert_eq!(sheet_name("***"), "Result");
        assert_eq!(sheet_name(&"é".repeat(40)).chars().count(), 31);
        let names: Vec<String> = [0, 25, 26, 51, 52, 701, 702, 16_383].map(letters).to_vec();
        assert_eq!(names, ["A", "Z", "AA", "AZ", "BA", "ZZ", "AAA", "XFD"]);
    }
}
