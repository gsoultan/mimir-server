// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! The answers people checked, as rows of the table their model learned from.
//!
//! The work is done on whole files, so do it away from a serving core.

use std::collections::{HashMap, HashSet};

use mimir_data::gofmt::sprint_float;
use mimir_data::keys::{Key, Keys};
use mimir_store as tables;
use mimir_training::renew::{add_rows, Added};

use super::newer::header;
use crate::csv;
use crate::datasets::schema::Column;
use crate::quality::answers::whole_label;
use crate::quality::store::fields;

/// A question's cells by column, with the right answer among them.
type Row = HashMap<String, String>;

/// Checked answers, and the examples they join.
pub struct Answered {
    pub answers: Vec<tables::Answer>,
    /// The answers the model picks from, each in full.
    pub labels: Vec<String>,
    /// The column of the right answers, and the columns beside it.
    pub target: String,
    pub cols: Vec<Column>,
    /// The examples as they came, before any fixes.
    pub came: Vec<u8>,
    /// The examples with their fixes made; none without any.
    pub fixed: Option<Vec<u8>>,
}

impl Answered {
    /// The examples as they came, with the answers after them that aren't
    /// among them yet. An answer given to several questions alike is added
    /// for each.
    ///
    /// Fixes change cells and leave columns out, so a question can be about
    /// an example as it came or as it is since: either way it is no new one.
    /// Beside the files, this holds the answers' cells and a [`Key`] of each
    /// example.
    pub fn join(self) -> mimir_training::Result<Added> {
        let mut rows = self.rows();
        if let Some(fixed) = self.fixed {
            let (left, _) = header(&fixed);
            leave_out(&mut rows, &fixed, &left);
            drop(fixed);
            leave_out(&mut rows, &self.came, &left);
        }
        // The answers alone are too few to read as a table, so they come
        // with the examples before them.
        let (cols, _) = header(&self.came);
        add_rows(&self.came, &csv_of(&cols, &rows))
    }

    /// Each question's cells, written as the examples are, and its right
    /// answer.
    fn rows(&self) -> Vec<Row> {
        let row = |a: &tables::Answer| {
            let mut row = fields(&a.fields).unwrap_or_default();
            for c in &self.cols {
                if let Some(cell) = row.get_mut(&c.name) {
                    *cell = c.plain(cell).into_owned();
                }
            }
            let truth = match a.label.is_empty() {
                // A model that gives a number names no label.
                true => sprint_float(a.truth_value),
                false => whole_label(&self.labels, &a.truth_label).to_owned(),
            };
            row.insert(self.target.clone(), truth);
            row
        };
        self.answers.iter().map(row).collect()
    }
}

/// Leaves out the rows that a table has already, going by the columns `cols`
/// alone.
fn leave_out(rows: &mut Vec<Row>, table: &[u8], cols: &[String]) {
    let mut keys = Keys::default();
    let mut key = |row: &Row| keys.of(cols.iter().map(|c| row.get(c).map_or("", |v| v.trim())));
    let of: Vec<Key> = rows.iter().map(&mut key).collect();
    let mut new: HashSet<Key> = of.iter().copied().collect();

    let (names, _) = header(table);
    let places: Vec<_> = cols
        .iter()
        .map(|c| names.iter().position(|n| n == c))
        .collect();
    let mut from = csv::Reader::new(table);
    from.trim_leading_space = true;
    let mut row = csv::Record::default();
    // A line that can't be read ends it: adding the rows says what is wrong.
    while from.read_into(&mut row) == csv::Step::Record && !new.is_empty() {
        let cell = |place: &Option<usize>| place.and_then(|i| row.fields().get(i));
        let cells = places.iter().map(|p| cell(p).map_or("", |v| v.trim()));
        new.remove(&keys.of(cells));
    }
    let mut of = of.iter();
    rows.retain(|_| of.next().is_some_and(|key| new.contains(key)));
}

/// Rows as a CSV with these columns.
fn csv_of(cols: &[String], rows: &[Row]) -> Vec<u8> {
    let mut out = String::new();
    csv::write_record(&mut out, cols);
    for row in rows {
        let cell = |c: &String| row.get(c).map_or("", String::as_str);
        csv::write_cells(&mut out, cols.iter().map(cell));
    }
    out.into_bytes()
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use chrono::Utc;
    use serde_json::{json, Value};

    use super::*;

    /// An answer to a question with these fields that was checked.
    fn answer(asked: Value, label: &str, truth: (&str, f64)) -> tables::Answer {
        tables::Answer {
            id: String::new(),
            create_time: Utc::now(),
            model_id: String::new(),
            version_id: String::new(),
            label: label.to_owned(),
            value: 0.0,
            confidence: 0.0,
            fields: asked,
            feedback_time: Some(Utc::now()),
            truth_label: truth.0.to_owned(),
            truth_value: truth.1,
            correct: false,
            shadow_of: String::new(),
            agrees: false,
            looks: None,
        }
    }

    fn column(name: &str, kind: &str, reads: &str) -> Column {
        Column {
            name: name.to_owned(),
            kind: kind.to_owned(),
            reads: reads.to_owned(),
            ..Column::default()
        }
    }

    #[test]
    fn a_question_about_an_example_is_no_new_one() {
        let ask = |width: &str| answer(json!({ "width": width }), "apple", ("pear", 0.0));
        let answered = |asked: &[&str]| Answered {
            answers: asked.iter().map(|w| ask(w)).collect(),
            labels: vec!["apple".to_owned(), "pear".to_owned()],
            target: "kind".to_owned(),
            cols: vec![column("width", "number", "comma")],
            came: b"width,crate,kind\n1.5,a,pear\n,b,pear\n4,c,apple\n".to_vec(),
            fixed: Some(b"width,kind\n1.5,pear\n2.75,pear\n4,apple\n".to_vec()),
        };
        // As it is written there and as people write it, as it came without
        // its width, and with the one that was filled in.
        for asked in ["1.5", " 1,5", "", "-", "2,75"] {
            let joined = answered(&[asked]).join().unwrap();
            assert_eq!(joined.added, 0, "{asked:?}");
        }
        // Another answer to the same question is another row, and so is a
        // question that two people asked, twice.
        let joined = answered(&["4", "9", "9", "1.5"]).join().unwrap();
        let rows = "4,,pear\n9,,pear\n9,,pear\n";
        assert_eq!(joined.added, 3);
        assert!(joined.table.ends_with(rows.as_bytes()));
        let mut plain = answered(&["1,5", "9"]);
        plain.fixed = None;
        // The crate is missed as long as no fix leaves it out.
        assert_eq!(plain.join().unwrap().added, 2);
    }

    #[test]
    fn a_number_is_answered_with_a_number() {
        let answered = Answered {
            answers: vec![answer(json!({"size": "3"}), "", ("", 2.5))],
            labels: Vec::new(),
            target: "price".to_owned(),
            cols: vec![column("size", "number", "usual")],
            came: b"size,price\n1,1.5\n".to_vec(),
            fixed: None,
        };
        let joined = answered.join().unwrap();
        assert_eq!(joined.table, b"size,price\n1,1.5\n3,2.5\n");
    }
}
