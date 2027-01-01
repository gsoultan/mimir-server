// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! Models ferrostat fits to a table, kept as weights and opened again.

use std::sync::Arc;

use ferrostat::map::Map;
use ferrostat::ml::{Answers, Export, TableModel};
use ferrostat::model::Model;

use super::auto;
use crate::error::{Error, Result};
use crate::learner::{Data, Made};
use crate::module::{questions, Module};
use crate::tensors::{Tensors, SHAPE};

/// The note ferrostat keeps the shape under when mimir couldn't read the
/// model.
const OWN: &str = "ferrostat.shape";

/// What the names of trees' weights begin with that only the program in
/// ferrostat's file reads, which goes through many trees at once. It isn't kept:
/// a model is opened from the others here, which say the same in less.
const WALK: &str = "Walk.";

/// The weights of a fitted model, its shape noted.
pub fn keep(m: &impl Export) -> Result<Made> {
    let mut t = Tensors::read_those(&m.to_mim()?, |name| !name.starts_with(WALK))?;
    if let Some(shape) = t.notes.remove(OWN) {
        t.notes.insert(SHAPE.to_owned(), shape);
    }
    Ok(t)
}

/// The shape's fields for the categories a model has seen, and how many
/// there are.
const SEEN: &str = "Seen";
const LABELS: &str = "Labels";

/// The categories some rows have. ferrostat makes a model of as many as
/// its rows' answers name, so when one has no row, as a rare one kept
/// aside may not, the model learns those there are and its shape says
/// which they were.
pub(super) struct Seen {
    /// Each row's answer, as its place among those seen.
    pub labels: Vec<usize>,
    seen: Vec<usize>,
    of: usize,
}

impl Seen {
    /// Of k categories, those d's rows have.
    pub fn of(d: &Data, k: usize) -> Seen {
        let labels = d.labels();
        let k = k.max(2);
        let mut place = vec![None; k];
        for &l in &labels {
            if let Some(p) = place.get_mut(l) {
                *p = Some(0);
            }
        }
        let mut seen = Vec::new();
        for (l, p) in place.iter_mut().enumerate() {
            if p.is_some() {
                *p = Some(seen.len());
                seen.push(l);
            }
        }
        let labels = labels
            .into_iter()
            .map(|l| place.get(l).copied().flatten().unwrap_or(0))
            .collect();
        Seen {
            labels,
            seen,
            of: k,
        }
    }

    /// Notes them in the shape of the model that learned them, unless it
    /// saw all.
    pub fn note(&self, t: Tensors) -> Result<Tensors> {
        if self.seen.len() == self.of {
            return Ok(t);
        }
        let mut shape: serde_json::Value = serde_json::from_str(t.shape().unwrap_or_default())?;
        if let Some(s) = shape.as_object_mut() {
            s.insert(SEEN.into(), self.seen.clone().into());
            s.insert(LABELS.into(), self.of.into());
        }
        Ok(t.with_shape(shape.to_string()))
    }

    /// Those noted in a model that didn't see all, and how many there are.
    pub fn noted(t: &Tensors) -> Option<(Vec<usize>, usize)> {
        Seen::read(t.shape()?)
    }

    fn read(shape: &str) -> Option<(Vec<usize>, usize)> {
        let shape: serde_json::Value = serde_json::from_str(shape).ok()?;
        let seen = shape.get(SEEN)?.as_array()?;
        let seen: Option<Vec<usize>> = seen
            .iter()
            .map(|v| usize::try_from(v.as_u64()?).ok())
            .collect();
        let of = usize::try_from(shape.get(LABELS)?.as_u64()?).ok()?;
        seen.filter(|s| s.iter().all(|l| *l < of)).zip(Some(of))
    }
}

/// A model that saw some of the categories, answering for all of them:
/// one it never saw has no chance.
struct Spread {
    inner: Arc<dyn Module>,
    seen: Vec<usize>,
    of: usize,
}

impl Module for Spread {
    fn width(&self) -> usize {
        self.inner.width()
    }

    fn answers(&self) -> usize {
        self.of
    }

    fn run(&self, rows: &[f32], out: &mut [f32]) -> Result<()> {
        let few = self.inner.ask(rows)?;
        out.fill(f32::MIN_POSITIVE.ln());
        for (out, few) in out
            .chunks_mut(self.of.max(1))
            .zip(few.chunks(self.seen.len().max(1)))
        {
            for (&l, v) in self.seen.iter().zip(few) {
                if let Some(o) = out.get_mut(l) {
                    *o = *v;
                }
            }
        }
        Ok(())
    }
}

