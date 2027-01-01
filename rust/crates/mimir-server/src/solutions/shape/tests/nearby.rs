// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! The cases of internal/api's solutionnearby_test.go: recommendations from
//! what similar customers nearby have, and plans that take them along.

use std::sync::Arc;

use serde_json::{json, Value};

use super::super::{List, Lists};
use super::{lists, make, shape, strings, table, Made};
use crate::solutions::plan::list_key;

/// Customers around Monas in Jakarta, and one in Bandung.
const NEARBY: [[&str; 5]; 5] = [
    ["C1", "bakery", "-6.1754", "106.8272", ""],
    // 2.0015 km north of C1, written with decimal commas.
    ["C2", "Bakery", "-6,1574", "106,8272", ""],
    // 7.99 km east of C1.
    ["C3", "bakery", "-6.1754", "106.8995", ""],
    // 1 km from C1, but a cafe.
    ["C4", "cafe", "-6.1664", "106.8272", ""],
    // Bandung, 120 km away.
    ["C5", "bakery", "-6.9175", "107.6191", ""],
];

fn with(mut r: Value, more: &Value) -> Value {
    for (k, v) in more.as_object().unwrap() {
        r[k] = v.clone();
    }
    r
}

/// What [`NEARBY`]'s kind of rows are recommended, from who bought what.
fn nearby(settings: &Value, rows: &[[&str; 5]]) -> Made {
    let orders = lists(&[(
        "Orders",
        &["Customer_ID", "product", "qty"],
        &[
            &["C1", "flour", "10"],
            &["C2", "flour", "5"],
            &["C2", "yeast", "4"],
            &["C2", "yeast", "8"],
            &["C2", "butter", "2"],
            &["C3", "yeast", "6"],
            &["C3", "sugar", "50"],
            &["C3", "butter", "3"],
            &["C3", "butter", "-3"],
            &["C4", "coffee", "3"],
            &["C5", "chocolate", "7"],
        ],
    )]);
    let r = json!({
        "shape": "recommend", "key": "customer_id", "from_list": "orders", "item": "product",
        "same": "customer_category",
    });
    let header = [
        "customer_id",
        "customer_category",
        "latitude",
        "longitude",
        "radius_km",
    ];
    let sh = shape(&with(r, settings), &header, &orders).unwrap();
    make(&sh, rows.iter().map(|r| strings(r)).collect()).unwrap()
}

fn picks(made: &Made, id: &str) -> Vec<String> {
    let rows = made.rows.iter().filter(|r| r[0] == id);
    rows.map(|r| r[2..].join("|")).collect()
}

#[test]
fn offers_what_those_nearby_have() {
    let got = nearby(
        &json!({"near_km": "5", "from_amount": "qty", "top": 5}),
        &NEARBY,
    );
    assert_eq!(
        got.header(),
        "customer_id|Rank|product|Similar that have it|Usual amount an order|Compared with|Within km"
    );
    // Within 5 km C1 has only C2 of the same kind, who takes 4 and then 8
    // yeast: usually 6 an order. C4 is a cafe and C3 is 8 km away. Flour
    // C1 has already.
    assert_eq!(picks(&got, "C1"), ["yeast|1|6|1|5", "butter|1|2|1|5"]);
    // Nobody of its kind is near Bandung: it gets what every bakery has.
    // C3's butter all went back, so only C2 has butter.
    assert_eq!(
        picks(&got, "C5"),
        [
            "flour|2|7.5|3|",
            "yeast|2|6|3|",
            "sugar|1|50|3|",
            "butter|1|2|3|"
        ]
    );
    // Ranks count from 1 for each id.
    assert_eq!(got.column(1)[..2], ["1", "2"]);
}

