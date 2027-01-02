// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! A number with a range it is likely to fall in (number-range).

use std::sync::Arc;

use ferrostat::ml::Loss;
use mimir_data::gorand::{Pcg, Rand};
use mimir_data::schema::parse_number;
use mimir_data::text::go_quote;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::cells::table_error;
use super::rows::{answer, answered, aside, cell, only, part, quantile, Described, Trees};
use super::trees::{Settings, SHALLOW};
use crate::error::{Error, Result};
use crate::learner::{ByCells, Cells, How, Keeps, Learned, Learner, Stage, Task, Watch};
use crate::module::{questions, Module};
use crate::tensors::Tensors;

/// The share of real values a range aims to hold.
const COVER: f64 = 0.8;
/// The fewest rows a range can be learned from.
const FEWEST: usize = 100;
/// The most trees that learn one of its ends.
const END_TREES: usize = 300;

/// The model's shape, as its file notes it.
#[derive(Default, Serialize, Deserialize)]
#[serde(rename_all = "PascalCase", default)]
struct Shape {
    point: Value,
    /// A model taught before ranges had models of their ends holds one of
    /// how far off the likeliest value is, and what to stretch that by
    /// below and above it, and at least.
    #[serde(skip_serializing_if = "Value::is_null")]
    spread: Value,
    features: usize,
    low: f64,
    high: f64,
    floor: f64,
    non_negative: bool,
    /// Models of the range's ends, each moved out by margin.
    #[serde(skip_serializing_if = "Option::is_none")]
    lower: Option<Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    upper: Option<Value>,
    margin: f64,
}

/// Where a range ends.
enum Ends {
    Models {
        lower: Arc<dyn Module>,
        upper: Arc<dyn Module>,
        margin: f32,
    },
    Spread {
        model: Arc<dyn Module>,
        low: f32,
        high: f32,
        floor: f32,
    },
}

/// Answers the likeliest value, then the low and the high end of a range
/// that holds about 8 in 10 real values.
struct Range {
    point: Arc<dyn Module>,
    ends: Ends,
    never_below_zero: bool,
}

impl Module for Range {
    fn width(&self) -> usize {
        self.point.width()
    }

    fn answers(&self) -> usize {
        3
    }

    fn run(&self, rows: &[f32], out: &mut [f32]) -> Result<()> {
        questions(self.width(), rows)?;
        let point = self.point.ask(rows)?;
        let out = out.as_chunks_mut::<3>().0;
        match &self.ends {
            Ends::Models {
                lower,
                upper,
                margin,
            } => {
                let (lower, upper) = (lower.ask(rows)?, upper.ask(rows)?);
                for (((out, p), l), u) in out.iter_mut().zip(&point).zip(&lower).zip(&upper) {
                    *out = [*p, (l - margin).min(*p), (u + margin).max(*p)];
                }
            }
            Ends::Spread {
                model,
                low,
                high,
                floor,
            } => {
                for ((out, p), g) in out.iter_mut().zip(&point).zip(model.ask(rows)?) {
                    let g = g.max(*floor);
                    *out = [*p, p + g * low, p + g * high];
                }
            }
        }
        if self.never_below_zero {
            for v in out.iter_mut().flatten() {
                *v = v.max(0.0);
            }
        }
        Ok(())
    }
}

/// The margin that puts the share [`COVER`] of rows neither end learned
/// from inside the range: how far outside each is, less than 0 when it is
/// inside, and the level of those that holds for as few as there are.
fn margin(lower: &[f32], upper: &[f32], y: &[f64]) -> f64 {
    let mut outside: Vec<f64> = lower
        .iter()
        .zip(upper)
        .zip(y)
        .map(|((l, u), y)| (f64::from(*l) - y).max(y - f64::from(*u)))
        .collect();
    outside.sort_by(f64::total_cmp);
    let n = outside.len() as f64;
    quantile(&outside, ((COVER * (n + 1.0)).ceil() / n).min(1.0))
}

