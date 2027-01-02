// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! A newer file of a model's examples, checked against what the model learned
//! from: what changed, what its rows would teach, and the examples as they
//! will be.
//!
//! The work is done on whole files, so do it away from a serving core.

use std::collections::HashMap;

use kakarot::{Code, Error, Result};
use mimir_api::mimir::v1 as pb;
use mimir_runtime::Map;
use mimir_store as tables;
use mimir_training::archive::{Archive, NewZip};
use mimir_training::renew::{add_rows, compare_tables, Added, TableChange};
use sha2::{Digest, Sha256};

use crate::auth::{failed_precondition, hex};
use crate::csv;
use crate::datasets::archives::{bad_table, is_archive, made, Upload};
use crate::datasets::check::{check_table, INFO};
use crate::datasets::fixes::{bad_fix, columns, describe, hints};
use crate::datasets::keep::Rows;
use crate::datasets::reads::tidied;
use crate::datasets::schema::Column;
use crate::datasets::table::{read_table, Table, MAX_FEATURES, MAX_ROWS, MAX_TABLE_BYTES};
use crate::datasets::{archs, cleanup};
use crate::models::renew::kind_word;
use crate::text::go_quote;

/// How many of a file's columns are named when its answer is missing.
const NAMED: usize = 8;

/// A newer file, and what it is compared with.
pub struct Newer {
    /// The examples as they are.
    pub data: tables::Dataset,
    /// Their file before any fixes; none when it is missing.
    pub old: Option<Map>,
    pub rows: Rows,
    /// The data folder.
    pub home: String,
    /// Whether the file is written as the examples are: in plain form.
    pub plain: bool,
    /// How its rows join the examples; unspecified picks for itself.
    pub how: pb::FileUse,
    /// The hash and the name of the newer file sent last.
    pub last: Option<(String, String)>,
    /// Whether the examples are those the model's first run learned from.
    pub first: bool,
    /// Whether the model learns something else from the same file now.
    pub again: bool,
}

/// A newer file that was checked.
#[derive(Debug)]
pub struct Checked {
    pub check: pb::RenewCheck,
    pub how: pb::FileUse,
    /// The examples as they will be.
    pub data: tables::Dataset,
    /// What their files will hold.
    pub rows: Rows,
    pub added: i64,
    /// The hash of the file as it was sent.
    pub sum: String,
}

/// A newer ZIP with what people moved in the one before moved the same way,
/// and how many files those are. An older one that can't be read has none.
fn moved_as_before<'a>(
    new: &'a [u8],
    old: &[u8],
) -> Result<Option<(NewZip<'a>, usize)>, mimir_training::Error> {
    match Archive::open(old) {
        Ok(old) => Archive::open(new)?.moved_as_in(&old),
        Err(_) => Ok(None),
    }
}

/// Says that files of a newer ZIP stay where people moved them before.
fn as_moved(n: usize) -> pb::CheckNote {
    let (title, body) = if n == 1 {
        (
            "1 file is where you moved it before.".to_owned(),
            "It is the same as in the last ZIP, so it keeps the answer you gave it.",
        )
    } else {
        (
            format!("{n} files are where you moved them before."),
            "They are the same as in the last ZIP, so they keep the answers you gave them.",
        )
    };
    pb::CheckNote {
        level: INFO.into(),
        title,
        body: body.into(),
    }
}

impl Newer {
    /// Checks the file and works out the examples after it. The error says
    /// what to do about the file.
    pub fn check(mut self) -> Result<Checked> {
        fits(self.data.kind, self.file())?;
        let sum = hex(&Sha256::digest(self.file()));
        let was = columns(&self.data.columns);
        let mut known = Vec::new();
        if self.data.kind == archs::TABLE && self.plain {
            known.clone_from(&was);
        } else if self.data.kind == archs::TABLE {
            // Compared and added to as they came, before any fixes.
            let (plain, read) = tidied(self.file(), &was, false);
            known = read;
            if let Some(plain) = plain {
                self.rows = plain.into();
            }
        }
        if !self.again && self.old() == Some(self.file()) {
            return Err(same_file());
        }
        let mut check = pb::RenewCheck {
            previous_rows: self.data.rows,
            answer_column: self.data.target.clone(),
            ..pb::RenewCheck::default()
        };
        if let Some((last, name)) = self.last.take() {
            // Once rows were added the examples hold more than the file
            // sent, so the file itself is compared too.
            if !self.again && last == sum {
                return Err(same_file());
            }
            check.previous_file_name = name;
        } else if self.first {
            check.previous_file_name.clone_from(&self.data.name);
        }
        if is_archive(self.data.kind) {
            self.archive(check, sum, was)
        } else {
            self.table(check, sum, &was, &known)
        }
    }

