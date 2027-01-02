// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! What is read from uploads, and the reports of boxes, set against the
//! answers of the Go server in testdata/reading.json.

#![allow(clippy::unwrap_used, clippy::panic)]

mod common;

use base64::prelude::{Engine, BASE64_STANDARD};
use common::Upload;
use ferrostat::vision::{BBox, Detection};
use mimir_arch::media::SCENE_SIZE;
use mimir_arch::Unwatched;
use mimir_teach::boxes::Sees;
use mimir_teach::writing::{Example, Message};
use mimir_teach::{boxes, boxreport, masks, writing, Error};
use serde_json::Value;

fn go(part: &str) -> Vec<Value> {
    let all: Value = serde_json::from_str(include_str!("../testdata/reading.json")).unwrap();
    all[part].as_array().unwrap().clone()
}

fn text(v: &Value) -> String {
    v.as_str().unwrap().to_owned()
}

fn list<T>(v: &Value, f: impl Fn(&Value) -> T) -> Vec<T> {
    v.as_array()
        .map(|a| a.iter().map(f).collect())
        .unwrap_or_default()
}

fn bytes(v: &Value) -> Vec<u8> {
    BASE64_STANDARD.decode(v.as_str().unwrap()).unwrap()
}

/// The error Go gave, or the value to compare.
fn outcome<T>(got: Result<T, Error>, go: &Value) -> Option<T> {
    let want = go["Error"].as_str().unwrap();
    match got {
        Ok(v) => {
            assert_eq!(want, "", "{go}");
            Some(v)
        }
        Err(e) => {
            assert_eq!(e.to_string(), want, "{go}");
            None
        }
    }
}

#[test]
fn writing_is_read() {
    for case in go("writing") {
        let input = text(&case["In"]);
        let Some(w) = outcome(writing::parse(input.as_bytes()), &case) else {
            continue;
        };
        let want = list(&case["Examples"], |e| {
            if !e["Messages"].is_null() {
                return Example::Chat(list(&e["Messages"], |m| Message {
                    role: text(&m["Role"]),
                    content: text(&m["Content"]),
                }));
            }
            match (text(&e["Prompt"]), text(&e["Completion"])) {
                (prompt, completion) if completion.is_empty() => Example::Passage(prompt),
                (prompt, completion) => Example::Completion { prompt, completion },
            }
        });
        assert_eq!(w.examples, want, "{input:?}");
        assert_eq!(w.kinds(), list(&case["Kinds"], text));
    }
    let not_text = writing::parse(b"caf\xe9").unwrap_err().to_string();
    assert_eq!(
        not_text,
        "training: bad table: the file isn't text: save it as UTF-8 text or JSON Lines"
    );
}

#[test]
fn boxes_are_read() {
    for case in go("boxes") {
        let mut files = Upload::new(list(&case["Files"], |f| (text(f), Vec::new())));
        files
            .0
            .insert(text(&case["Name"]), text(&case["CSV"]).into_bytes());
        let Some(t) = outcome(boxes::read_boxes(&files), &case) else {
            continue;
        };
        let want = &case["Table"];
        assert_eq!(t.photos, list(&want["Photos"], text));
        assert_eq!(t.labels, list(&want["Labels"], text));
        assert_eq!(t.missing, list(&want["Missing"], text));
        assert_eq!(t.things as u64, want["Things"].as_u64().unwrap());
        for (photo, boxes) in t.photos.iter().zip(&t.boxes) {
            let want = list(&want["Boxes"][photo], |b| boxes::RawBox {
                label: text(&b["Label"]),
                x1: b["X1"].as_f64().unwrap(),
                y1: b["Y1"].as_f64().unwrap(),
                x2: b["X2"].as_f64().unwrap(),
                y2: b["Y2"].as_f64().unwrap(),
            });
            assert_eq!(*boxes, want, "{photo}");
        }
    }
}

#[test]
fn colours_are_read() {
    for case in go("colours") {
        let got = masks::read_colours("labels.csv", text(&case["CSV"]).as_bytes());
        let Some((labels, colours)) = outcome(got, &case) else {
            continue;
        };
        assert_eq!(labels, list(&case["Labels"], text));
        let want = list(&case["Colours"], |c| {
            let c = list(c, |v| v.as_u64().unwrap() as u8);
            [c[0], c[1], c[2]]
        });
        assert_eq!(colours, want);
    }
}

