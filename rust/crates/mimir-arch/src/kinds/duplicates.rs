// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! Which accounts are the same business written another way: "PT Maju Jaya"
//! and "Maju Jaya, PT" (find-duplicates).

use std::collections::HashSet;
use std::sync::Arc;

use mimir_data::schema::{encode_row, go_lower, Column, KEY, TEXT, TEXT_DIMS};
use serde::{Deserialize, Serialize};

use super::cells::{distinct, numbers, table_error};
use super::rows::{cell, named};
use crate::error::{Error, Result};
use crate::learner::{go_on, ByCells, Cells, How, Keeps, Learned, Learner, Makes, Watch};
use crate::module::{questions, Module};
use crate::sheet::Row;
use crate::tensors::Tensors;

/// The answer when no account looks the same.
pub const NO_MATCH: &str = "(no match)";

/// The most accounts kept.
const MOST_ACCOUNTS: usize = 20_000;
/// How surely accounts are the same: when they are as alike as SAME_AT, a
/// match is as likely as none.
const SAME_SCALE: f32 = 25.0;
const SAME_AT: f32 = 0.7;
/// How much more a name counts than another detail.
const NAME_COUNTS: f32 = 2.0;

/// What the column of the name, and those of other details, may be called.
const NAMES: &[&str] = &[
    "name", "nama", "company", "customer", "account", "outlet", "shop", "store", "business",
    "client", "lead", "toko",
];
const PLAINLY_NAMES: &[&str] = &["name", "nama"];
const DETAILS: &[&str] = &[
    "address", "alamat", "street", "jalan", "city", "kota", "phone", "telp", "mobile", "hp",
    "whatsapp", "email", "tax", "npwp", "website", "zip", "postal",
];
/// The words an account's own id may end in.
const IDS: &[&str] = &["id", "code", "kode", "no", "number", "nomor"];

/// Words that say what kind of company it is, not which.
const LEGAL_FORMS: &[&str] = &[
    "pt",
    "cv",
    "tbk",
    "ud",
    "pd",
    "fa",
    "koperasi",
    "persero",
    "ltd",
    "limited",
    "inc",
    "incorporated",
    "llc",
    "co",
    "corp",
    "corporation",
    "company",
    "gmbh",
    "bv",
    "sa",
    "pte",
    "plc",
    "sdn",
    "bhd",
    "the",
    "and",
    "dan",
    "of",
];

/// The model's shape, as its file notes it.
#[derive(Clone, Copy, Serialize, Deserialize)]
#[serde(rename_all = "PascalCase")]
struct Shape {
    accounts: usize,
    /// How many text columns there are beside the name.
    details: usize,
}

/// One text column of the accounts: the name, or another detail.
struct Part {
    /// What each word counts for: the rarer the more, and nothing for a
    /// legal form.
    weight: Vec<f32>,
    /// Each account's words, weighed, of length 1.
    known: Vec<f32>,
    /// Whether each account says anything here.
    says: Vec<bool>,
}

impl Part {
    fn new(weight: Vec<f32>, known: Vec<f32>) -> Part {
        let says = known
            .as_chunks::<TEXT_DIMS>()
            .0
            .iter()
            .map(|v| v.iter().map(|x| x * x).sum::<f32>() > 0.0)
            .collect();
        Part {
            weight,
            known,
            says,
        }
    }

    /// The words of a question that count here, scaled to length 1 in all,
    /// and where they are: a text has only a few. None when it says
    /// nothing.
    fn words(&self, text: &[f32]) -> Option<Vec<(usize, f32)>> {
        let mut out: Vec<(usize, f32)> = text
            .iter()
            .zip(&self.weight)
            .map(|(v, w)| v * w)
            .enumerate()
            .filter(|(_, v)| *v != 0.0)
            .collect();
        let size = out.iter().map(|(_, v)| v * v).sum::<f32>().sqrt();
        if size <= 0.0 {
            return None;
        }
        out.iter_mut().for_each(|(_, v)| *v /= size.max(1e-9));
        Some(out)
    }

    /// Whether each account says something here, and how alike it is to
    /// those words: the cosine of the angle between them.
    fn alike<'a>(&'a self, words: &'a [(usize, f32)]) -> impl Iterator<Item = (bool, f32)> + 'a {
        let accounts = self.known.as_chunks::<TEXT_DIMS>().0;
        self.says.iter().zip(accounts).map(|(says, known)| {
            let dot = words
                .iter()
                .filter_map(|(b, v)| Some(known.get(*b)? * v))
                .sum();
            (*says, dot)
        })
    }
}

/// Answers which known accounts a name, with its other details, is likely
/// the same business as: a score for each, and last one for none of them,
/// whose softmax says how likely each is. A question holds the name's
/// words, each detail's words, then the account's own place, as one isn't
/// matched with itself.
struct Duplicates {
    /// The name first.
    parts: Vec<Part>,
    accounts: usize,
}

