// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! Order forecasts and models from a history asked about the rows of a
//! list, against the Go server's own answers to the same questions, with
//! the models it taught (testdata/asked_forecasts). Needs
//! MIMIR_TEST_DATABASE_URL; without it each test says so and passes.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod common;

use common::asked::{list, text, Home};
use common::*;
use mimir_runtime::Cancel;
use mimir_server::visits::asking::{ForecastAsker, Histories};
use serde_json::Value;

/// The columns and rows of a list.
fn table(csv: &str) -> (Vec<String>, Vec<Vec<String>>) {
    let mut lines = csv
        .lines()
        .map(|l| l.split(',').map(str::to_owned).collect::<Vec<_>>());
    (lines.next().unwrap(), lines.collect())
}

/// Whether two cells say the same, numbers to within a rounding: the last
/// place of a model's float32 answer may differ with the machine, which
/// can tip an amount of money, a whole number, to the next one, and what
/// is expected of them, up to 1.6 times the amount, with it.
fn same(a: &str, b: &str) -> bool {
    let (Ok(x), Ok(y)) = (a.parse::<f64>(), b.parse::<f64>()) else {
        return a == b;
    };
    let last = if y.abs() < 1000.0 { 1.5e-4 } else { 1.6 };
    (x - y).abs() <= f64::max(last, 2e-6 * y.abs())
}

fn check(q: &Value, header: &[String], asker: &ForecastAsker, got: &[mimir_server::asking::Cells]) {
    let columns: Vec<String> = list(&q["columns"]);
    // A question's columns take its name: "Q", then "Q chance".
    let named = asker.added.iter().enumerate().map(|(i, c)| match i {
        0 => "Q".to_owned(),
        i if i + 1 == asker.added.len() => c.clone(),
        _ => format!("Q {c}"),
    });
    let mine: Vec<String> = header.iter().cloned().chain(named).collect();
    assert_eq!(mine, columns, "{q}");
    let rows: Vec<Vec<String>> = list(&q["rows"]);
    assert_eq!(got.len(), rows.len());
    for (g, want) in got.iter().zip(&rows) {
        let want = &want[header.len()..];
        // Go puts the question's name before what went wrong.
        let cells = g.cells.iter().enumerate().map(|(i, c)| match i {
            i if i + 1 == g.cells.len() && !c.is_empty() => format!("Q: {c}"),
            _ => c.clone(),
        });
        let cells: Vec<String> = cells.collect();
        assert_eq!(cells.len(), want.len());
        assert!(
            cells.iter().zip(want).all(|(a, b)| same(a, b)),
            "{cells:?} for {want:?} of {}",
            q["forecast"]
        );
        assert_eq!(g.bad, !cells.last().unwrap().is_empty());
    }
}

#[test]
fn rows_are_answered_as_go_answers_them() {
    if url_of_test().is_empty() {
        eprintln!("skipped: MIMIR_TEST_DATABASE_URL is not set");
        return;
    }
    let h = Home::new();
    kinetio::try_block_on(async {
        let (c, visits) = h.core();
        let db = c.db.get().await.unwrap();
        let kept = Histories::default();
        let today = h.asked["today"].as_i64().unwrap();
        let mut answered = 0;
        for q in h.asked["asks"].as_array().unwrap() {
            let (header, rows) = table(q["csv"].as_str().unwrap());
            let matches: Vec<(String, String)> = q["matches"]
                .as_object()
                .unwrap()
                .iter()
                .map(|(k, v)| (k.clone(), text(v)))
                .collect();
            let key = q["forecast"].as_str().unwrap();
            let f = kept.get(&visits, &h.row(key)).await.unwrap();
            let asker = match f.asker_on(today, "Q", &header, &matches) {
                Ok(a) => a,
                Err(why) => {
                    assert_eq!(Some(why.as_str()), q["error"].as_str(), "{q}");
                    continue;
                }
            };
            let engine = c.shelf.engine();
            let got = asker
                .ask(engine, &c.shelf, &db, &rows, &Cancel::new())
                .await;
            check(q, &header, &asker, &got);
            answered += got.len();

            let stop = Cancel::new();
            stop.cancel();
            let got = asker.ask(engine, &c.shelf, &db, &rows, &stop).await;
            assert_eq!(got.len(), rows.len());
            for g in got {
                assert_eq!(g.cells.last().unwrap(), "stopped");
                assert!(g.bad && g.cells.len() == asker.added.len());
            }
        }
        assert!(answered > 100, "{answered}");
    })
    .unwrap();
}

#[test]
fn a_forecast_is_read_once_and_again_when_it_was_taught() {
    if url_of_test().is_empty() {
        eprintln!("skipped: MIMIR_TEST_DATABASE_URL is not set");
        return;
    }
    let h = Home::new();
    kinetio::try_block_on(async {
        let (_, visits) = h.core();
        let kept = Arc::new(Histories::default());
        let row = h.row("chance");
        // Several at once wait for one reading.
        let mut going = Vec::new();
        for _ in 0..4 {
            let (kept, visits, row) = (kept.clone(), visits.clone(), row.clone());
            going.push(kinetio::spawn(async move {
                kept.get(&visits, &row).await.unwrap()
            }));
        }
        let mut read = Vec::new();
        for g in going {
            read.push(g.await.unwrap());
        }
        for f in &read {
            assert!(Arc::ptr_eq(f, &read[0]));
        }
        let again = kept.get(&visits, &row).await.unwrap();
        assert!(Arc::ptr_eq(&again, &read[0]));
        // Whoever gives up doesn't keep the others waiting.
        let taught = tables::VisitForecast {
            taught_at: Some(at("2026-03-01T00:00:00Z")),
            ..row.clone()
        };
        let brief = Duration::from_nanos(1);
        assert!(kinetio::time::timeout(brief, kept.get(&visits, &taught))
            .await
            .is_err());
        let fresh = kept.get(&visits, &taught).await.unwrap();
        assert!(!Arc::ptr_eq(&fresh, &read[0]));

        // What stands in the way is told in words.
        let untaught = tables::VisitForecast {
            chance_model_id: String::new(),
            taught_at: None,
            ..h.row("chance")
        };
        let why = |r: Result<_, String>| r.err().unwrap();
        assert_eq!(
            why(kept.get(&visits, &untaught).await),
            "Small will order isn't taught yet. Teach it, and use it once its model is made."
        );
        let mut both = h.row("both");
        both.amount_model_id = id();
        assert_eq!(
            why(kept.get(&visits, &both).await),
            "A model of the visit forecast Small orders was deleted. Teach it again."
        );
        both.amount_model_id = String::new();
        assert_eq!(
            why(kept.get(&visits, &both).await),
            "The visit forecast Small orders isn't taught yet. Teach it, and plan once both of its models are made."
        );
        let gone = h.data.0.join(format!("visit_forecasts/{}.log-0.csv", h.ids["yes"]));
        std::fs::remove_file(gone).unwrap();
        assert_eq!(
            why(kept.get(&visits, &h.row("yes")).await),
            "The uploaded invoices are gone. Make the model again with the files."
        );
    })
    .unwrap();
}
