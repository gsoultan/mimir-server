// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! An Excel workbook's first sheet as CSV, as Go's `workbookCSV`
//! (solutionfiles.go) reads it with excelize.

/// Why a workbook can't be read.
#[derive(Debug, PartialEq)]
pub enum Bad {
    /// Go's error, for people.
    Why(String),
    /// Something only the Go server reads.
    NotHere(String),
}

/// Go's `workbookCSV`: the first sheet's rows as CSV, blank rows above the
/// header left out and every row as wide as the header.
pub fn workbook_csv(_b: &[u8], _max: usize) -> Result<Vec<u8>, Bad> {
    Err(Bad::NotHere(
        "Excel workbooks are read by the Go server.".into(),
    ))
}
