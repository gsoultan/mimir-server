// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! What of a workbook's styles its cells' values are written with: the
//! number formats, Excel's own and the workbook's.

use std::collections::HashMap;

use super::codes::{self, Section};
use super::gostr::parse_int;
use super::numfmt;
use super::schema::Node;
use super::Bad;

/// The longest number format that is carried out, in bytes. Excel lets one
/// have 255 letters.
const LONGEST_CODE: usize = 1024;

/// excelize's `builtInNumFmt`. The numbers it leaves out mean another
/// format in every language of Excel, and no format here as in Go.
fn built_in(id: i64) -> Option<&'static str> {
    Some(match id {
        0 => "general",
        1 => "0",
        2 => "0.00",
        3 => "#,##0",
        4 => "#,##0.00",
        9 => "0%",
        10 => "0.00%",
        11 => "0.00E+00",
        12 => "# ?/?",
        13 => "# ??/??",
        14 => "mm-dd-yy",
        15 => "d-mmm-yy",
        16 => "d-mmm",
        17 => "mmm-yy",
        18 => "h:mm AM/PM",
        19 => "h:mm:ss AM/PM",
        20 => "hh:mm",
        21 => "hh:mm:ss",
        22 => "m/d/yy hh:mm",
        37 => "#,##0 ;(#,##0)",
        38 => "#,##0 ;[red](#,##0)",
        39 => "#,##0.00 ;(#,##0.00)",
        40 => "#,##0.00 ;[red](#,##0.00)",
        41 => r#"_(* #,##0_);_(* \(#,##0\);_(* "-"_);_(@_)"#,
        42 => r#"_("$"* #,##0_);_("$"* \(#,##0\);_("$"* "-"_);_(@_)"#,
        43 => r#"_(* #,##0.00_);_(* \(#,##0.00\);_(* "-"??_);_(@_)"#,
        44 => r#"_("$"* #,##0.00_);_("$"* \(#,##0.00\);_("$"* "-"??_);_(@_)"#,
        45 => "mm:ss",
        46 => "[h]:mm:ss",
        47 => "mm:ss.0",
        48 => "##0.0E+0",
        49 => "@",
        _ => return None,
    })
}

/// An int field as Go holds it once decoded: parsed without the spaces
/// around it, zero when empty (the decoding checked that it parses).
fn int_of(s: Option<&str>) -> i64 {
    s.map_or(0, |s| parse_int(s.trim(), 64).unwrap_or(0))
}

/// The number formats of a workbook's cells.
pub struct Styles {
    /// The number of each cell style's format.
    formats: Vec<i64>,
    /// The workbook's own formats.
    codes: HashMap<i64, String>,
    /// Those that a cell has been written with; None has no format.
    read: HashMap<i64, Option<Vec<Section>>>,
    /// Whether its dates count from 1904.
    date1904: bool,
}

impl Styles {
    pub fn of(styles: &Node, date1904: bool) -> Styles {
        let formats = styles
            .node("CellXfs")
            .map(|c| c.nodes("Xf").map(|x| int_of(x.str("NumFmtID"))).collect());
        let mut codes = HashMap::new();
        for f in styles
            .node("NumFmts")
            .iter()
            .flat_map(|f| f.nodes("NumFmt"))
        {
            let newer = f.str("FormatCode16").filter(|c| !c.is_empty());
            let code = newer.or(f.str("FormatCode")).unwrap_or_default();
            // Of two with one number, the first counts.
            codes
                .entry(int_of(f.str("NumFmtID")))
                .or_insert_with(|| code.to_owned());
        }
        Styles {
            formats: formats.unwrap_or_default(),
            codes,
            read: HashMap::new(),
            date1904,
        }
    }

    /// excelize's `formattedValue`: the value as the cell style `style`
    /// shows it. `number` says that it is one, or a date.
    pub fn show(&mut self, style: i64, value: String, number: bool) -> Result<String, Bad> {
        if style == 0 {
            return Ok(value);
        }
        let format = usize::try_from(style).ok();
        let Some(&id) = format.and_then(|i| self.formats.get(i)) else {
            return Ok(value);
        };
        let codes = &self.codes;
        let sections = self.read.entry(id).or_insert_with(|| {
            let code = codes.get(&id).map(String::as_str).or_else(|| built_in(id));
            code.filter(|c| c.len() <= LONGEST_CODE).map(codes::parse)
        });
        match sections {
            Some(sections) => Ok(numfmt::show(sections, &value, self.date1904, number)),
            None if codes.get(&id).is_some_and(|c| c.len() > LONGEST_CODE) => Err(Bad(format!(
                "it has a number format longer than {LONGEST_CODE} letters"
            ))),
            None => Ok(value),
        }
    }
}
