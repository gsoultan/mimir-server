// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

mod go;
mod nearby;
mod people;
mod shapes;

use std::sync::Arc;

use serde_json::Value;

use super::{given, List, Lists, Shape, Shaped};
use crate::solutions::plan::list_key;

/// A stop that never says so.
fn on() -> bool {
    false
}

fn strings(cells: &[&str]) -> Vec<String> {
    cells.iter().map(|c| (*c).to_owned()).collect()
}

fn table(rows: &[&[&str]]) -> Vec<Vec<String>> {
    rows.iter().map(|r| strings(r)).collect()
}

/// A list's name, its columns and its rows.
type Given<'a> = (&'a str, &'a [&'a str], &'a [&'a [&'a str]]);

fn lists(all: &[Given<'_>]) -> Arc<Lists> {
    let list = |(name, header, rows): &Given<'_>| {
        let l = List {
            name: (*name).to_owned(),
            header: strings(header),
            rows: table(rows),
        };
        (list_key(name), Arc::new(l))
    };
    Arc::new(all.iter().map(list).collect())
}

/// Every row of a result.
fn read(shaped: &mut Shaped<'_>) -> Result<Vec<Vec<String>>, String> {
    let mut rows = Vec::new();
    while let Some(row) = shaped.rows.next()? {
        rows.push(row);
    }
    Ok(rows)
}

/// A result with its rows read.
#[derive(Debug)]
struct Made {
    header: Vec<String>,
    rows: Vec<Vec<String>>,
    key: Option<usize>,
    notes: Value,
}

fn make(shape: &Shape, rows: Vec<Vec<String>>) -> Result<Made, String> {
    let mut shaped = shape.apply(given(rows), &on)?;
    Ok(Made {
        rows: read(&mut shaped)?,
        header: shaped.header,
        key: shaped.key,
        notes: shaped.notes.unwrap_or(Value::Null),
    })
}

/// A shape whose columns are all the list's own.
fn shape(result: &Value, header: &[&str], lists: &Arc<Lists>) -> Result<Shape, String> {
    Shape::new(
        result,
        &strings(header),
        header.len(),
        "",
        Arc::clone(lists),
    )
}

impl Made {
    fn header(&self) -> String {
        self.header.join("|")
    }

    fn column(&self, i: usize) -> Vec<&str> {
        self.rows.iter().map(|r| r[i].as_str()).collect()
    }

    /// The warnings it notes.
    fn warnings(&self) -> Vec<&str> {
        let all = self.notes["warnings"].as_array().into_iter().flatten();
        all.map(|w| w.as_str().unwrap()).collect()
    }
}
