// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! The results against those the Go server made of the same settings and
//! rows: made-up customers with every kind of cell, with numbers written
//! badly, places off the earth, ids missing and rows cut short.

use std::collections::BTreeMap;
use std::io::Read;
use std::sync::Arc;

use mimir_data::gotime::days_from_civil;
use serde_json::Value;

use super::super::ready::Make;
use super::super::timeline::periods_ahead;
use super::super::{given, List, Shape};
use super::{make, on, Made};
use crate::solutions::plan::list_key;

fn strings(v: &Value) -> Vec<String> {
    let cells = v.as_array().into_iter().flatten();
    cells.map(|c| c.as_str().unwrap().to_owned()).collect()
}

fn table(v: &Value) -> Vec<Vec<String>> {
    v.as_array().into_iter().flatten().map(strings).collect()
}

/// Whether two values are the same, 1 and 1.0 being so.
fn same(a: &Value, b: &Value) -> bool {
    match (a, b) {
        (Value::Number(a), Value::Number(b)) => a.as_f64() == b.as_f64(),
        (Value::Array(a), Value::Array(b)) => {
            a.len() == b.len() && a.iter().zip(b).all(|(a, b)| same(a, b))
        }
        (Value::Object(a), Value::Object(b)) => {
            a.len() == b.len() && a.iter().all(|(k, a)| b.get(k).is_some_and(|b| same(a, b)))
        }
        (a, b) => a == b,
    }
}

fn result_of(case: &Value) -> Result<Made, String> {
    let list = |l: &Value| {
        let l = List {
            name: l["name"].as_str().unwrap().to_owned(),
            header: strings(&l["header"]),
            rows: table(&l["rows"]),
        };
        (list_key(&l.name), Arc::new(l))
    };
    let lists = case["lists"].as_array().into_iter().flatten();
    let own = case["own"].as_u64().unwrap();
    let mut shape = Shape::new(
        &case["result"],
        &strings(&case["columns"]),
        usize::try_from(own).unwrap(),
        case["main"].as_str().unwrap(),
        Arc::new(lists.map(list).collect()),
    )?;
    let rows = table(&case["rows"]);
    let Make::Timeline(t) = &mut shape.make else {
        return make(&shape, rows);
    };
    // The Go server's were made on 31 January 2026.
    let every = case["result"]["every"].as_str().unwrap_or("week");
    t.periods = periods_ahead(days_from_civil(2026, 1, 31), every, t.periods.len());
    let mut asked = shape.expand(given(rows), &on)?;
    let mut made = Vec::new();
    while let Some(mut row) = asked.rows.next()? {
        let width = strings(&case["columns"]).len();
        row.resize(width.max(row.len()), String::new());
        row[usize::try_from(own).unwrap()] = made.len().to_string();
        made.push(row);
    }
    assert_eq!(made.len(), asked.total);
    assert_eq!(made, table(&case["made"]));
    make(&shape, made)
}

fn differs(case: &Value) -> Option<String> {
    let error = case["err"].as_str().unwrap_or("");
    let made = match result_of(case) {
        Ok(made) if error.is_empty() => made,
        Err(e) if e == error => return None,
        Ok(_) => return Some(format!("a result, not {error:?}")),
        Err(e) => return Some(format!("{e:?}, not {error:?}")),
    };
    if made.header != strings(&case["header"]) {
        return Some(format!("header {:?}, not {}", made.header, case["header"]));
    }
    let rows = table(&case["out"]);
    if let Some(i) = (0..rows.len().max(made.rows.len())).find(|&i| rows.get(i) != made.rows.get(i))
    {
        return Some(format!(
            "row {i}\n {:?}, not\n {:?}",
            made.rows.get(i),
            rows.get(i)
        ));
    }
    let key = case["key"].as_u64().map(|k| usize::try_from(k).unwrap());
    if made.key != key {
        return Some(format!("key {:?}, not {key:?}", made.key));
    }
    if !same(&made.notes, &case["notes"]) {
        return Some(format!("notes\n {}, not\n {}", made.notes, case["notes"]));
    }
    None
}

#[test]
fn makes_what_go_makes() {
    let path = concat!(env!("CARGO_MANIFEST_DIR"), "/testdata/shapes.json.gz");
    let mut b = Vec::new();
    flate2::read::GzDecoder::new(std::fs::File::open(path).unwrap())
        .read_to_end(&mut b)
        .unwrap();
    let cases: Vec<Value> = serde_json::from_slice(&b).unwrap();
    let mut wrong = BTreeMap::<String, Vec<String>>::new();
    for (i, case) in cases.iter().enumerate() {
        if let Some(why) = differs(case) {
            let shape = case["result"]["shape"].as_str().unwrap_or("");
            let settings = &case["result"];
            let why = format!("case {i}: {why}\n {settings}");
            wrong.entry(shape.to_owned()).or_default().push(why);
        }
    }
    for (shape, wrong) in &wrong {
        println!("{shape}: {} wrong", wrong.len());
        for why in wrong.iter().take(3) {
            println!("{}", why.chars().take(3000).collect::<String>());
        }
    }
    assert!(cases.len() > 100 && wrong.is_empty());
}
