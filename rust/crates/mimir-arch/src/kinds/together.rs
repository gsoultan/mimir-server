// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! Goes together: which items are bought in the same orders, by association
//! rules.

use std::collections::HashMap;
use std::sync::Arc;

use ferrostat::rules::Apriori;
use mimir_data::schema::{Column, KEY};
use mimir_data::text::go_quote;
use serde::{Deserialize, Serialize};

use super::cells::{index, pick, table_error};
use super::recommend::{cell, no_column, places, repeating, TOP, WHO_WORDS};
use super::steps::row_of;
use crate::error::{Error, Result};
use crate::learner::{go_on, ByCells, Cells, How, Keeps, Learned, Learner, Makes, Watch};
use crate::module::{questions, Module};
use crate::tensors::Tensors;

/// The most items a model keeps, the most often bought: its table has a
/// score for every pair.
const MOST_ITEMS: usize = 2000;
/// What an item scores for itself, so that it is never listed.
const ITSELF: f32 = -1e4;

const ORDER_WORDS: &[&str] = &[
    "order",
    "invoice",
    "transaction",
    "receipt",
    "basket",
    "cart",
    "ticket",
    "session",
    "visit",
    "trx",
    "nota",
    "faktur",
    "bill",
    "checkout",
];

/// The shape of a table of what goes together, as the file notes it.
#[derive(Clone, Copy, Serialize, Deserialize)]
struct Shape {
    #[serde(rename = "Items")]
    items: usize,
}

/// Answers, for an item, how strongly every other goes with it in the same
/// orders, from a table worked out when it was taught. Its last row, for an
/// item it hasn't seen, has the items most orders hold.
struct Together {
    items: usize,
    table: Vec<f32>,
}

impl Together {
    fn row(&self, item: usize) -> &[f32] {
        let from = item * self.items;
        self.table.get(from..from + self.items).unwrap_or_default()
    }
}

impl Module for Together {
    fn width(&self) -> usize {
        1
    }

    fn answers(&self) -> usize {
        self.items
    }

    fn run(&self, rows: &[f32], out: &mut [f32]) -> Result<()> {
        questions(1, rows)?;
        for (item, out) in rows.iter().zip(out.chunks_exact_mut(self.items)) {
            let row = self.row(row_of(*item, self.items + 1));
            for (o, v) in out.iter_mut().zip(row) {
                *o = *v;
            }
        }
        Ok(())
    }
}

fn open(shape: &str, t: &Tensors) -> Result<Arc<dyn Module>> {
    let s: Shape = serde_json::from_str(shape)
        .map_err(|e| Error::Weights(format!("a goes-together model's shape: {e}")))?;
    let rows = s.items.checked_add(1).filter(|_| s.items > 0);
    let Some(size) = rows.and_then(|r| r.checked_mul(s.items)) else {
        return Err(Error::Weights("a goes-together model of nothing".into()));
    };
    Ok(Arc::new(Together {
        items: s.items,
        table: t.floats_of("Table", size)?,
    }))
}

/// The items of each order, in the order the rows come, by place in items.
fn orders(c: &Cells, order: usize, item: usize, items: &[String]) -> Vec<Vec<u32>> {
    let place = places(items);
    let mut at: HashMap<&str, usize> = HashMap::new();
    let mut out: Vec<Vec<u32>> = Vec::new();
    for r in &c.rows {
        let name = cell(r, order);
        let own = place
            .get(cell(r, item))
            .and_then(|&i| u32::try_from(i).ok());
        let Some(own) = own.filter(|_| !name.is_empty()) else {
            continue;
        };
        let i = *at.entry(name).or_insert_with(|| {
            out.push(Vec::new());
            out.len() - 1
        });
        if let Some(o) = out.get_mut(i) {
            o.push(own);
        }
    }
    out
}

/// How many of n orders have to hold two items for the pair to say something:
/// 3, and 1 in 500, as a share of them.
fn often(n: usize) -> f64 {
    (3.0 / n as f64).max(0.002)
}

