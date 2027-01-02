// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! How a discount moves the chance of closing a deal, and which keeps the most
//! (discount-response).

use std::sync::Arc;

use ferrostat::ml::Loss;
use mimir_data::schema::{parse_number, NUMBER};
use mimir_data::text::go_quote;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::cells::{auc, is_yes, numbers, table_error, yes_no};
use super::rows::{
    answer, ask_even_nothing, cell, chances, made_from, named, only, part, shares, with, Described,
    Trees, YES_OR_NO,
};
use super::trees::SHALLOW;
use crate::error::{Error, Result};
use crate::learner::{ByCells, Cells, Data, How, Learned, Learner, Makes, Stage, Watch};
use crate::module::Module;
use crate::sheet::Row;
use crate::tensors::Tensors;

/// What the column of the discount given may be called.
const DISCOUNT: &[&str] = &[
    "discount",
    "disc_",
    "_disc",
    "markdown",
    "price_cut",
    "rebate",
    "diskon",
    "potongan",
];
/// About the most discounts a model answers for.
const LEVELS: usize = 8;
/// The fewest deals to learn from, and those kept aside to score on.
const DEALS: usize = 50;
const FEWEST_SCORED: usize = 20;

/// The model's shape, as its file notes it.
#[derive(Serialize, Deserialize)]
struct Shape {
    tree: Value,
    /// How many numbers describe a deal, without its discount.
    features: usize,
    levels: Vec<f64>,
    /// The discount is a percentage, so the best one weighs the chance
    /// against what it gives away.
    percent: bool,
}

/// Answers how likely a deal is to close at each level of discount, and,
/// of percentages, first the best one and the chance at it. A larger
/// discount never lowers the chance.
struct Discount {
    trees: Arc<dyn Module>,
    features: usize,
    levels: Vec<f32>,
    percent: bool,
}

impl Discount {
    /// How many numbers come before the chance at each level.
    fn first(&self) -> usize {
        if self.percent {
            2
        } else {
            0
        }
    }

    /// The best discount for these chances, the one that keeps the most
    /// of the price, and the chance at it.
    fn best(&self, chance: &[f32]) -> (f32, f32) {
        let mut best = (f32::NEG_INFINITY, 0.0, 0.0);
        for (l, p) in self.levels.iter().zip(chance) {
            let kept = p * (1.0 - l / 100.0);
            if kept > best.0 {
                best = (kept, *l, *p);
            }
        }
        (best.1, best.2)
    }
}

impl Module for Discount {
    fn width(&self) -> usize {
        self.features
    }

    fn answers(&self) -> usize {
        self.first() + self.levels.len()
    }

    fn ask(&self, rows: &[f32]) -> Result<Vec<f32>> {
        ask_even_nothing(self, rows)
    }

    fn run(&self, rows: &[f32], out: &mut [f32]) -> Result<()> {
        let k = self.answers().max(1);
        // Each row with its discount after it, which changes by level.
        let wide = self.features + 1;
        let mut x = vec![0.0; out.len() / k * wide];
        for (i, to) in x.chunks_exact_mut(wide).enumerate() {
            if let Some(row) = rows.get(i * self.features..(i + 1) * self.features) {
                to.iter_mut().zip(row).for_each(|(t, v)| *t = *v);
            }
        }
        for (j, l) in self.levels.iter().enumerate() {
            x.iter_mut()
                .skip(self.features)
                .step_by(wide)
                .for_each(|d| *d = *l);
            let y = self.trees.ask(&x)?;
            let to = out.iter_mut().skip(self.first() + j).step_by(k);
            to.zip(chances(&y)).for_each(|(o, p)| *o = p);
        }
        for out in out.chunks_exact_mut(k) {
            let (best, chance) = out.split_at_mut(self.first());
            let mut most = 0f32;
            for p in chance.iter_mut() {
                most = most.max(*p);
                *p = most;
            }
            if let [at, p] = best {
                (*at, *p) = self.best(chance);
            }
        }
        Ok(())
    }
}

/// Rounds v up to 1, 2 or 5 times a power of ten.
fn nice_step(v: f64) -> f64 {
    if v <= 0.0 {
        return 1.0;
    }
    let p = 10f64.powi(v.log10().floor() as i32);
    [1.0, 2.0, 5.0]
        .into_iter()
        .map(|m| m * p)
        .find(|s| v <= *s)
        .unwrap_or(10.0 * p)
}

/// The discounts to answer for: every one given, or evenly spread ones
/// when there are many. given is sorted, each once.
fn levels(given: Vec<f64>) -> Vec<f64> {
    let (Some(&lo), Some(&hi)) = (given.first(), given.last()) else {
        return given;
    };
    if given.len() <= LEVELS {
        return given;
    }
    let step = nice_step((hi - lo) / (LEVELS - 1) as f64);
    let mut out = Vec::with_capacity(LEVELS + 1);
    let mut v = (lo / step).floor() * step;
    while v <= hi + 1e-9 && out.len() <= LEVELS {
        out.push((v * 1000.0).round() / 1000.0);
        v += step;
    }
    out
}

/// The column that says the discount given.
fn discount(c: &Cells, ans: usize) -> Option<usize> {
    (0..c.header.len()).find(|&j| j != ans && named(c, j, DISCOUNT) && numbers(&c.column(j)))
}

/// The discount a deal was given and how it came out, when a row says both.
fn deal(r: Row<'_>, disc: usize, ans: usize) -> Option<(f64, &str)> {
    let said = Some(cell(r, ans)).filter(|v| !v.is_empty());
    Some((parse_number(cell(r, disc))?, said?))
}