/// The lists in a ZIP are read however a spreadsheet saves them: with a byte
/// order mark in front, and with semicolons where the comma is for decimals.
#[test]
fn lists_a_spreadsheet_saved_are_read() {
    let boxes = "photo,what,left,top,right,bottom\ncat.jpg,cat,1,2,30,40\n";
    let colours = "colour,what\n#ff0000,cat\n#00ff00,dog\n";
    let saved = |list: &str| {
        let semicolons = list.replace(',', ";");
        [
            format!("\u{feff}{list}"),
            semicolons.clone(),
            format!("\u{feff}{semicolons}"),
            format!("\u{feff}sep=;\n{semicolons}"),
        ]
    };
    let boxes_of = |list: &str| {
        let mut files = Upload::new(vec![("cat.jpg".to_owned(), Vec::new())]);
        files.0.insert("boxes.csv".to_owned(), list.into());
        let t = boxes::read_boxes(&files).map_err(|e| format!("{list:?}: {e}"));
        let t = t.unwrap();
        (t.photos, t.labels, t.boxes)
    };
    let want = boxes_of(boxes);
    assert_eq!((want.0.len(), want.2[0].len()), (1, 1));
    for list in saved(boxes) {
        assert_eq!(boxes_of(&list), want, "{list:?}");
    }
    let colours_of = |list: &str| {
        let read = masks::read_colours("labels.csv", list.as_bytes());
        read.map_err(|e| format!("{list:?}: {e}")).unwrap()
    };
    let want = colours_of(colours);
    assert_eq!(want.0, ["cat", "dog"]);
    for list in saved(colours) {
        assert_eq!(colours_of(&list), want, "{list:?}");
    }
}

/// Where Excel writes a comma before the decimals, it puts semicolons between
/// the cells. A dot before them is read in such a file too, as some tools
/// write it.
#[test]
fn boxes_with_decimal_commas_are_where_they_are_said_to_be() {
    let boxes_of = |list: &str| {
        let mut files = Upload::new(vec![("cat.jpg".to_owned(), Vec::new())]);
        files.0.insert("boxes.csv".to_owned(), list.into());
        let mut t = boxes::read_boxes(&files).unwrap();
        let boxes = t.boxes.remove(0).into_iter();
        boxes.map(|b| [b.x1, b.y1, b.x2, b.y2]).collect::<Vec<_>>()
    };
    let sized = "photo;what;left;top;width;height\n";
    let row = |numbers: &str| format!("{sized}cat.jpg;cat;{numbers}\n");
    let commas = row("12,5;30,25;100,5;80,75");
    let there = vec![[12.5, 30.25, 113.0, 111.0]];
    assert_eq!(boxes_of(&commas), there);
    assert_eq!(boxes_of(&commas.replace(',', ".")), there);
    // Three digits after either mark, as tools write them.
    let there = vec![[12.125, 30.0, 112.125, 80.0]];
    let to = "photo;what;left;top;right;bottom\ncat.jpg;cat;12,125;30;112,125;80\n";
    assert_eq!(boxes_of(to), there);
    assert_eq!(boxes_of(&to.replace(',', ".")), there);
    // Each column is read by all of its cells.
    let two = format!("{commas}cat.jpg;cat;1.200,5;7;20;30,5\n");
    assert_eq!(boxes_of(&two)[1], [1200.5, 7.0, 1220.5, 37.5]);
    // Where a comma stands between the cells, one in a number is between its
    // thousands.
    let wide = "photo,what,left,top,width,height\ncat.jpg,cat,\"1,250\",2,30,40\n";
    assert_eq!(boxes_of(wide), [[1250.0, 2.0, 1280.0, 42.0]]);
}

/// A list of colours is no longer read once there are too many of them: the
/// broken line after them isn't reached.
#[test]
fn too_many_colours_are_refused_at_once() {
    let colours = |n: usize, end: &str| {
        let row = |i| format!("#{i:06x},thing {i}\n");
        let rows: String = (1..=n).map(row).collect();
        masks::read_colours("labels.csv", format!("colour,what\n{rows}{end}").as_bytes())
    };
    let (labels, colours_read) = colours(255, "").unwrap();
    assert_eq!((labels.len(), colours_read.len()), (255, 255));
    for (n, end) in [(256, ""), (256, "\"broken\n"), (300_000, "")] {
        assert_eq!(
            colours(n, end).unwrap_err().to_string(),
            "training: bad table: at most 255 kinds of thing"
        );
    }
}