impl Duplicates {
    fn score(&self, row: &[f32], out: &mut [f32], weight: &mut [f32]) {
        let (texts, own) = row.split_at(self.parts.len() * TEXT_DIMS);
        let (scores, none) = out.split_at_mut(self.accounts.min(out.len()));
        scores.fill(0.0);
        weight.fill(NAME_COUNTS);
        for (k, (part, text)) in self
            .parts
            .iter()
            .zip(texts.as_chunks::<TEXT_DIMS>().0)
            .enumerate()
        {
            let Some(words) = part.words(text) else {
                continue;
            };
            let sums = scores.iter_mut().zip(weight.iter_mut());
            for ((sum, weight), (says, alike)) in sums.zip(part.alike(&words)) {
                if k == 0 {
                    *sum += NAME_COUNTS * alike;
                } else if says {
                    // A detail only one of them has says nothing.
                    *sum += alike;
                    *weight += 1.0;
                }
            }
        }
        for (s, w) in scores.iter_mut().zip(weight.iter()) {
            *s = *s / w * SAME_SCALE;
        }
        let own = own.first().filter(|p| **p >= 0.0 && p.fract() == 0.0);
        if let Some(s) = own.and_then(|p| scores.get_mut(*p as usize)) {
            *s -= 1e4;
        }
        none.fill(SAME_SCALE * SAME_AT);
    }
}

impl Module for Duplicates {
    fn width(&self) -> usize {
        self.parts.len() * TEXT_DIMS + 1
    }

    fn answers(&self) -> usize {
        self.accounts + 1
    }

    fn run(&self, rows: &[f32], out: &mut [f32]) -> Result<()> {
        questions(self.width(), rows)?;
        let mut weight = vec![0.0; self.accounts];
        let rows = rows.chunks_exact(self.width());
        for (row, out) in rows.zip(out.chunks_exact_mut(self.answers())) {
            self.score(row, out, &mut weight);
        }
        Ok(())
    }
}

/// Whether the name of a column says it holds ids: it ends in a word like
/// "code", or has "id" for its first word or one of the middle.
fn names_an_id(name: &str) -> bool {
    let name = go_lower(name);
    let last = name.rsplit(['_', ' ']).next().unwrap_or_default();
    IDS.contains(&last) || name.contains("_id_") || name.starts_with("id_")
}

/// The columns of an accounts table.
struct Columns {
    id: usize,
    name: usize,
    details: Vec<usize>,
}

impl Columns {
    fn find(c: &Cells) -> Result<Columns> {
        let Some(id) = (0..c.header.len()).find(|&j| {
            names_an_id(c.header.get(j).map_or("", String::as_str))
                && distinct(&c.column(j)) >= c.rows.len() * 9 / 10
        }) else {
            return table_error("no column gives each account its own id; add one like customer_id, so an account isn't matched with itself");
        };
        let texts: Vec<usize> = (0..c.header.len())
            .filter(|&j| j != id && !numbers(&c.column(j)))
            .collect();
        let called = |words| texts.iter().copied().find(|j| named(c, *j, words));
        let Some(name) = called(PLAINLY_NAMES).or_else(|| called(NAMES)) else {
            return table_error("no column holds the account's name; name one like customer_name");
        };
        let details = texts
            .into_iter()
            .filter(|j| *j != name && named(c, *j, DETAILS))
            .collect();
        Ok(Columns { id, name, details })
    }

    /// The accounts of c: the rows with an id not seen before and a name.
    fn accounts<'a>(&self, c: &'a Cells) -> Vec<Row<'a>> {
        let mut seen = HashSet::new();
        c.rows
            .iter()
            .filter(|r| {
                let id = cell(*r, self.id);
                !id.is_empty() && !cell(*r, self.name).is_empty() && seen.insert(id)
            })
            .take(MOST_ACCOUNTS)
            .collect()
    }
}

/// A text's words as numbers, as a question's are read.
fn bag(out: &mut Vec<f32>, text: &str) {
    let column = Column {
        kind: TEXT.into(),
        ..Column::default()
    };
    encode_row(out, &[column], &[text.to_owned()], |_| {});
}

/// What each word of the texts counts for: the fewer say it, the more.
fn rarity(bags: &[f32]) -> Vec<f32> {
    let mut said = vec![0f64; TEXT_DIMS];
    for bag in bags.as_chunks::<TEXT_DIMS>().0 {
        for (n, v) in said.iter_mut().zip(bag) {
            *n += f64::from(u8::from(*v > 0.0));
        }
    }
    let texts = (bags.len() / TEXT_DIMS) as f64;
    said.into_iter()
        .map(|n| (((texts + 1.0) / (n + 1.0)).ln() + 1.0) as f32)
        .collect()
}

/// Weighs the words of each text and scales it to length 1.
fn weigh(bags: &mut [f32], weight: &[f32]) {
    for bag in bags.as_chunks_mut::<TEXT_DIMS>().0 {
        bag.iter_mut().zip(weight).for_each(|(v, w)| *v *= w);
        let size: f64 = bag.iter().map(|v| f64::from(v * v)).sum();
        if size > 0.0 {
            let size = size.sqrt() as f32;
            bag.iter_mut().for_each(|v| *v /= size);
        }
    }
}

