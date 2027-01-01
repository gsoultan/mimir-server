// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! What is known of a dataset's columns when its rows are read again: how
//! they are written, which says when a row happened, and which give the
//! answer away.
#![allow(clippy::unwrap_used)]

mod common;

use std::collections::HashMap;
use std::fmt::Write;

use common::{settings, table, taught};
use mimir_data::schema::Column;
use mimir_data::table::{parse_table, Table};
use mimir_data::tidy;
use mimir_training::jobs::Dataset;
use mimir_training::refresh::{keep_picks, tidy as tidy_like};

fn parse(csv: impl AsRef<[u8]>, target: &str, known: &[Column]) -> Table {
    parse_table(csv.as_ref(), target, &HashMap::new(), known).unwrap()
}

fn column(name: &str, kind: &str, reads: &str) -> Column {
    Column {
        name: name.into(),
        kind: kind.into(),
        reads: reads.into(),
        ..Column::default()
    }
}

fn of<'a>(columns: &'a [Column], name: &str) -> &'a Column {
    columns.iter().find(|c| c.name == name).unwrap()
}

/// A table as a program set to Indonesian writes it: prices from 100 to
/// 5.050, one in five unknown, and dear from 2.500 up.
fn shop() -> String {
    let mut b = String::from("harga;lunas;kelas\n");
    for i in 0..100 {
        let v = 100 + i * 50;
        let price = match v {
            _ if i % 5 == 4 => "NULL".to_owned(),
            1000.. => format!("{}.{:03}", v / 1000, v % 1000),
            _ => v.to_string(),
        };
        let paid = ["Ya", "tidak", "", "TIDAK"][i % 4];
        let class = if v >= 2500 { "mahal" } else { "murah" };
        writeln!(b, "{price};{paid};{class}").unwrap();
    }
    b
}

#[test]
fn unknown_cells_are_kept_apart() {
    let td = tidy::read(shop().as_bytes(), false, &[]);
    let t = parse(&td.csv, "kelas", &td.known());
    let (price, paid) = (of(&t.columns, "harga"), of(&t.columns, "lunas"));
    assert_eq!((&*price.kind, &*price.reads), ("number", "comma"));
    assert_eq!((price.blank, price.min, price.max), (true, 100.0, 5000.0));
    assert_eq!((&*paid.kind, paid.blank), ("yesno", true));
    let empty = mimir_data::schema::IS_EMPTY;
    let names = ["harga", "lunas"].map(|n| [n.to_owned(), format!("{n}{empty}")]);
    assert_eq!(t.features, names.concat());
    for (i, row) in t.x.as_chunks::<4>().0.iter().enumerate() {
        assert_eq!(row[1] != 0.0, i % 5 == 4, "row {i}");
        assert_eq!(row[3] != 0.0, i % 4 == 2, "row {i}");
    }
    // A column stays as it was taught when fresh rows leave fewer empty.
    let fresh = "100,ya,murah\n3000,tidak,mahal\n".repeat(20);
    let again = parse(format!("harga,lunas,kelas\n{fresh}"), "kelas", &t.columns);
    assert!(of(&again.columns, "harga").blank);
}

/// A dataset from before columns said how they are written keeps its
/// reading: its models learned 1.250 as one and a quarter.
#[test]
fn old_datasets_are_read_as_before() {
    let like = |columns| Dataset {
        columns,
        ..Dataset::default()
    };
    let old = like(vec![
        column("harga", "number", ""),
        column("lunas", "yesno", ""),
    ]);
    let b = b"harga,lunas,kelas\n1.250,YES,mahal\n950,,murah\n";
    assert_eq!(tidy_like(b, &old), (b.to_vec(), Vec::new()));
    let rows = "1.250,yes,mahal\n950,,murah\n,no,murah\n".repeat(20);
    let t = parse(format!("harga,lunas,kelas\n{rows}"), "kelas", &[]);
    let c = of(&t.columns, "harga");
    assert_eq!((&*c.reads, c.blank, c.min), ("", false, 1.25));
    assert_eq!(t.features.len(), 2);
    assert_eq!(c.plain("1.250"), "1.250");

    // One with a style reads fresh rows the way it did.
    let now = like(vec![
        Column {
            blank: true,
            ..column("harga", "number", "comma")
        },
        column("kelas", "category", "usual"),
    ]);
    let (rows, known) = tidy_like(b"harga;kelas\n1.250;mahal\nn/a;murah\n", &now);
    assert_eq!(rows, b"harga,kelas\n1250,mahal\n,murah\n");
    assert!(of(&known, "harga").blank);
}