#[test]
fn masks_are_read() {
    for (i, case) in go("masks").iter().enumerate() {
        let got = masks::read_mask(
            &bytes(&case["File"]),
            &[[255, 0, 0], [0, 200, 10]],
            SCENE_SIZE,
        );
        match got {
            Ok(classes) => {
                assert_eq!(case["Error"], "", "mask {i}");
                assert!(classes == bytes(&case["Classes"]), "mask {i}");
            }
            Err(e) => assert_eq!(e, text(&case["Error"]), "mask {i}"),
        }
    }
}

fn detections(v: &Value) -> Vec<Vec<Detection>> {
    list(v, |photo| {
        list(photo, |d| {
            let number = |v: &Value| v.as_f64().unwrap();
            Detection {
                bbox: BBox {
                    x1: number(&d["X1"]),
                    y1: number(&d["Y1"]),
                    x2: number(&d["X2"]),
                    y2: number(&d["Y2"]),
                },
                score: number(&d["Score"]),
                class: d["Class"].as_u64().unwrap() as usize,
            }
        })
    })
}

#[test]
fn zips_are_loaded() {
    for case in go("loaded") {
        let files = Upload::new(list(&case["Files"], |f| {
            (text(&f["Name"]), bytes(&f["Data"]))
        }));
        let of_masks = case["Masks"].as_bool().unwrap();
        assert_eq!(masks::has_masks(&files), of_masks);
        // Go's read them with fewer dots.
        let sees = Sees {
            side: SCENE_SIZE,
            ..Sees::default()
        };
        let got = if of_masks {
            masks::load(&files, 0.25, 42, sees, &Unwatched)
        } else {
            boxes::load(&files, 0.25, 42, sees, &Unwatched)
        };
        let Some(l) = outcome(got, &case) else {
            continue;
        };
        let b = l.photos;
        assert_eq!(b.labels, list(&case["Labels"], text));
        assert_eq!(b.truth, detections(&case["Truth"]));
        assert_eq!(b.pixels.len() as u64, case["Pixels"].as_u64().unwrap());
        assert_eq!(b.held as u64, case["Held"].as_u64().unwrap());
        assert_eq!(l.skipped as u64, case["Skipped"].as_u64().unwrap());
        assert_eq!(l.left, 0);
        let sums = |v: &[u8]| -> Vec<u64> {
            let one = (v.len() / b.truth.len()).max(1);
            let sum = |c: &[u8]| c.iter().map(|&v| u64::from(v)).sum();
            v.chunks(one).map(sum).collect()
        };
        assert_eq!(
            sums(&b.pixels),
            list(&case["Sums"], |v| v.as_u64().unwrap())
        );
        if of_masks {
            let want = list(&case["Classes"], |v| v.as_u64().unwrap());
            assert_eq!(sums(&b.masks), want);
        }
    }
}

#[test]
fn boxes_are_reported() {
    for case in go("reports") {
        let (found, truth) = (detections(&case["Found"]), detections(&case["Truth"]));
        let labels = list(&case["Labels"], text);
        let got = boxreport::box_report(&found, &truth, &labels);
        let want = &case["Report"];
        let Some(got) = got else {
            assert!(want.is_null());
            continue;
        };
        let near = |got: f64, want: &Value| {
            let want = want.as_f64().unwrap_or(0.0);
            assert!((got - want).abs() < 1e-12, "{got} against {want}");
        };
        assert_eq!(got.examples as u64, want["examples"].as_u64().unwrap());
        near(got.ap50, &want["ap50"]);
        near(got.ap75, &want["ap75"]);
        let classes = want["classes"].as_array().unwrap();
        assert_eq!(got.classes.len(), classes.len());
        for (got, want) in got.classes.iter().zip(classes) {
            assert_eq!(got.label, text(&want["label"]));
            near(got.precision, &want["precision"]);
            near(got.recall, &want["recall"]);
            near(got.f1, &want["f1"]);
            near(got.ap, &want["ap"]);
            near(got.support as f64, &want["support"]);
        }
    }
}
