// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! The salespeople a plan is made for: read from a table, and checked.
//! Go's `readSalespeople` and `checkSalespeople`.

use std::collections::HashSet;

use mimir_data::plain::go_parse_float;
use mimir_data::text::go_quote;

use super::settings::Person;
use super::table::{atoi, column, minute_of, money, on_earth, Table};

const ID: &[&str] = &["id", "salesperson_id", "salesman_id"];
const NAME: &[&str] = &["name", "salesperson_name"];
const AREA: &[&str] = &["area", "territory", "region", "branch"];
const LAT: &[&str] = &["start_latitude", "latitude", "lat"];
const LON: &[&str] = &["start_longitude", "longitude", "lon", "lng"];
const START: &[&str] = &["day_start_minute", "day_start", "start_minute", "start"];
const END: &[&str] = &["day_end_minute", "day_end", "end_minute", "end"];
const MOST: &[&str] = &["max_visits", "visits_per_day"];
const GOAL: &[&str] = &["monthly_target", "target", "sales_target", "month_target"];
const SOLD: &[&str] = &[
    "sold_this_month",
    "sold",
    "sales_this_month",
    "month_to_date",
];

/// Up to `n` of `list`, with "…" when there are more. Go's `firstN`.
pub fn first_n<S: AsRef<str>>(list: &[S], n: usize) -> Vec<String> {
    let mut out: Vec<String> = list.iter().take(n).map(|s| s.as_ref().to_owned()).collect();
    if list.len() > n {
        out.push("…".into());
    }
    out
}

/// Reads salespeople from a table, or says why they can't be.
pub fn read_salespeople(b: &[u8]) -> Result<Vec<Person>, String> {
    let t = Table::read(b)?;
    let at = |names: &[&str]| column(&t.header, names);
    if at(&["customer_id", "customer", "customer_code", "customer_name"]).is_some() {
        return Err("This looks like the customers file, not the salespeople: it has a customer_id column. The salespeople file has one row per salesperson, with id, start_latitude and start_longitude.".into());
    }
    let (id, lat, lon) = (at(ID), at(LAT), at(LON));
    let missing: Vec<&str> = [
        (id, "id"),
        (lat, "start_latitude"),
        (lon, "start_longitude"),
    ]
    .into_iter()
    .filter(|(i, _)| i.is_none())
    .map(|(_, name)| name)
    .collect();
    if !missing.is_empty() {
        let columns = if missing.len() > 1 {
            "columns"
        } else {
            "column"
        };
        return Err(format!(
            "The salespeople have no {} {columns}. They need id, start_latitude and start_longitude; the file has {}.",
            missing.join(", "),
            first_n(&t.header, 8).join(", ")
        ));
    }
    let (name, area, start, end) = (at(NAME), at(AREA), at(START), at(END));
    let (most, goal, sold) = (at(MOST), at(GOAL), at(SOLD));
    let mut out = Vec::new();
    for row in 0..t.len() {
        let cell = |c| t.cell(row, c);
        if cell(id).is_empty() {
            continue;
        }
        let place = go_parse_float(cell(lat)).zip(go_parse_float(cell(lon)));
        // `check_salespeople` names those without a place.
        let (lat, lon) = place.unwrap_or((f64::NAN, f64::NAN));
        out.push(Person {
            id: cell(id).to_owned(),
            name: cell(name).to_owned(),
            area: cell(area).to_owned(),
            lat,
            lon,
            start: minute_of(cell(start)).unwrap_or(0),
            end: minute_of(cell(end)).unwrap_or(0),
            max_visits: atoi(cell(most)).unwrap_or_else(|n| n),
            target: money(cell(goal)),
            sold: money(cell(sold)),
        });
    }
    if out.is_empty() {
        return Err("There are no salespeople in the table.".into());
    }
    Ok(out)
}

/// Who a message is about: one by name, or how many with some of them.
fn who(ids: &[&str]) -> String {
    match ids {
        [one] => format!("Salesperson {} has", go_quote(one)),
        _ => format!(
            "{} salespeople ({}) have",
            ids.len(),
            first_n(ids, 5).join(", ")
        ),
    }
}

/// Checks that salespeople can be planned for: no id twice, at most
/// `most`, each with a place and a working day.
pub fn check_salespeople(people: &[Person], most: usize) -> Result<(), String> {
    if people.is_empty() {
        return Err("Add at least one salesperson.".into());
    }
    if people.len() > most {
        return Err(format!(
            "{} salespeople; at most {most} can be planned at once.",
            people.len()
        ));
    }
    let mut seen = HashSet::with_capacity(people.len());
    let (mut no_place, mut bad_hours) = (Vec::new(), Vec::new());
    for sp in people {
        if sp.id.is_empty() {
            return Err("Every salesperson needs an id.".into());
        }
        if !seen.insert(sp.id.as_str()) {
            return Err(format!("Salesperson {} is there twice.", go_quote(&sp.id)));
        }
        if !on_earth(sp.lat, sp.lon) {
            no_place.push(sp.id.as_str());
        }
        if (sp.start != 0 || sp.end != 0) && sp.end <= sp.start {
            bad_hours.push(sp.id.as_str());
        }
    }
    if !no_place.is_empty() {
        return Err(format!("{} no start place. Give each one start_latitude and start_longitude in degrees, such as -6.2 and 106.8.", who(&no_place)));
    }
    if !bad_hours.is_empty() {
        return Err(format!("{} a working day that ends before it starts. Use day_start_minute and day_end_minute like 08:00 and 17:00.", who(&bad_hours)));
    }
    Ok(())
}