/// The only column of dates says when a row happened, and the latest rows
/// are then the ones a run is scored on.
#[test]
fn the_only_dates_say_when() {
    let mut csv = String::from("signup,segment,units\n");
    for i in 0..100 {
        let (month, day) = (1 + i / 28, 1 + i % 28);
        writeln!(csv, "2025-{month:02}-{day:02},{},{i}", ["a", "b"][i % 2]).unwrap();
    }
    let t = parse(&csv, "units", &[]);
    assert_eq!((&*t.date_column, t.when.len()), ("signup", t.rows));
    assert_eq!(t.date_columns, ["signup"]);
    let made = taught(
        "number-boost",
        &table(csv, "units"),
        settings(1, 64, 1e-3, 0.2),
    );
    let r = made.report.unwrap();
    let story = r.story.unwrap();
    assert_eq!((&*r.kept_by, &*story.kept_by), ("signup", "signup"));
    assert_eq!((r.examples, r.last_ticket), (20, 0));
}

#[test]
fn a_person_picks_the_dates() {
    // The dates sit in a column not named like a time, beside one that is
    // but holds none.
    let mut csv = String::from("signup,period_code,segment,units\n");
    for i in 0..100 {
        let at = (i * 37) % 100;
        let (month, day) = (1 + at / 28, 1 + at % 28);
        let part = ["a", "b"][i % 2];
        writeln!(csv, "2025-{month:02}-{day:02},P{},{part},{i}", i % 7).unwrap();
    }
    let auto = parse(&csv, "units", &[]);
    assert_eq!((&*auto.date_column, &*auto.date_picked), ("", ""));
    for name in ["signup", "period_code"] {
        assert!(auto.date_columns.iter().any(|c| c == name), "{name}");
    }
    let pick = |name| Column {
        when: true,
        ..column(name, "", "")
    };
    let picked = parse(&csv, "units", &[pick("signup")]);
    assert_eq!(
        (&*picked.date_column, &*picked.date_picked),
        ("signup", "signup")
    );
    assert_eq!(picked.when.len(), picked.rows);
    assert!(of(&picked.columns, "signup").when);
    // One that holds no dates is said, and nothing is used.
    let wrong = parse(&csv, "units", &[pick("segment")]);
    assert_eq!((&*wrong.date_column, &*wrong.date_picked), ("", "segment"));
    assert!(wrong.when.is_empty());
    // A fresh read keeps the pick.
    let fresh = vec![column("signup", "", ""), column("segment", "", "")];
    let kept = keep_picks(fresh, &picked.columns);
    assert_eq!([kept[0].when, kept[1].when], [true, false]);
}

#[test]
fn a_column_that_gives_the_answer_away_is_named() {
    let tells = |t: &Table| -> Vec<String> {
        let all = t.columns.iter().zip(&t.profile);
        let some = all.filter(|(_, p)| p.tells_answer);
        some.map(|(c, _)| c.name.clone()).collect()
    };
    let mut csv = String::from("tickets,days_to_close,price,closed\n");
    for i in 0..600 {
        let closed = i % 3 == 0;
        let days = if closed { 1 + i % 20 } else { -1 };
        writeln!(csv, "{},{days},{},{closed}", i % 9, (i * 7) % 50).unwrap();
    }
    assert_eq!(tells(&parse(csv, "closed", &[])), ["days_to_close"]);

    // A number answer and the same number under another name.
    let mut csv = String::from("rooms,price_ex_tax,price\n");
    for i in 0..200 {
        let p = 100 + (i * 13) % 400;
        writeln!(csv, "{},{:.2},{p}", 1 + i % 5, f64::from(p) / 1.1).unwrap();
    }
    assert_eq!(tells(&parse(csv, "price", &[])), ["price_ex_tax"]);

    // Of several answers, one told apart by a single number is real: the
    // shortest petals are one kind of iris.
    let mut csv = String::from("petal,sepal,kind\n");
    for i in 0..600 {
        let petal = match i % 3 {
            0 => 1.0 + f64::from(i % 7) / 10.0,
            _ => 3.0 + f64::from(i % 23) / 10.0,
        };
        let kind = ["setosa", "versicolor", "virginica"][i as usize % 3];
        writeln!(csv, "{petal:.1},{},{kind}", i % 11).unwrap();
    }
    assert!(tells(&parse(csv, "kind", &[])).is_empty());
}