/// Works out, row by row, each item's score for every other: the lift of
/// the rule "orders with this hold that" when enough orders hold both, and
/// a last row of the share of orders holding each.
fn score<B: AsRef<[u32]> + Sync>(orders: &[B], items: usize) -> Result<Together> {
    let mut table = vec![0f32; (items + 1) * items];
    for own in table.iter_mut().step_by(items + 1).take(items) {
        *own = ITSELF;
    }
    let mut seen = vec![usize::MAX; items];
    let mut count = vec![0usize; items];
    for (o, order) in orders.iter().enumerate() {
        for &i in order.as_ref() {
            let i = i as usize;
            if let (Some(seen), Some(n)) = (seen.get_mut(i), count.get_mut(i)) {
                // Once an order, however often it is on it.
                *n += usize::from(*seen != o);
                *seen = o;
            }
        }
    }
    for (share, n) in table.iter_mut().skip(items * items).zip(count) {
        *share = n as f32 / orders.len() as f32;
    }
    if orders.len() >= 3 {
        let found = Apriori::new()
            .min_support(often(orders.len()))
            .min_confidence(0.0)
            .max_len(2)
            .fit(orders)?;
        for r in found.rules() {
            let Some(&with) = r.antecedent.first() else {
                continue;
            };
            let to = table.get_mut(with as usize * items + r.consequent as usize);
            if let Some(to) = to {
                // Lift says how much likelier, confidence breaks ties.
                *to = (r.lift + r.confidence / 1e3) as f32;
            }
        }
    }
    Ok(Together { items, table })
}

/// Hides the last item of each order of two or more and asks with the
/// first: how often it is among the [`TOP`] listed, by what the others say.
fn hit_rate(orders: &[Vec<u32>], items: usize) -> Result<f64> {
    let mut held = Vec::new();
    let known: Vec<&[u32]> = orders
        .iter()
        .map(|o| match o.as_slice() {
            [first, rest @ .., last] if first != last => {
                held.push((*first as usize, *last as usize));
                o.get(..=rest.len()).unwrap_or_default()
            }
            all => all,
        })
        .collect();
    if held.is_empty() {
        return Ok(0.0);
    }
    let t = score(&known, items)?;
    let listed = |&&(first, last): &&(usize, usize)| {
        let row = t.row(first);
        let own = row.get(last).copied().unwrap_or(ITSELF);
        let ahead = row
            .iter()
            .enumerate()
            .filter(|&(i, &v)| v > own || (v == own && i < last));
        ahead.count() < TOP
    };
    Ok(held.iter().filter(listed).count() as f64 / held.len() as f64)
}

/// The column that says which order each item belongs to, or failing that the
/// customer, whose purchases then make one basket.
fn order_column(c: &Cells, item: usize) -> Option<usize> {
    let others: Vec<usize> = (0..c.header.len()).filter(|&j| j != item).collect();
    pick(&c.header, &others, ORDER_WORDS)
        .or_else(|| pick(&c.header, &others, WHO_WORDS))
        .or_else(|| repeating(c, &others))
}

/// What [`together`] makes of a table: a score for every two items, beside
/// what it notes of each pair that enough orders hold, of which there can be
/// no more than so many times as many as all orders hold pairs.
fn makes(c: &Cells) -> Makes {
    let at = c.find(&c.target);
    let Some((item, order)) = at.and_then(|item| Some((item, order_column(c, item)?))) else {
        return Makes::default();
    };
    let mut items = index(&c.column(item));
    items.truncate(MOST_ITEMS);
    let orders = orders(c, order, item, &items);
    let pairs = |n: usize| n * n.saturating_sub(1) / 2;
    let held: usize = orders.iter().map(|o| pairs(o.len().min(items.len()))).sum();
    let enough = often(orders.len()) * orders.len() as f64;
    Makes {
        rows: items.len() + 1,
        width: items.len(),
        beside: pairs(items.len()).min((held as f64 / enough) as usize),
        ..Makes::default()
    }
}