#[test]
fn the_edge_of_the_circle() {
    // C2 is 2.0015 km from C1: in at 2.01 km, out at 2 km.
    for (km, want) in [("2.01", 2), ("2", 0), ("1.99", 0)] {
        let got = nearby(&json!({"near_km": km, "top": 5}), &NEARBY[..2]);
        let picks = picks(&got, "C1");
        let near = picks.iter().filter(|p| !p.ends_with('|')).count();
        assert_eq!(near, want, "{km} km: {picks:?}");
    }
}

#[test]
fn each_row_says_how_far_to_look_and_leads_have_nothing_yet() {
    let mut rows = NEARBY.to_vec();
    rows[0][4] = "10";
    // A lead with no orders yet, 300 m from C1.
    rows.push(["L1", "bakery", "-6.1754", "106.8300", "3"]);
    let r = json!({"near_km": "radius_km", "from_amount": "qty", "top": 3});
    let got = nearby(&r, &rows);
    // Within 10 km: C2 and C3. Yeast both have; sugar and butter one each,
    // sugar in larger amounts.
    assert_eq!(
        picks(&got, "C1"),
        ["yeast|2|6|2|10", "sugar|1|50|2|10", "butter|1|2|2|10"]
    );
    // The lead has nothing, so it is offered all C1 and C2 have.
    assert_eq!(
        picks(&got, "L1"),
        ["flour|2|7.5|2|3", "yeast|1|6|2|3", "butter|1|2|2|3"]
    );
    // C4, the only cafe, has nothing to be compared with.
    assert!(picks(&got, "C4").is_empty());
}

#[test]
fn keeps_what_they_have_at_any_distance() {
    // No km: C2 and C3 at any distance. Without an amount column every row
    // counts as having it, returns too. Flour, which C1 has, stays.
    let got = nearby(&json!({"keep_owned": true, "top": 5}), &NEARBY[..3]);
    assert_eq!(
        picks(&got, "C1"),
        ["butter|2|2|", "yeast|2|2|", "flour|1|2|", "sugar|1|2|"]
    );
}

#[test]
fn keeps_only_what_enough_of_them_have() {
    // C1 is compared with 2: butter and yeast are had by both (100%), flour
    // and sugar by one (50%).
    let both: &[&str] = &["butter|2|2|", "yeast|2|2|"];
    let all: &[&str] = &["butter|2|2|", "yeast|2|2|", "flour|1|2|", "sugar|1|2|"];
    for (share, want) in [(51, both), (100, both), (50, all)] {
        let r = json!({"keep_owned": true, "top": 5, "min_share": share});
        let got = nearby(&r, &NEARBY[..3]);
        assert_eq!(picks(&got, "C1"), want, "{share}%");
    }
}

#[test]
fn says_it_in_their_words() {
    let say = json!([
        {"what": "share", "op": "at_least", "value": 80, "text": "Hampir semua ({share}) toko serupa membeli {item}"},
        {"what": "usual", "op": "under", "value": 3, "text": "{have} dari {of} membeli sedikit {item}: {usual}"},
        {"what": "always", "text": "{have} of {of} buy {item}"},
    ]);
    let r = json!({"keep_owned": true, "top": 5, "from_amount": "qty", "say": say});
    let got = nearby(&r, &NEARBY[..3]);
    assert_eq!(got.header.last().unwrap(), "Says");
    let says: Vec<_> = picks(&got, "C1")
        .iter()
        .map(|p| p.rsplit('|').next().unwrap().to_owned())
        .collect();
    // Butter: C3's went back, so 1 of 2 with 2 an order, last as the least.
    assert_eq!(
        says,
        [
            "Hampir semua (100%) toko serupa membeli yeast",
            "1 of 2 buy sugar",
            "1 of 2 buy flour",
            "1 dari 2 membeli sedikit butter: 2"
        ]
    );
    // The usual amount needs the amount column.
    let orders = lists(&[("Orders", &["customer_id", "product"], &[])]);
    let r = json!({
        "shape": "recommend", "key": "customer_id", "from_list": "orders", "item": "product",
        "say": say,
    });
    let e = shape(&r, &["customer_id"], &orders).err().unwrap();
    assert!(e.contains("usual amount"), "{e}");
}

