// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

use std::io::Read;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::time::{Duration, Instant};

use mimir_arch::media::Shown;
use mimir_arch::Spec;
use mimir_data::schema::Column;
use mimir_runtime::{Cancel, Cutoff};
use serde_json::Value;

use super::{unfit, Engine, Fault, Options, Ready, RowAsker};

/// A folder of a test's own, gone after it.
struct Folder(PathBuf);

impl Folder {
    fn new(name: &str) -> Folder {
        let at = std::env::temp_dir().join(format!("mimir-asking-{name}-{}", std::process::id()));
        std::fs::create_dir_all(&at).unwrap();
        Folder(at)
    }
}

impl Drop for Folder {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// A model the Go server taught: ready to be asked, with the rows it was
/// asked about and the label or number Go read in each answer.
struct Taught {
    model: Rc<Ready>,
    header: Vec<String>,
    rows: Vec<Vec<String>>,
    outputs: Vec<Vec<f32>>,
}

fn unzip(p: &Path) -> Vec<u8> {
    let mut out = Vec::new();
    let mut from = flate2::read::GzDecoder::new(std::fs::File::open(p).unwrap());
    from.read_to_end(&mut out).unwrap();
    out
}

fn taught(name: &str, at: &Folder) -> Taught {
    let dir = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../mimir-arch/testdata/models");
    let about: Value =
        serde_json::from_slice(&unzip(&dir.join(format!("{name}.json.gz")))).unwrap();
    let file = at.0.join(format!("{name}.mim"));
    std::fs::write(&file, unzip(&dir.join(format!("{name}.mim.gz")))).unwrap();
    let kind = mimir_arch::lookup(about["arch"].as_str().unwrap()).unwrap();
    let columns: Vec<Column> = about["columns"]
        .as_array()
        .unwrap()
        .iter()
        .map(Column::from_json)
        .collect();
    let header: Vec<String> = columns.iter().map(|c| c.name.clone()).collect();
    let (mut rows, mut outputs) = (Vec::new(), Vec::new());
    for q in about["asked"].as_array().unwrap() {
        let Ok(out) = serde_json::from_value(q["output"].clone()) else {
            continue;
        };
        outputs.push(out);
        let cell = |h: &String| q["fields"][h].as_str().unwrap_or_default().to_owned();
        rows.push(header.iter().map(cell).collect());
    }
    assert!(!rows.is_empty());
    let model = Rc::new(Ready {
        piece: 0,
        shown: Shown::default(),
        id: name.to_owned(),
        name: name.to_owned(),
        version_id: "v1".to_owned(),
        kind: kind.clone(),
        spec: Spec {
            input_shape: serde_json::from_value(about["shape"].clone()).unwrap(),
            labels: serde_json::from_value(about["labels"].clone()).unwrap(),
            ..Spec::default()
        },
        columns,
        features: serde_json::from_value(about["features"].clone()).unwrap(),
        cutoff: Cutoff::default(),
        worker_id: String::new(),
        key: name.to_owned(),
        weights: "sum".to_owned(),
        file,
    });
    Taught {
        model,
        header,
        rows,
        outputs,
    }
}

fn best(m: &Ready, out: &[f32]) -> String {
    let i = (0..out.len())
        .max_by(|&a, &b| out[a].total_cmp(&out[b]))
        .unwrap();
    m.spec.labels[i].clone()
}

#[test]
fn a_thousand_rows_answer() {
    kinetio::try_block_on(async {
        let at = Folder::new("rows");
        let engine = Engine::new(Options::here(""));
        for name in ["table-forest", "table-mlp", "number-boost", "number-linear"] {
            let t = taught(name, &at);
            let asker = RowAsker::new(name, Some(&t.model), &t.header, &[]).unwrap();
            let n = t.rows.len();
            let rows: Vec<&Vec<String>> = (0..1000).map(|i| &t.rows[i % n]).collect();
            let got = asker.ask(&engine, &rows, &Cancel::new()).await;
            assert_eq!(got.len(), rows.len());
            for (i, c) in got.iter().enumerate() {
                assert!(!c.bad, "{name}: {:?}", c.cells);
                assert_eq!(c.cells.len(), asker.added.len());
                let want = &t.outputs[i % n];
                if want.len() == 1 {
                    let v: f32 = c.cells[0].parse().unwrap();
                    let off = (v - want[0]).abs();
                    assert!(
                        off <= 1e-3 * want[0].abs().max(1.0),
                        "{name}: {v} for {want:?}"
                    );
                } else {
                    assert_eq!(c.cells[0], best(&t.model, want), "{name}");
                    let sure: f64 = c.cells[1].parse().unwrap();
                    assert!((0.0..=1.0).contains(&sure));
                }
            }
        }
    })
    .unwrap();
}

#[test]
fn many_wait_for_one_load() {
    kinetio::try_block_on(async {
        let at = Folder::new("load");
        let engine = Engine::new(Options::here(""));
        let t = taught("table-forest", &at);
        let asker = RowAsker::new("m", Some(&t.model), &t.header, &[]).unwrap();
        let row = [&t.rows[0]];
        let stop = Cancel::new();
        let asked = (0..50).map(|_| asker.ask(&engine, &row, &stop));
        for c in super::engine::all(asked).await {
            assert!(!c[0].bad, "{:?}", c[0].cells);
        }
        // Asked again after its file is gone, it is still in memory; let
        // go, it can't be read any more.
        std::fs::remove_file(&t.model.file).unwrap();
        let still = asker.ask(&engine, &row, &Cancel::new()).await;
        assert!(!still[0].bad);
        engine.forget("table-forest");
        let gone = asker.ask(&engine, &row, &Cancel::new()).await;
        assert!(gone[0].bad);
        let why = gone[0].cells.last().unwrap();
        assert!(why.starts_with("the model couldn't answer: "), "{why}");
    })
    .unwrap();
}

#[test]
fn rows_that_cannot_be_asked_say_why() {
    kinetio::try_block_on(async {
        let at = Folder::new("why");
        let t = taught("number-linear", &at);
        let engine = Engine::new(Options::here(""));
        let asker = RowAsker::new("m", Some(&t.model), &t.header, &[]).unwrap();
        // A stopped run answers none of its rows.
        let stop = Cancel::new();
        stop.cancel();
        let c = asker.ask(&engine, &t.rows, &stop).await;
        assert!(c
            .iter()
            .all(|c| c.bad && c.cells.last().unwrap() == "stopped"));
        // One with no time left says how long it may take.
        let late = engine
            .answer(&t.model, vec![0.0; t.model.spec.size()], Instant::now())
            .await;
        assert_eq!(late, Err(Fault::TimedOut));
        let hurried = Engine::new(Options {
            timeout: Duration::from_nanos(1),
            ..Options::here("")
        });
        let c = asker.ask(&hurried, &t.rows[..1], &Cancel::new()).await;
        assert_eq!(c[0].cells.last().unwrap(), "took longer than 1ns");
        // A server that leaves models to workers has none to ask.
        let away = Engine::new(Options {
            local: false,
            ..Options::here("")
        });
        let c = asker.ask(&away, &t.rows[..1], &Cancel::new()).await;
        assert_eq!(
            c[0].cells.last().unwrap(),
            "the model couldn't answer: no worker that can run it is connected"
        );
    })
    .unwrap();
}

/// A question of many parts ends with the first that has no answer: the others
/// would each take as long as an answer may when a worker is stuck.
#[test]
fn a_question_of_many_parts_ends_with_its_first_fault() {
    use std::cell::Cell;

    kinetio::try_block_on(async {
        let at = Folder::new("parts");
        let engine = Engine::new(Options::here(""));
        let t = taught("number-linear", &at);
        let size = t.model.spec.size();
        let taken = Cell::new(0);
        let parts = |wrong: usize| {
            taken.set(0);
            let taken = &taken;
            (0..1000).map(move |i| {
                taken.set(taken.get() + 1);
                // One too many for the model.
                vec![0.5; size + usize::from(i == wrong)]
            })
        };
        let never = Cancel::new();
        let whole = engine.answer_parts(&t.model, parts(2000), &never).await;
        assert_eq!((whole.unwrap().len(), taken.get()), (1000, 1000));
        let got = engine.answer_parts(&t.model, parts(300), &never).await;
        assert!(matches!(got, Err(Fault::Model(_))), "{got:?}");
        assert!((301..600).contains(&taken.get()), "{}", taken.get());
        let stop = Cancel::new();
        stop.cancel();
        let got = engine.answer_parts(&t.model, parts(2000), &stop).await;
        assert!(matches!(&got, Err(Fault::Model(e)) if e.is_cancelled()));
    })
    .unwrap();
}

#[test]
fn details_of_rows_fill_a_column_each() {
    let at = Folder::new("details");
    let t = taught("pull-details", &at);
    let asker = RowAsker::new("Details", Some(&t.model), &t.header, &[]).unwrap();
    let mut added = vec!["predicted".to_owned()];
    added.extend(t.model.spec.labels.iter().skip(1).cloned());
    added.push("problem".to_owned());
    assert_eq!(asker.added, added);
    kinetio::try_block_on(async {
        let engine = Engine::new(Options::here(""));
        let puller = engine.puller(&t.model).await.unwrap();
        // A row too short to hold the text says nothing.
        let mut rows = t.rows.clone();
        rows.push(Vec::new());
        let got = asker.ask(&engine, &rows, &Cancel::new()).await;
        let mut found = 0;
        for (row, c) in rows.iter().zip(&got) {
            let text = row.first().map_or("", String::as_str);
            let want: Vec<String> = puller.pull(text).into_iter().map(|d| d.text).collect();
            assert_eq!(c.cells[..want.len()], want[..]);
            assert!(!c.bad && c.cells.len() == added.len());
            found += want.iter().filter(|w| !w.is_empty()).count();
        }
        assert!(found > 0);
        // Read once, until it changes or is let go.
        let again = engine.puller(&t.model).await.unwrap();
        assert!(std::sync::Arc::ptr_eq(&puller, &again));
        engine.forget(&t.model.key);
        std::fs::write(&t.model.file, b"no model").unwrap();
        let why = "The model couldn't be read.";
        assert_eq!(asker.check(&engine).await, Err(why.to_owned()));
        let got = asker.ask(&engine, &rows, &Cancel::new()).await;
        assert!(got.iter().all(|c| c.bad && c.cells.last().unwrap() == why));
        // One stopped answers no more rows.
        let stop = Cancel::new();
        stop.cancel();
        std::fs::remove_file(&t.model.file).unwrap();
        engine.pullers().put(&t.model, puller);
        let got = asker.ask(&engine, &rows, &stop).await;
        assert!(got.iter().all(|c| c.cells.last().unwrap() == "stopped"));
    })
    .unwrap();
}

#[test]
fn an_asker_finds_its_columns() {
    let at = Folder::new("columns");
    let t = taught("table-forest", &at);
    let other = |h: &str| format!("their {h}");
    let theirs: Vec<String> = t.header.iter().map(|h| other(h)).collect();
    let none = RowAsker::new("Teams", Some(&t.model), &theirs, &[]);
    let why = none.err().unwrap();
    assert!(
        why.starts_with("None of the columns is one Teams reads. It reads channel, product, "),
        "{why}"
    );
    let matches: Vec<(String, String)> = t.header.iter().map(|h| (h.clone(), other(h))).collect();
    let asker = RowAsker::new("Teams", Some(&t.model), &theirs, &matches).unwrap();
    assert_eq!(asker.added, ["predicted", "confidence", "problem"]);
    kinetio::try_block_on(async {
        let engine = Engine::new(Options::here(""));
        let c = asker.ask(&engine, &t.rows, &Cancel::new()).await;
        for (c, want) in c.iter().zip(&t.outputs) {
            assert_eq!(c.cells[0], best(&t.model, want));
        }
    })
    .unwrap();
    let mut photo = Ready::clone(&t.model);
    photo.kind = mimir_arch::lookup("photo-cnn").unwrap().clone();
    assert_eq!(unfit(Some(&photo)), Some("it doesn't read table rows"));
    assert_eq!(
        RowAsker::new("Teams", None, &t.header, &[]).err().unwrap(),
        "Teams can't answer table rows: its type isn't available on this server anymore."
    );
}