    fn file(&self) -> &[u8] {
        self.rows.file.bytes()
    }

    fn old(&self) -> Option<&[u8]> {
        self.old.as_ref().map(Map::bytes)
    }

    /// A newer ZIP of photos or sounds. Such a file has every example, so
    /// it always replaces them.
    fn archive(self, mut c: pb::RenewCheck, sum: String, was: Vec<Column>) -> Result<Checked> {
        if self.how == pb::FileUse::Add {
            return Err(invalid(
                "Photos and sounds can only be replaced. Upload a ZIP with all of them, old and new.",
            ));
        }
        let mut upload = Upload {
            target: self.data.target.clone(),
            ..Upload::of(self.data.kind, self.rows)
        };
        // A table read before its cells were put in plain form stays so.
        if was.iter().any(|c| !c.reads.is_empty()) {
            upload.known = was;
            upload.tidy(&self.home)?;
        }
        let moved = self.old.as_ref().map_or(Ok(None), |old| {
            moved_as_before(upload.rows.file.bytes(), old.bytes()).map_err(bad_table)
        })?;
        let mut kept = 0;
        if let Some((zip, n)) = moved {
            let rows = made(&self.home, &zip)?;
            (upload.rows, kept) = (rows, n);
        }
        let (d, mut looked) = upload.describe()?;
        if kept > 0 {
            looked.notes.push(as_moved(kept));
        }
        let mut data = self.data;
        let before = Before::of(&data);
        // Photos in one folder teach only a model that spots odd ones, so
        // they can't stand in for photos of a few answers.
        if let [only] = d.labels.as_slice() {
            if before.answers.len() > 1 {
                return Err(invalid(format!(
                    "all photos are in one folder, {}, so there is nothing to tell apart. Add a folder for each other answer",
                    mimir_data::text::go_quote(only)
                )));
            }
        }
        let target = data.target.clone();
        describe(&mut data, &d);
        data.target = target;
        c.rows = data.rows;
        c.learn_rows = data.rows;
        c.suggested = pb::FileUse::Replace;
        c.r#use = pb::FileUse::Replace;
        c.fewer_rows = before.halved(&data);
        c.new_answers = before.new_answers(&data);
        c.relearns = !c.new_answers.is_empty() || before.features != data.features;
        c.data_check = Some(looked);
        Ok(Checked {
            how: pb::FileUse::Replace,
            added: data.rows,
            rows: upload.rows,
            data,
            check: c,
            sum,
        })
    }

    /// A newer table, which replaces the rows or is added to them.
    fn table(
        self,
        mut c: pb::RenewCheck,
        sum: String,
        was: &[Column],
        known: &[Column],
    ) -> Result<Checked> {
        let mut data = self.data;
        let target = data.target.clone();
        let mut learn = self.rows;
        has_answer(learn.file.bytes(), &target)?;
        let hints = hints(was);
        let parse = |b: &[u8]| read_table(b, &target, &hints, known);
        let old = self.old.as_ref().map(Map::bytes);
        let mut t = parse(learn.file.bytes()).map_err(invalid)?;
        let change = compare_tables(old.unwrap_or_default(), learn.file.bytes(), &target);
        let change = change.map_err(bad_table)?;
        if !self.again && change.identical {
            return Err(same_file());
        }
        c.rows = count(t.rows);
        c.overlap_rows = count(change.overlap);
        c.added_columns.clone_from(&change.added);
        c.removed_columns.clone_from(&change.removed);
        c.columns = i32::try_from(t.columns.len()).unwrap_or(i32::MAX);
        c.can_add = old.is_some() && change.same_columns();
        // Rows that are mostly new are a file of the new ones only.
        let mostly_new = change.overlap.saturating_mul(2) < change.rows;
        c.suggested = if c.can_add && mostly_new {
            pb::FileUse::Add
        } else {
            pb::FileUse::Replace
        };
        let how = match self.how {
            pb::FileUse::Unspecified => c.suggested,
            how => how,
        };
        c.r#use = how;

        let added = if how == pb::FileUse::Add {
            let old = old.filter(|_| c.can_add).ok_or_else(|| {
                invalid(format!(
                    "To add rows, the file needs the same columns as the examples. {} Choose Replace if the columns changed for good.",
                    column_change(&change)
                ))
            })?;
            let joined = join(old, learn.file.bytes())?;
            t = parse(&joined.table).map_err(too_many)?;
            learn = joined.table.into();
            c.duplicates = count(joined.duplicates);
            count(joined.added)
        } else {
            count(t.rows) - count(change.overlap)
        };
        let before = Before::of(&data);
        let fixes = cleanup::fixes_of(&data.fixes);
        if !fixes.is_empty() {
            // The newer rows are cleaned as the examples are.
            let fixed = cleanup::apply(learn.file.bytes(), &fixes);
            let (fixed, done) = fixed.map_err(|e| bad_fix(&e))?;
            t = parse(&fixed).map_err(invalid)?;
            learn = Rows {
                raw: Some(learn.file),
                ..Rows::from(fixed)
            };
            data.fixes = cleanup::fixes_json(&done);
        }
        describe(&mut data, &t.describe());
        c.learn_rows = data.rows;
        c.fewer_rows = how == pb::FileUse::Replace && before.halved(&data);
        c.new_answers = before.new_answers(&data);
        c.relearns = !change.same_columns() || !c.new_answers.is_empty();
        c.data_check = Some(looked(&t));
        Ok(Checked {
            check: c,
            how,
            data,
            rows: learn,
            added,
            sum,
        })
    }
}