/// Learns a number with boosted trees, and the ends of a range with two
/// more boosted on the pinball loss at 0.1 and 0.9, moved out by the margin
/// that puts 8 in 10 of a fifth of the rows they didn't learn from inside:
/// conformalized quantile regression (Romano, Patterson and Candès, 2019).
/// So the range is fitted directly, wider where the data are less sure, and
/// still holds what it says.
fn number_range(c: &Cells, w: &dyn Watch) -> Result<Learned> {
    let ans = answer(c)?;
    let (rows, y): (Vec<usize>, Vec<f64>) = c
        .rows
        .iter()
        .enumerate()
        .filter_map(|(i, r)| Some((i, parse_number(cell(r, ans))?)))
        .unzip();
    let n = rows.len();
    if n < FEWEST {
        return table_error(format!(
            "only {n} rows have a number in {}; at least {FEWEST} are needed for a range",
            go_quote(&c.target)
        ));
    }
    let sub = only(c, &rows);
    let d = Described::by(&sub, &sub.situation(&[ans]));
    if d.width == 0 {
        return table_error("no column describes the rows; add some the number depends on");
    }
    let of = |i: usize| y.get(i).copied().unwrap_or_default();
    let values = |rows: &[usize]| -> Vec<f64> { rows.iter().map(|&i| of(i)).collect() };
    let grow = |rows: &[usize], at: usize, s: Settings, loss: Loss| {
        let stage = Stage {
            of: 3,
            at,
            whole: w,
        };
        let data = d.data(rows, |i| of(i) as f32);
        Trees::grow(&data, Task::Regression, &d.columns, &stage, s, loss)
    };
    let order = Rand::new(Pcg::new(47, 53)).perm(n);
    let (held, rest) = aside(&order, 5);
    // A quarter of the rest sets the margin; the ends learn from the
    // others.
    let every_fourth = |fourth: bool| -> Vec<usize> {
        let those = rest.iter().enumerate();
        those
            .filter(|(k, _)| (k % 4 == 0) == fourth)
            .map(|(_, i)| *i)
            .collect()
    };
    let (measured, learned) = (every_fourth(true), every_fourth(false));
    let few = Settings {
        trees: END_TREES,
        ..SHALLOW
    };
    let lower = grow(&learned, 0, few, Loss::Quantile((1.0 - COVER) / 2.0))?;
    let upper = grow(&learned, 1, few, Loss::Quantile((1.0 + COVER) / 2.0))?;
    let x = d.take(&measured);
    let margin = margin(&lower.ask(&x)?, &upper.ask(&x)?, &values(&measured));
    let point = grow(rest, 2, SHALLOW, Loss::SquaredError)?;

    let shape = Shape {
        point: point.shape()?,
        features: d.width,
        non_negative: y.iter().all(|v| *v >= 0.0),
        lower: Some(lower.shape()?),
        upper: Some(upper.shape()?),
        margin,
        ..Shape::default()
    };
    let mut t = Tensors::new();
    t.put("Point", &point.made);
    t.put("Lower", &lower.made);
    t.put("Upper", &upper.made);
    let model = t.with_shape(serde_json::to_string(&shape)?);
    // How often held rows fall in their range, and how far off the
    // likeliest value is.
    let (mut inside, mut off) = (0usize, 0.0);
    let said = open(model.shape().unwrap_or_default(), &model)?.ask(&d.take(held))?;
    for ([p, l, u], y) in said.as_chunks::<3>().0.iter().zip(values(held)) {
        inside += usize::from((f64::from(*l)..=f64::from(*u)).contains(&y));
        off += (y - f64::from(*p)).abs();
    }
    let of = held.len().max(1) as f64;
    Ok(Learned {
        model,
        columns: d.columns,
        labels: ["likely", "low", "high"].map(str::to_owned).to_vec(),
        accuracy: inside as f64 / of,
        mae: off / of,
        ..Learned::default()
    })
}

fn open(shape: &str, t: &Tensors) -> Result<Arc<dyn Module>> {
    let s: Shape = serde_json::from_str(shape)
        .map_err(|e| Error::Weights(format!("a range model's shape: {e}")))?;
    let model = |shape: &Value, name: &str| part(shape, t, name, s.features, 1);
    Ok(Arc::new(Range {
        point: model(&s.point, "Point")?,
        ends: match (&s.lower, &s.upper) {
            (Some(lower), Some(upper)) => Ends::Models {
                lower: model(lower, "Lower")?,
                upper: model(upper, "Upper")?,
                margin: s.margin as f32,
            },
            _ => Ends::Spread {
                model: model(&s.spread, "Spread")?,
                low: s.low as f32,
                high: s.high as f32,
                floor: s.floor as f32,
            },
        },
        never_below_zero: s.non_negative,
    }))
}

pub static NUMBER_RANGE: Learner = Learner {
    how: How::Cells(ByCells {
        learn: number_range,
        makes: |c| answered(c, |v| parse_number(v).is_some()),
        keeps: |_| Keeps::Any,
    }),
    build: open,
    merge: None,
    holds_back: false,
};

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    /// Always answers the number it holds.
    struct Says(f32);

    impl Module for Says {
        fn width(&self) -> usize {
            1
        }

        fn answers(&self) -> usize {
            1
        }

        fn run(&self, _: &[f32], out: &mut [f32]) -> Result<()> {
            out.fill(self.0);
            Ok(())
        }
    }

    #[test]
    fn a_range_holds_its_likeliest_value() {
        let range = |lower, upper, never_below_zero| Range {
            point: Arc::new(Says(3.0)),
            ends: Ends::Models {
                lower: Arc::new(Says(lower)),
                upper: Arc::new(Says(upper)),
                margin: 1.0,
            },
            never_below_zero,
        };
        assert_eq!(
            range(0.5, 4.0, false).ask(&[0.0]).unwrap(),
            [3.0, -0.5, 5.0]
        );
        assert_eq!(range(0.5, 1.0, true).ask(&[0.0]).unwrap(), [3.0, 0.0, 3.0]);
        let older = Range {
            point: Arc::new(Says(3.0)),
            ends: Ends::Spread {
                model: Arc::new(Says(0.1)),
                low: -2.0,
                high: 4.0,
                floor: 0.5,
            },
            never_below_zero: false,
        };
        assert_eq!(older.ask(&[0.0]).unwrap(), [3.0, 2.0, 5.0]);
    }

    #[test]
    fn the_margin_covers_eight_in_ten() {
        let y: Vec<f64> = (1..=9).map(f64::from).collect();
        // Nothing is inside a range of only 0: all but the last is.
        assert_eq!(margin(&[0.0; 9], &[0.0; 9], &y), 8.111_111_111_111_11);
        assert!(margin(&[0.0; 9], &[20.0; 9], &y) < 0.0);
    }
}