/// A table model of any kind ferrostat knows.
struct Table {
    model: TableModel,
    /// It says chances, which are kept as their logarithms.
    chances: bool,
}

impl Module for Table {
    fn width(&self) -> usize {
        self.model.features()
    }

    fn answers(&self) -> usize {
        self.model.answers().width()
    }

    fn run(&self, rows: &[f32], out: &mut [f32]) -> Result<()> {
        questions(self.width(), rows)?;
        self.model
            .answer_into(rows, out)
            .map_err(|e| Error::Input(e.to_string()))?;
        if self.chances {
            out.iter_mut()
                .for_each(|p| *p = p.max(f32::MIN_POSITIVE).ln());
        }
        Ok(())
    }
}

/// Opens the table model of this shape that the weights hold: trees,
/// straight lines, a support vector machine, nearest neighbours, naive
/// Bayes, groups or an isolation forest, or a blend of a few of them.
pub fn table(shape: &str, t: &Tensors) -> Result<Arc<dyn Module>> {
    if let Some(s) = auto::Shape::read(shape) {
        return auto::open(&s, t);
    }
    let file = Tensors {
        tensors: t.tensors.clone(),
        notes: Default::default(),
    }
    .with_shape(shape)
    .write()?;
    let model = Model::from_map(Map::keep(file))
        .and_then(|m| TableModel::from_model(&m))
        .map_err(|e| Error::Weights(e.to_string()))?
        .ok_or_else(|| Error::Weights("the file holds another kind of model".into()))?;
    let chances = matches!(
        model.answers(),
        Answers::Probabilities(_) | Answers::Label(_) | Answers::Groups(_)
    );
    let inner: Arc<dyn Module> = Arc::new(Table { model, chances });
    Ok(match Seen::read(shape) {
        Some((seen, of)) if seen.len() == inner.answers() => Arc::new(Spread { inner, seen, of }),
        _ => inner,
    })
}

/// The mean and spread of each column, leaving missing cells out, as the
/// models that compare columns even them out by: a column that never changes
/// has a spread of 0.
#[derive(Clone, Debug, PartialEq)]
pub struct Scaler {
    pub mean: Vec<f32>,
    pub std: Vec<f32>,
}

impl Scaler {
    pub fn fit(x: &[f32], width: usize) -> Scaler {
        let mut s = Scaler {
            mean: vec![0.0; width],
            std: vec![0.0; width],
        };
        for (j, (mean, std)) in s.mean.iter_mut().zip(&mut s.std).enumerate() {
            let cells = || {
                x.iter()
                    .skip(j)
                    .step_by(width.max(1))
                    .map(|&v| f64::from(v))
                    .filter(|v| !v.is_nan())
            };
            let (sum, n) = cells().fold((0.0, 0.0), |(s, n), v| (s + v, n + 1.0));
            if n == 0.0 {
                continue;
            }
            let m = sum / n;
            let spread = (cells().map(|v| (v - m) * (v - m)).sum::<f64>() / n).sqrt();
            *mean = m as f32;
            if spread > 1e-12 * m.abs().max(1.0) {
                *std = spread as f32;
            }
        }
        s
    }

    /// The rows evened out: missing cells and columns that never change
    /// become 0.
    pub fn transform(&self, x: &[f32]) -> Vec<f32> {
        x.chunks(self.mean.len().max(1))
            .flat_map(|row| {
                row.iter()
                    .zip(&self.mean)
                    .zip(&self.std)
                    .map(|((v, m), s)| {
                        if v.is_nan() || *s == 0.0 {
                            0.0
                        } else {
                            (v - m) / s
                        }
                    })
            })
            .collect()
    }

    /// The spreads to divide by: 1 for a column that never changes.
    pub fn divisors(&self) -> Vec<f32> {
        self.std
            .iter()
            .map(|&s| if s == 0.0 { 1.0 } else { s })
            .collect()
    }

    /// Notes in a model fitted to evened rows how to even the next ones,
    /// so that it takes rows as they are.
    pub fn put(&self, t: &mut Tensors) {
        t.put_floats("Mean", &[1, self.mean.len()], &self.mean);
        t.put_floats("Std", &[1, self.std.len()], &self.divisors());
    }
}

/// The data with its rows evened out.
pub fn scaled(d: &Data) -> (Scaler, Data) {
    let s = Scaler::fit(&d.x, d.features);
    let x = s.transform(&d.x);
    (
        s,
        Data {
            x,
            features: d.features,
            y: d.y.clone(),
        },
    )
}