#[test]
fn lists_what_to_reorder_first() {
    // Each row is one product a customer takes, with a forecast; a lead has
    // a row with no product.
    let header = [
        "customer_id",
        "customer_category",
        "latitude",
        "longitude",
        "product",
        "units_next_month",
    ];
    let orders = lists(&[(
        "Orders",
        &["customer_id", "product"],
        &[
            &["C1", "flour"],
            &["C1", "sugar"],
            &["C2", "flour"],
            &["C2", "yeast"],
            &["C2", "butter"],
            &["C3", "yeast"],
            &["C3", "sugar"],
        ],
    )]);
    let r = json!({
        "shape": "recommend", "key": "customer_id", "from_list": "orders", "item": "product",
        "same": "customer_category", "top": 5, "reorder_item": "product",
        "reorder_by": "units_next_month", "reorder_top": 1,
    });
    let sh = shape(&r, &header, &orders).unwrap();
    let got = make(
        &sh,
        table(&[
            &["C1", "bakery", "-6.1754", "106.8272", "flour", "12"],
            &["C1", "bakery", "-6.1754", "106.8272", "sugar", "30"],
            &["C1", "bakery", "-6.1754", "106.8272", "salt", "0"],
            &["L1", "bakery", "-6.18", "106.83", "", ""],
            &["C2", "bakery", "-6.1574", "106.8272", "flour", "5"],
            &["C3", "bakery", "-6.1754", "106.8995", "yeast", "7"],
        ]),
    )
    .unwrap();
    assert_eq!(
        got.header(),
        "customer_id|Rank|product|Similar that have it|Compared with|Within km|units_next_month|For"
    );
    // C1: sugar to reorder (the top 1; salt at 0 isn't); flour, though not
    // reordered, it already has; then yeast and butter, new.
    assert_eq!(
        picks(&got, "C1"),
        ["sugar||||30|reorder", "yeast|2|2|||new", "butter|1|2|||new"]
    );
    // Each list ranks from 1: sugar first to reorder, yeast first new.
    let ranks = got.rows.iter().filter(|r| r[0] == "C1").map(|r| &r[1]);
    assert_eq!(ranks.collect::<Vec<_>>(), ["1", "1", "2"]);
    // The lead has nothing to reorder, only what the others have.
    assert_eq!(
        picks(&got, "L1"),
        [
            "flour|2|3|||new",
            "sugar|2|3|||new",
            "yeast|2|3|||new",
            "butter|1|3|||new"
        ]
    );
}

#[test]
fn calls_swapped_columns_swapped() {
    let header = [
        "customer_id",
        "customer_category",
        "latitude",
        "longitude",
        "radius_km",
    ];
    let orders = lists(&[("Orders", &["customer_id", "product"], &[&["C1", "flour"]])]);
    let r = json!({
        "shape": "recommend", "key": "customer_id", "from_list": "Orders", "item": "product",
        "near_km": "5",
    });
    let sh = shape(&r, &header, &orders).unwrap();
    let rows = table(&[
        &["C1", "bakery", "106.8272", "-6.1754", ""],
        &["C2", "bakery", "106.83", "-6.17", ""],
    ]);
    let e = make(&sh, rows).unwrap_err();
    assert!(e.contains("swapped"), "{e}");
}