/// What [`discount_response`] makes of a table: each deal, and its discount.
fn makes(c: &Cells) -> Makes {
    let at = answer(c)
        .ok()
        .and_then(|ans| Some((discount(c, ans)?, ans)));
    let Some((disc, ans)) = at else {
        return Makes::default();
    };
    let made = made_from(c, &[ans, disc], |r| deal(r, disc, ans).is_some());
    Makes {
        width: made.width + 1,
        ..made
    }
}

/// Learns, from past deals and whether each closed, how the chance of
/// closing moves with the discount, and answers it for every level with
/// the one that keeps the most revenue.
fn discount_response(c: &Cells, w: &dyn Watch) -> Result<Learned> {
    let ans = answer(c)?;
    if !yes_no(&c.column(ans)) {
        return table_error(format!(
            "the {} column needs yes or no: yes when the deal closed",
            go_quote(&c.target)
        ));
    }
    let Some(disc) = discount(c, ans) else {
        return table_error(
            "no column says the discount given; name one like discount_pct, in % or as an amount",
        );
    };
    let mut rows = Vec::new();
    let mut deals: Vec<(f64, f32)> = Vec::new();
    for (i, r) in c.rows.iter().enumerate() {
        if let Some((d, won)) = deal(r, disc, ans) {
            rows.push(i);
            deals.push((d, f32::from(u8::from(is_yes(won)))));
        }
    }
    let n = rows.len();
    if n < DEALS {
        return table_error(format!(
            "only {n} deals have both a discount and an outcome; at least {DEALS} are needed"
        ));
    }
    let sub = only(c, &rows);
    let d = Described::by(&sub, &sub.situation(&[ans, disc]));
    let mut data = Data {
        x: Vec::with_capacity(n * (d.width + 1)),
        features: d.width + 1,
        y: Vec::with_capacity(n),
    };
    for (i, (given, won)) in deals.iter().enumerate() {
        data.x.extend_from_slice(d.row(i));
        data.x.push(*given as f32);
        data.y.push(*won);
    }
    let columns = with(&d.columns, NUMBER, Vec::new());
    let fit = |d: &Data, at: usize| {
        let stage = Stage {
            of: 2,
            at,
            whole: w,
        };
        let loss = Loss::SquaredError;
        Trees::grow(d, YES_OR_NO, &columns, &stage, SHALLOW, loss)
    };
    // Scored on deals held back from a first fit.
    let mut accuracy = 0.0;
    let (train, held) = data.split(0.2, 43);
    if held.rows() >= FEWEST_SCORED {
        let p = fit(&train, 0)?.chances(&held.x)?;
        let p: Vec<f64> = p.into_iter().map(f64::from).collect();
        let pos: Vec<bool> = held.y.iter().map(|y| *y == 1.0).collect();
        accuracy = auc(&p, &pos);
    }
    let trees = fit(&data, 1)?;

    let mut given: Vec<f64> = deals.iter().map(|(d, _)| *d).collect();
    given.sort_by(f64::total_cmp);
    given.dedup();
    let percent = given.first().is_some_and(|v| *v >= 0.0) && given.last() <= Some(&100.0);
    let levels = levels(given);
    let sign = if percent { "%" } else { "" };
    let best = ["best discount %", "chance at the best discount"];
    let labels = best
        .iter()
        .take(if percent { 2 } else { 0 })
        .map(|l| (*l).to_owned())
        .chain(levels.iter().map(|l| format!("chance at {l}{sign}")))
        .collect();
    let shape = Shape {
        tree: trees.shape()?,
        features: d.width,
        levels,
        percent,
    };
    let mut t = Tensors::new();
    t.put("Trees", &trees.made);
    Ok(Learned {
        model: t.with_shape(serde_json::to_string(&shape)?),
        columns: d.columns,
        labels,
        accuracy,
        ..Learned::default()
    })
}

fn open(shape: &str, t: &Tensors) -> Result<Arc<dyn Module>> {
    let s: Shape = serde_json::from_str(shape)
        .map_err(|e| Error::Weights(format!("a discount-response model's shape: {e}")))?;
    if s.levels.is_empty() {
        return Err(Error::Weights(
            "a discount-response model of no level".into(),
        ));
    }
    Ok(Arc::new(Discount {
        trees: part(&s.tree, t, "Trees", s.features.saturating_add(1), 2)?,
        features: s.features,
        levels: s.levels.iter().map(|l| *l as f32).collect(),
        percent: s.percent,
    }))
}

pub static DISCOUNT_RESPONSE: Learner = Learner {
    how: How::Cells(ByCells {
        learn: discount_response,
        makes,
        keeps: shares,
    }),
    build: open,
    merge: None,
    holds_back: false,
};

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn spreads_the_levels_evenly() {
        for (v, want) in [
            (0.0, 1.0),
            (0.3, 0.5),
            (1.0, 1.0),
            (3.0, 5.0),
            (70.0, 100.0),
        ] {
            assert_eq!(nice_step(v), want, "{v}");
        }
        assert_eq!(levels(vec![0.0, 5.0, 7.5]), [0.0, 5.0, 7.5]);
        let many = (0..30).map(f64::from).collect();
        assert_eq!(levels(many), [0.0, 5.0, 10.0, 15.0, 20.0, 25.0]);
        let few = (3..12).map(|v| f64::from(v) / 100.0).collect();
        assert_eq!(levels(few), [0.02, 0.04, 0.06, 0.08, 0.1]);
    }
}