/// Whole orders, as part of one says less of what goes together.
fn keeps(c: &Cells) -> Keeps {
    let order = c.find(&c.target).and_then(|item| order_column(c, item));
    order.map_or(Keeps::Any, Keeps::Whole)
}

/// Learns which items are bought in the same orders.
fn together(c: &Cells, w: &dyn Watch) -> Result<Learned> {
    let Some(item) = c.find(&c.target) else {
        return no_column(&c.target);
    };
    let Some(order) = order_column(c, item) else {
        return table_error(
            "no column says which order each item was in; name one order_id, invoice or customer",
        );
    };
    let mut items = index(&c.column(item));
    items.truncate(MOST_ITEMS);
    if items.len() < 2 {
        return table_error(format!(
            "the {} column names only one item, so nothing goes with anything",
            go_quote(&c.target)
        ));
    }
    let orders = orders(c, order, item, &items);
    if orders.len() < 2 {
        return table_error("fewer than 2 orders hold an item");
    }
    go_on(w)?;
    let accuracy = hit_rate(&orders, items.len())?;
    w.progress(1, 2);
    go_on(w)?;
    let t = score(&orders, items.len())?;
    w.progress(2, 2);
    let shape = Shape { items: t.items };
    let mut model = Tensors::new();
    model.put_floats("Table", &[t.items + 1, t.items], &t.table);
    Ok(Learned {
        model: model.with_shape(serde_json::to_string(&shape)?),
        columns: vec![Column {
            name: c.header.get(item).cloned().unwrap_or_default(),
            kind: KEY.into(),
            values: items.clone(),
            ..Column::default()
        }],
        labels: items,
        accuracy,
        ..Learned::default()
    })
}

pub static TOGETHER: Learner = Learner {
    how: How::Cells(ByCells {
        learn: together,
        makes,
        keeps,
    }),
    build: open,
    merge: None,
    holds_back: false,
};

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;
    use crate::learner::Unwatched;

    fn table(rows: &[(&str, &str)]) -> Cells {
        Cells {
            header: vec!["invoice".into(), "item".into()],
            rows: rows.iter().map(|(o, i)| [*o, *i]).collect(),
            target: "item".into(),
            ..Cells::default()
        }
    }

    #[test]
    fn bread_goes_with_butter() {
        let mut rows = Vec::new();
        let names: Vec<String> = (0..12).map(|o| o.to_string()).collect();
        for (i, o) in names.iter().enumerate() {
            rows.push((o.as_str(), if i % 2 == 0 { "bread" } else { "soap" }));
            rows.push((o.as_str(), if i % 2 == 0 { "butter" } else { "towel" }));
        }
        let l = together(&table(&rows), &Unwatched).unwrap();
        assert_eq!(l.accuracy, 1.0);
        let m = open(l.model.shape().unwrap(), &l.model).unwrap();
        let at = |v: &str| l.labels.iter().position(|l| l == v).unwrap();
        let bread = m.ask(&[at("bread") as f32]).unwrap();
        assert_eq!(bread[at("bread")], ITSELF);
        assert!(bread[at("butter")] > 1.9 && bread[at("towel")] == 0.0);
        // One it hasn't seen, or none, gets how common each is.
        for unseen in [4.0, f32::NAN, f32::INFINITY] {
            assert_eq!(m.ask(&[unseen]).unwrap(), [0.5; 4]);
        }
    }

    #[test]
    fn two_orders_are_too_few_for_a_rule() {
        let l = together(
            &table(&[("1", "a"), ("1", "b"), ("2", "a"), ("2", "b")]),
            &Unwatched,
        )
        .unwrap();
        let m = open(l.model.shape().unwrap(), &l.model).unwrap();
        assert_eq!(m.ask(&[0.0]).unwrap(), [ITSELF, 0.0]);
        let e = together(&table(&[("1", "a"), ("1", "b")]), &Unwatched).unwrap_err();
        assert!(e.to_string().ends_with("fewer than 2 orders hold an item"));
    }
}