#[test]
fn says_which_setting_doesnt_fit() {
    let header = ["customer_id", "lat", "lng"];
    let orders = lists(&[("Orders", &["customer", "product"], &[])]);
    let r = json!({
        "shape": "recommend", "key": "customer_id", "from_list": "orders",
        "from_key": "customer", "item": "product",
    });
    for (settings, want) in [
        (json!({"from_list": "Sales"}), "no list called Sales"),
        (json!({"from_key": ""}), "no column called customer_id"),
        (json!({"item": "sku"}), "no column called sku"),
        (json!({"from_amount": "qty"}), "no column called qty"),
        (json!({"near_km": "-1"}), "between 0 and"),
        (json!({"near_km": "radius"}), "no column called \"radius\""),
        (json!({"same": "segment"}), "no column called \"segment\""),
        (json!({"min_share": 101}), "between 0 and 100 percent"),
    ] {
        let e = shape(&with(r.clone(), &settings), &header, &orders);
        let e = e.err().unwrap();
        assert!(e.contains(want), "{settings}: {e}");
    }
    // lat and lng are found by name: swapped, they are said to be so.
    let sh = shape(&with(r, &json!({"near_km": "5"})), &header, &orders).unwrap();
    let e = make(&sh, table(&[&["C1", "106.8", "-6.2"]])).unwrap_err();
    assert!(e.contains("swapped"), "{e}");
}

#[test]
fn a_plan_takes_offers_along() {
    // One row for each customer and product it takes, with a forecast; a
    // lead with none. Each gets one visit, put first by its total forecast.
    let header = [
        "customer_id",
        "customer_category",
        "latitude",
        "longitude",
        "product",
        "units_next_month",
    ];
    let orders = lists(&[(
        "Orders",
        &["customer_id", "product", "qty"],
        &[
            &["C1", "flour", "10"],
            &["C1", "sugar", "5"],
            &["C2", "flour", "4"],
            &["C2", "yeast", "2"],
            &["C2", "yeast", "4"],
            &["C2", "butter", "1"],
            &["C3", "yeast", "6"],
            &["C3", "sugar", "3"],
        ],
    )]);
    let r = json!({
        "shape": "plan", "people": [{"name": "Andi"}], "days": 1, "per_day": 8,
        "weekdays": [0, 1, 2, 3, 4, 5, 6], "start": "2027-01-04", "key": "customer_id",
        "by": "units_next_month", "from_list": "orders", "item": "product",
        "from_amount": "qty", "same": "customer_category", "top": 2,
        "reorder_item": "product", "reorder_by": "units_next_month",
    });
    let sh = shape(&r, &header, &orders).unwrap();
    let got = make(
        &sh,
        table(&[
            &["C1", "bakery", "-6.1754", "106.8272", "flour", "12"],
            &["C1", "bakery", "-6.1754", "106.8272", "sugar", "30"],
            &["L1", "bakery", "-6.18", "106.83", "", ""],
            &["C2", "bakery", "-6.1574", "106.8272", "yeast", "50"],
            &["C3", "bakery", "-6.1754", "106.8995", "yeast", "7"],
        ]),
    )
    .unwrap();
    assert!(got.header().ends_with("|Reorder|Try too"));
    let id = got.header.iter().position(|h| h == "customer_id").unwrap();
    let visits: Vec<_> = got
        .rows
        .iter()
        .map(|r| format!("{}: {}", r[id], r[r.len() - 2..].join(" | ")))
        .collect();
    // C2 (50) before C1 (12 + 30), then C3, then the lead with no forecast.
    // The lead isn't in the orders, so it isn't one of the others; C2
    // already takes flour, so it isn't offered.
    assert_eq!(
        visits,
        [
            "C2: yeast (50) | sugar (2/2, ~4)",
            "C1: sugar (30); flour (12) | yeast (2/2, ~4.5); butter (1/2, ~1)",
            "C3: yeast (7) | flour (2/2, ~7); butter (1/2, ~1)",
            "L1:  | flour (2/3, ~7); yeast (2/3, ~4.5)",
        ]
    );
    // Planned as routes, the visits offer the same.
    let route = json!({"route": true, "lat": "latitude", "lon": "longitude"});
    let sh = shape(&with(r, &route), &header, &orders).unwrap();
    let got = make(
        &sh,
        table(&[
            &["C1", "bakery", "-6.1754", "106.8272", "flour", "12"],
            &["C2", "bakery", "-6.1574", "106.8272", "yeast", "50"],
        ]),
    )
    .unwrap();
    assert!(got.header().ends_with("|Reorder|Try too"));
    assert_eq!(got.rows[0].len(), got.header.len());
}