fn looked(t: &Table) -> pb::DataCheck {
    check_table(None, t, &HashMap::new(), &[])
}

fn invalid(why: impl Into<String>) -> Error {
    Error::new(Code::INVALID, why)
}

fn count(n: usize) -> i64 {
    i64::try_from(n).unwrap_or(i64::MAX)
}

fn same_file() -> Error {
    Error::new(
        failed_precondition(),
        "This is the same file as last time, so there's nothing new to learn. Upload the newer file when it comes.",
    )
}

/// What a file looks like from its first bytes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Looks {
    Zip,
    Pdf,
    Excel,
    Binary,
    Text,
}

fn looks(b: &[u8]) -> Looks {
    if b.starts_with(b"PK\x03\x04") || b.starts_with(b"PK\x05\x06") {
        return Looks::Zip;
    }
    if b.starts_with(b"%PDF") {
        return Looks::Pdf;
    }
    if b.starts_with(&[0xD0, 0xCF, 0x11, 0xE0]) {
        return Looks::Excel;
    }
    let head = b.get(..8192).unwrap_or(b);
    // One without a length is a character that is cut off at the end.
    let wrong = std::str::from_utf8(head).is_err_and(|e| e.error_len().is_some());
    if wrong || head.contains(&0) {
        return Looks::Binary;
    }
    Looks::Text
}

/// Refuses a file of the wrong kind for examples of `kind`, naming what it is.
fn fits(kind: i32, file: &[u8]) -> Result<()> {
    if file.is_empty() {
        return Err(invalid(
            "The file is empty. Check that the export finished before you upload it.",
        ));
    }
    let looks = looks(file);
    if is_archive(kind) {
        if looks == Looks::Zip {
            return Ok(());
        }
        return Err(invalid(format!(
            "This model learns from {}. Upload a ZIP of them, like the first time.",
            kind_word(kind)
        )));
    }
    let what = match looks {
        Looks::Zip => "This one is a ZIP; an Excel .xlsx file is one too, so save it as CSV first.",
        Looks::Excel => "This one is an old Excel file; save it as CSV first.",
        Looks::Pdf => "This one is a PDF.",
        Looks::Binary => "This one isn't text.",
        Looks::Text if file.len() > MAX_TABLE_BYTES => {
            return Err(invalid(
                "The file is bigger than 64 MB. Split it, or put it in storage and teach a model from there.",
            ))
        }
        Looks::Text => return Ok(()),
    };
    Err(invalid(format!(
        "This model learns from a table. Upload a .csv file. {what}"
    )))
}

/// A CSV's first row, trimmed as the table reader trims it, and whether a row
/// that can be read comes after it. Of a row with more names than a table may
/// have columns, only one too many is kept.
pub fn header(b: &[u8]) -> (Vec<String>, bool) {
    let mut r = csv::Reader::new(b);
    r.trim_leading_space = true;
    r.fields_per_record = -1;
    let csv::Read::Record(first) = r.read_most(MAX_FEATURES + 2) else {
        return (Vec::new(), false);
    };
    let name = |cell: String| {
        let cell = cell.strip_prefix('\u{feff}').unwrap_or(&cell);
        cell.trim().to_owned()
    };
    let more = r.read_each(|_, _| {}) == csv::Step::Record;
    (first.into_iter().map(name).collect(), more)
}