/// Learns a table of accounts and finds, for any account or new lead, the
/// accounts that are likely the same business written another way.
fn find_duplicates(c: &Cells, w: &dyn Watch) -> Result<Learned> {
    let columns = Columns::find(c)?;
    let rows = columns.accounts(c);
    if rows.len() < 2 {
        return table_error("there are fewer than 2 accounts with an id and a name");
    }
    let mut legal = Vec::new();
    for v in LEGAL_FORMS {
        bag(&mut legal, v);
    }
    let shape = Shape {
        accounts: rows.len(),
        details: columns.details.len(),
    };
    let mut t = Tensors::new();
    let mut weights = Vec::with_capacity((1 + shape.details) * TEXT_DIMS);
    let texts = std::iter::once(&columns.name).chain(&columns.details);
    for (k, &j) in texts.clone().enumerate() {
        go_on(w)?;
        let mut bags = Vec::with_capacity(rows.len() * TEXT_DIMS);
        rows.iter().for_each(|r| bag(&mut bags, cell(*r, j)));
        let mut weight = rarity(&bags);
        if k == 0 {
            for form in legal.as_chunks::<TEXT_DIMS>().0 {
                let says = weight.iter_mut().zip(form).filter(|(_, v)| **v > 0.0);
                says.for_each(|(w, _)| *w = 0.0);
            }
        }
        weigh(&mut bags, &weight);
        let name = match k.checked_sub(1) {
            None => "Names".to_owned(),
            Some(d) => format!("Details.{d}"),
        };
        t.put_floats(&name, &[rows.len(), TEXT_DIMS], &bags);
        weights.extend(weight);
    }
    t.put_floats("Weight", &[1 + shape.details, TEXT_DIMS], &weights);

    let ids: Vec<String> = rows
        .iter()
        .map(|r| cell(*r, columns.id).to_owned())
        .collect();
    let mut used = HashSet::with_capacity(rows.len());
    let mut labels = Vec::with_capacity(rows.len() + 1);
    for (id, &r) in ids.iter().zip(&rows) {
        let mut label = format!("{id} {}", cell(r, columns.name));
        while !used.insert(label.clone()) {
            label.push('\'');
        }
        labels.push(label);
    }
    labels.push(NO_MATCH.to_owned());
    let column = |j: usize, kind: &str| Column {
        name: c.header.get(j).cloned().unwrap_or_default(),
        kind: kind.into(),
        ..Column::default()
    };
    let mut asked: Vec<Column> = texts.map(|&j| column(j, TEXT)).collect();
    asked.push(Column {
        values: ids,
        ..column(columns.id, KEY)
    });
    w.progress(1, 1);
    Ok(Learned {
        model: t.with_shape(serde_json::to_string(&shape)?),
        columns: asked,
        labels,
        ..Learned::default()
    })
}

/// What [`find_duplicates`] makes of a table.
fn makes(c: &Cells) -> Makes {
    Columns::find(c).map_or_else(
        |_| Makes::default(),
        |at| Makes {
            rows: at.accounts(c).len(),
            width: (1 + at.details.len()) * TEXT_DIMS,
            ..Makes::default()
        },
    )
}

fn open(shape: &str, t: &Tensors) -> Result<Arc<dyn Module>> {
    let s: Shape = serde_json::from_str(shape)
        .map_err(|e| Error::Weights(format!("a duplicate finder's shape: {e}")))?;
    let too_big = || Error::Weights("a duplicate finder too large to be one".into());
    let size = s.accounts.checked_mul(TEXT_DIMS).ok_or_else(too_big)?;
    let parts = s.details.checked_add(1).ok_or_else(too_big)?;
    let weights = t.floats_of("Weight", parts.checked_mul(TEXT_DIMS).ok_or_else(too_big)?)?;
    let parts: Result<Vec<Part>> = weights
        .as_chunks::<TEXT_DIMS>()
        .0
        .iter()
        .enumerate()
        .map(|(k, weight)| {
            let known = match k.checked_sub(1) {
                None => t.floats_of("Names", size)?,
                Some(d) => t.floats_of(&format!("Details.{d}"), size)?,
            };
            Ok(Part::new(weight.to_vec(), known))
        })
        .collect();
    Ok(Arc::new(Duplicates {
        parts: parts?,
        accounts: s.accounts,
    }))
}

pub static FIND_DUPLICATES: Learner = Learner {
    how: How::Cells(ByCells {
        learn: find_duplicates,
        makes,
        // As it keeps the first of too many accounts.
        keeps: |_| Keeps::First,
    }),
    build: open,
    merge: None,
    holds_back: false,
};

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn knows_an_id_by_its_name() {
        for name in [
            "id",
            "Customer ID",
            "customer_id",
            "kode",
            "acc_id_old",
            "id_toko",
            "phone no",
        ] {
            assert!(names_an_id(name), "{name}");
        }
        for name in ["paid", "customer", "idea", "barcode", "piano", "id toko"] {
            assert!(!names_an_id(name), "{name}");
        }
    }
}