#[test]
fn shows_names_beside_ids() {
    let header = [
        "customer_id",
        "name",
        "customer_category",
        "product_id",
        "units",
    ];
    let orders = lists(&[(
        "Orders",
        &["customer_id", "product_id", "name"],
        &[
            &["C1", "P1", "Flour"],
            &["C2", "P1", "Flour"],
            &["C2", "P2", ""],
            &["C2", "P2", "Yeast"],
            &["C2", "P3", ""],
        ],
    )]);
    let r = json!({
        "shape": "recommend", "key": "customer_id", "key_name": "name", "from_list": "orders",
        "item": "product_id", "item_name": "name", "top": 5, "reorder_item": "product_id",
        "reorder_by": "units", "say": [{"what": "always", "text": "Try {item}"}],
    });
    let sh = shape(&r, &header, &orders).unwrap();
    let got = make(
        &sh,
        table(&[
            &["C1", "", "bakery", "P1", "4"],
            &["C1", "Toko Maju", "bakery", "", ""],
            &["C9", "", "bakery", "", ""],
        ]),
    )
    .unwrap();
    // The names come last, and the second name column gets its own name.
    assert_eq!(
        got.header(),
        "customer_id|Rank|product_id|Similar that have it|Compared with|Within km|Says|units|For|name|name name"
    );
    let rows: Vec<_> = got.rows.iter().take(3).map(|r| r.join("|")).collect();
    assert_eq!(
        rows,
        [
            "C1|1|P1|||||4|reorder|Toko Maju|Flour",
            "C1|1|P2|1|1||Try Yeast||new|Toko Maju|Yeast",
            "C1|2|P3|1|1||Try P3||new|Toko Maju|",
        ]
    );
    assert_eq!(got.notes["key_name"], "name");
    assert_eq!(got.notes["item_name"], "name name");
    // A plan's offers go by name too.
    let plan = json!({
        "shape": "plan", "people_from_rows": true, "match_column": "customer_category",
        "keep": ["customer_id"], "start": "2027-01-04",
    });
    let sh = shape(&with(r.clone(), &plan), &header, &orders).unwrap();
    let got = make(&sh, table(&[&["C1", "Toko Maju", "bakery", "P1", "4"]])).unwrap();
    let row = &got.rows[0];
    assert_eq!(row[row.len() - 2..], ["Flour (4)", "Yeast (1/1); P3 (1/1)"]);
    let e = shape(&with(r, &json!({"item_name": "nope"})), &header, &orders);
    let e = e.err().unwrap();
    assert!(e.contains("no column called nope"), "{e}");
}

#[test]
fn results_by_number_show_names_too() {
    let header = ["id", "customer", "product_id", "product", "score", "date"];
    let none = Arc::new(Lists::new());
    let rows = table(&[
        &["C1", "Toko Maju", "P1", "Flour", "3", "2026-01-01"],
        &["C1", "Toko Maju", "P2", "Yeast", "9", "2026-01-02"],
    ]);
    let r = json!({
        "shape": "recommend", "key": "id", "key_name": "customer", "item": "product_id",
        "item_name": "product", "by": "score", "top": 1,
    });
    let sh = shape(&r, &header, &none).unwrap();
    let got = make(&sh, rows.clone()).unwrap();
    assert_eq!(got.header(), "id|Rank|product_id|score|customer|product");
    assert_eq!(got.rows[0].join("|"), "C1|1|P2|9|Toko Maju|Yeast");
    // Without names the result is as it always was.
    let r = with(r, &json!({"key_name": "", "item_name": ""}));
    let got = make(&shape(&r, &header, &none).unwrap(), rows).unwrap();
    assert_eq!(got.header(), "id|Rank|product_id|score");
    assert_eq!(got.notes, Value::Null);
    let r = json!({
        "shape": "timeline", "key": "id", "key_name": "customer", "date": "date",
        "value": "score", "ahead": 2,
    });
    let sh = shape(&r, &header, &none).unwrap();
    let first = sh.periods()[0].clone();
    let got = make(&sh, table(&[&["C1", "Toko Maju", "", "", "5", &first]])).unwrap();
    assert_eq!(got.rows[0].join("|"), "C1|5||Toko Maju");
    assert_eq!(got.header[3], "customer");
    // Keeping some columns keeps the name.
    let r = json!({"key": "id", "key_name": "customer", "keep": ["score"]});
    let got = make(&shape(&r, &header, &none).unwrap(), Vec::new()).unwrap();
    assert!(got.header().contains("customer"), "{}", got.header());
}