/// Refuses a table that lacks the answer's column, or any rows.
fn has_answer(file: &[u8], target: &str) -> Result<()> {
    let (mut names, rows) = header(file);
    // Reading a table with too many columns says so.
    let too_many = names.len() > MAX_FEATURES + 1;
    if !too_many && !names.iter().any(|h| h == target) {
        if names.len() > NAMED {
            names.truncate(NAMED);
            names.push("…".to_owned());
        }
        return Err(invalid(format!(
            "The file has no {} column. That's the answer the model learns, so check the header row: it may have been renamed. Its columns are: {}.",
            go_quote(target),
            names.join(", ")
        )));
    }
    if !rows {
        return Err(invalid(
            "The file has no rows. Check that the export finished before you upload it.",
        ));
    }
    Ok(())
}

/// The examples with the rows of a newer file after them.
fn join(old: &[u8], newer: &[u8]) -> Result<Added> {
    let joined = add_rows(old, newer).map_err(bad_table)?;
    if joined.added == 0 {
        return Err(Error::new(
            failed_precondition(),
            "Every row in this file is already in the examples, so there's nothing new to learn.",
        ));
    }
    if joined.table.len() > MAX_TABLE_BYTES {
        return Err(invalid(
            "Added together, the examples would be bigger than 64 MB. Choose Replace, with a file of the rows to keep.",
        ));
    }
    Ok(joined)
}

/// Why rows added together can't be read.
fn too_many(why: String) -> Error {
    if why.contains("rows") {
        return invalid(format!(
            "Added together, the examples would have more than {MAX_ROWS} rows. Choose Replace, with a file of the rows to keep."
        ));
    }
    invalid(why)
}

/// Which columns a file adds and lacks.
fn column_change(c: &TableChange) -> String {
    let mut parts = Vec::new();
    if !c.added.is_empty() {
        parts.push(format!(
            "It has {}, which the examples don't.",
            c.added.join(", ")
        ));
    }
    if !c.removed.is_empty() {
        parts.push(format!("It lacks {}.", c.removed.join(", ")));
    }
    parts.join(" ")
}

/// What the examples were like, to say what is different.
struct Before {
    rows: i64,
    features: Vec<String>,
    /// The answers a model picks from; none for one that gives a number.
    answers: Vec<String>,
}

impl Before {
    fn of(d: &tables::Dataset) -> Before {
        Before {
            rows: d.rows,
            features: d.features.clone(),
            answers: match d.number_target {
                true => Vec::new(),
                false => d.labels.clone(),
            },
        }
    }

    /// Whether less than half of the rows are left.
    fn halved(&self, now: &tables::Dataset) -> bool {
        now.rows.saturating_mul(2) < self.rows
    }

    /// The answers there are now that there never were.
    fn new_answers(&self, now: &tables::Dataset) -> Vec<String> {
        if self.answers.is_empty() {
            return Vec::new();
        }
        let new = now.labels.iter().filter(|l| !self.answers.contains(l));
        new.cloned().collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_letter_where_the_look_ends_is_no_reason_to_refuse_a_table() {
        let short = "name,age\nJosé,1\n";
        assert_eq!(looks(short.as_bytes()), Looks::Text);
        // Characters of one to four bytes, each at every place of the cut.
        for (letter, before) in ["e", "é", "ไ", "𝒳"].into_iter().zip([0, 1, 2, 3]) {
            for by in 0..=before {
                let long = "a".repeat(8192 - by) + &letter.repeat(20) + ",1\n";
                assert_eq!(looks(long.as_bytes()), Looks::Text, "{letter} {by}");
            }
        }
        assert_eq!(looks("Имя,Возраст\n".repeat(900).as_bytes()), Looks::Text);
    }

    #[test]
    fn a_file_that_is_no_text_is_known() {
        for (file, is) in [
            (&b"PK\x03\x04..."[..], Looks::Zip),
            (b"PK\x05\x06", Looks::Zip),
            (b"%PDF-1.7", Looks::Pdf),
            (b"\xD0\xCF\x11\xE0....", Looks::Excel),
            (b"a,b\n\xFFx,1\n", Looks::Binary),
            // Letters as older programs write them, one byte each.
            (b"name,age\nJos\xE9,1\n", Looks::Binary),
            (b"a,b\n1,\0\n", Looks::Binary),
            (b"a,b\n", Looks::Text),
            (b"", Looks::Text),
        ] {
            assert_eq!(looks(file), is, "{file:?}");
        }
    }
}
