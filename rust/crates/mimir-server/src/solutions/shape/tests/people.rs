// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! The cases of internal/api's solutionpeople_test.go: a plan's people
//! taken from its rows, and where they start.

use std::collections::HashMap;
use std::sync::Arc;

use serde_json::{json, Value};

use super::super::Lists;
use super::{make, shape, table};

/// The place a plan's notes say someone starts from.
fn start(notes: &Value, person: usize) -> (f64, f64) {
    let p = &notes["people"][person];
    (p["lat"].as_f64().unwrap(), p["lon"].as_f64().unwrap())
}

/// One person for each salesperson_id, named by the rows' name column,
/// each with only their own customers.
#[test]
fn a_plan_takes_its_people_from_the_rows() {
    let header = [
        "customer_id",
        "salesperson_id",
        "salesperson_name",
        "latitude",
        "longitude",
        "score",
    ];
    let rows = table(&[
        &["C1", "S-01", "Andi", "-6.10", "106.80", "5"],
        &["C2", "S-02", "Budi", "-6.20", "106.90", "9"],
        &["C3", "S-01", "Andi", "-6.12", "106.82", "7"],
        &["C4", "", "", "-6.15", "106.85", "8"],
        &["C5", "S-02", "Budi", "-6.22", "106.92", "1"],
    ]);
    let mut r = json!({
        "shape": "plan", "people_from_rows": true, "match_column": "salesperson_id",
        "people_name": "salesperson_name", "by": "score", "days": 2, "per_day": 1,
        "weekdays": [0, 1, 2, 3, 4, 5, 6], "start": "2027-01-04",
    });
    for route in [false, true] {
        if route {
            r["route"] = json!(true);
            r["lat"] = json!("latitude");
            r["lon"] = json!("longitude");
        }
        let sh = shape(&r, &header, &Arc::new(Lists::new())).unwrap();
        let made = make(&sh, rows.clone()).unwrap();
        let id = made.header.iter().position(|h| h == "customer_id").unwrap();
        let mut got: HashMap<&str, Vec<&str>> = HashMap::new();
        for row in &made.rows {
            got.entry(row[0].as_str()).or_default().push(&row[id]);
        }
        for ids in got.values_mut() {
            ids.sort_unstable();
        }
        // C4, whose is nobody's, is left out.
        let want = HashMap::from([("Andi", vec!["C1", "C3"]), ("Budi", vec!["C2", "C5"])]);
        assert_eq!(got, want, "route {route}");
        assert_eq!(made.notes["people"][0]["name"], "Andi");
        assert_eq!(made.notes["people"][1]["name"], "Budi");
        assert_eq!(made.notes["people"].as_array().unwrap().len(), 2);
        if route {
            let (lat, _) = start(&made.notes, 0);
            assert!((-6.12..=-6.10).contains(&lat), "Andi starts at {lat}");
        }
    }
}

/// Without a name column people are named by their value; without the
/// column that says whose a row is, the plan says to pick it.
#[test]
fn people_from_rows_need_their_column() {
    let header = ["customer_id", "salesperson_id"];
    let none = Arc::new(Lists::new());
    let mut r = json!({"shape": "assign", "people_from_rows": true});
    assert!(shape(&r, &header, &none).is_err());
    r["match_column"] = json!("salesperson_id");
    let sh = shape(&r, &header, &none).unwrap();
    let made = make(&sh, table(&[&["C1", "S-01"], &["C2", "S-02"]])).unwrap();
    let want = json!([{"name": "S-01", "rows": 1}, {"name": "S-02", "rows": 1}]);
    assert_eq!(made.notes["people"], want);
    let e = make(&sh, table(&[&["C1", ""]])).unwrap_err();
    assert_eq!(
        e,
        "No row says whose it is: the salesperson_id column is empty"
    );
}

/// A start place in the rows, such as one joined from a list of
/// salespeople, comes before the middle of their rows.
#[test]
fn people_start_where_the_rows_say() {
    let header = [
        "customer_id",
        "salesperson_id",
        "latitude",
        "longitude",
        "home_lat",
        "home_lon",
    ];
    let r = json!({
        "shape": "plan", "people_from_rows": true, "match_column": "salesperson_id",
        "people_lat": "home_lat", "people_lon": "home_lon", "route": true,
        "lat": "latitude", "lon": "longitude", "days": 1,
        "weekdays": [0, 1, 2, 3, 4, 5, 6], "start": "2027-01-04",
    });
    let sh = shape(&r, &header, &Arc::new(Lists::new())).unwrap();
    let made = make(
        &sh,
        table(&[
            &["C1", "S-01", "-6.10", "106.80", "", ""],
            &["C2", "S-01", "-6.12", "106.82", "-6.30", "106.70"],
        ]),
    );
    assert_eq!(start(&made.unwrap().notes, 0), (-6.30, 106.70));
}

/// Typed people without a place to start begin their day in the middle of
/// the rows they take.
#[test]
fn people_start_in_the_middle_of_their_rows() {
    let header = ["customer_id", "area", "latitude", "longitude"];
    let r = json!({
        "shape": "plan", "match_column": "area", "route": true,
        "people": [{"name": "Andi", "match": "north"}, {"name": "Budi", "match": "south"}],
        "lat": "latitude", "lon": "longitude", "days": 1,
        "weekdays": [0, 1, 2, 3, 4, 5, 6], "start": "2027-01-04",
    });
    let sh = shape(&r, &header, &Arc::new(Lists::new())).unwrap();
    let made = make(
        &sh,
        table(&[
            &["C1", "north", "-6.10", "106.80"],
            &["C2", "north", "-6.20", "106.90"],
            &["C3", "south", "-6.50", "106.70"],
        ]),
    );
    let (lat, _) = start(&made.unwrap().notes, 0);
    assert!((-6.16..=-6.14).contains(&lat), "Andi starts at {lat}");
}