/// What a list of orders recommends to `rows`.
fn from_orders(settings: &Value, header: &[&str], rows: &[&[&str]], orders: List) -> Made {
    let r = json!({
        "shape": "recommend", "key": "customer_id", "from_list": "orders", "item": "product",
        "top": 5,
    });
    let lists = Lists::from([(list_key("orders"), Arc::new(orders))]);
    let sh = shape(&with(r, settings), header, &Arc::new(lists)).unwrap();
    make(&sh, table(rows)).unwrap()
}

#[test]
fn says_why_nothing_came_out() {
    let columns = strings(&["customer_id", "product", "country"]);
    let lines = table(&[
        &["C1", "flour"],
        &["C2", "flour"],
        &["C2", "yeast"],
        &["C3", "flour"],
        &["C3", "sugar"],
    ]);
    let orders = List::made("Orders", columns[..2].to_vec(), &lines);
    let header = ["customer_id", "country"];
    let country = json!({"same": "country"});
    // Matching on a country the order lines don't have: C1, asked on its
    // own, is like nobody in them.
    let got = from_orders(&country, &header, &[&["C1", "UK"]], orders.clone());
    assert!(got.rows.is_empty(), "{:?}", got.rows);
    let has = |got: &Made, part: &str| {
        let w = got.warnings();
        assert!(w.iter().any(|w| w.contains(part)), "{part:?} in {w:?}");
    };
    has(&got, "Orders has no country column");
    has(&got, "Nobody got a recommendation");
    has(&got, "1 of 1 had no one with the same country in Orders");

    // With the country in the order lines, C1 is compared with C2 and C3.
    let mut in_country = lines.clone();
    for row in &mut in_country {
        row.push("UK".into());
    }
    let in_country = List::made("Orders", columns.clone(), &in_country);
    let got = from_orders(&country, &header, &[&["C1", "UK"]], in_country);
    assert_eq!(got.rows.len(), 2, "yeast and sugar");
    assert!(got.warnings().is_empty(), "{:?}", got.warnings());

    // Each of yeast and sugar is had by 1 of 2: none reaches 80%.
    let share = json!({"min_share": 80});
    let got = from_orders(&share, &header[..1], &[&["C1"]], orders.clone());
    assert!(got.rows.is_empty());
    has(
        &got,
        "1 of 1 got nothing because no item is had by at least 80%",
    );

    // C4 has all the others have, so it gets nothing new.
    let mut all = lines.clone();
    let more = table(&[&["C4", "flour"], &["C4", "yeast"], &["C4", "sugar"]]);
    all.extend(more);
    let all = List::made("Orders", columns[..2].to_vec(), &all);
    let got = from_orders(&json!({}), &header[..1], &[&["C4"]], all);
    assert!(got.rows.is_empty());
    has(&got, "1 of 1 already have everything");

    // No ids at all.
    let got = from_orders(&json!({}), &header[..1], &[&[""]], orders);
    has(&got, "No row has a customer_id");
}
