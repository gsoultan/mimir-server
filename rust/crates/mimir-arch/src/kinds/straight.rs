// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! Straight lines, support vector machines, nearest neighbours and naive
//! Bayes.

use ferrostat::linalg::Matrix;
use ferrostat::ml::{
    FittedLinearRegression, FittedLogisticRegression, Gamma, GaussianNb, Kernel, KnnClassifier,
    KnnRegressor, LinearRegression, LogisticRegression, Solver, Svc, Svr, Weights,
};
use ferrostat::StatError;

use super::auto::blended;
use super::fitted::{keep, scaled, table, Scaler, Seen};
use super::trees::restored;
use crate::error::{Error, Result};
use crate::learner::{go_on, tended, Data, How, Inputs, Learner, Made, Task, Watch};
use crate::tensors::Tensors;

/// How much a straight line's slopes are held down.
const L2: f64 = 1e-4;
/// The most numbers that ferrostat finds all at once. It walks to more of them.
const AT_ONCE: usize = 1000;
/// How near to the best lines it walks at first, and for how many steps.
const NEAR: f64 = 1e-5;
const STEPS: usize = 3000;
/// The most rows a support vector machine learns from: a larger table is
/// sampled down to it, as its fit grows with the square of the rows.
pub const SVM_ROWS: usize = 10_000;
/// The most megabytes that it keeps of how alike every two of its rows are.
const ALIKE: usize = 200;
/// The most rows nearest neighbours keep, sampled down from a larger
/// table, since every answer compares a row with each.
const KNN_ROWS: usize = 100_000;
/// How many neighbours answer.
const NEIGHBOURS: usize = 7;

/// At most `most` of the rows, picked at random.
fn at_most(d: &Data, most: usize, seed: u64) -> std::borrow::Cow<'_, Data> {
    if d.rows() <= most {
        return std::borrow::Cow::Borrowed(d);
    }
    let aside = 1.0 - most as f64 / d.rows() as f64;
    std::borrow::Cow::Owned(d.split(aside, seed).0)
}

/// Turns a line fitted to evened rows into one that takes them as they
/// are; a missing cell counts as its column's average.
fn unscale(mut t: Tensors, s: &Scaler) -> Result<Tensors> {
    let width = s.mean.len();
    let mut weight = t.floats("Weight")?;
    let mut bias = t.floats("Bias")?;
    let by = s.divisors();
    for (w, b) in weight.chunks_mut(width.max(1)).zip(&mut bias) {
        let mut shift = f64::from(*b);
        for ((w, m), s) in w.iter_mut().zip(&s.mean).zip(&by) {
            *w /= s;
            shift -= f64::from(*w) * f64::from(*m);
        }
        *b = shift as f32;
    }
    let outputs = bias.len();
    t.put_floats("Weight", &[outputs, width], &weight);
    t.put_floats("Bias", &[1, outputs], &bias);
    t.put_floats("Fill", &[1, width], &s.mean);
    Ok(t)
}

pub(super) fn straight(d: &Data, task: Task, _: &Inputs<'_>, w: &dyn Watch) -> Result<Made> {
    go_on(w)?;
    let (s, even) = scaled(d);
    let x = even.matrix()?;
    let made = match task {
        Task::Regression => keep(&LinearRegression::new().l2(L2).fit(&x, &d.values())?),
        Task::Classification(k) => {
            let seen = Seen::of(d, k);
            seen.note(keep(&lines(&x, &seen.labels, w)?)?)
        }
    }?;
    go_on(w)?;
    w.progress(1, 1);
    unscale(made, &s)
}

/// The lines that tell rows with these labels apart best.
///
/// There is one for each label, or for two labels one. Close to the best ones a
/// step makes them better by less than their numbers show: ferrostat would walk
/// on for ever there, and then give up. So it stops a little before, and where
/// columns say nearly the same as each other, a little before that.
fn lines(x: &Matrix, labels: &[usize], w: &dyn Watch) -> Result<FittedLogisticRegression> {
    let of = LogisticRegression::new().l2(L2);
    let different = labels.iter().max().map_or(0, |most| most + 1);
    let lines = if different > 2 { different } else { 1 };
    if lines.saturating_mul(x.cols() + 1) <= AT_ONCE {
        match of.fit(x, labels) {
            Err(StatError::NoConvergence { .. }) => {}
            done => return Ok(done?),
        }
    }
    let of = of.solver(Solver::ProximalGradient).max_iter(STEPS);
    let mut near = NEAR;
    loop {
        go_on(w)?;
        match of.tol(near).fit(x, labels) {
            Err(StatError::NoConvergence { .. }) if near < 0.1 => near *= 10.0,
            done => return Ok(done?),
        }
    }
}

/// The mean of straight lines learned from separate shares of the rows.
fn merge_straight(parts: &[Tensors], weights: &[f64]) -> Result<Made> {
    if parts.iter().any(|t| Seen::noted(t).is_some()) {
        // Some share had no row of some category.
        return blended(parts, weights);
    }
    if let Some(ms) = restored::<FittedLinearRegression>(parts) {
        let ms: Vec<&FittedLinearRegression> = ms.iter().collect();
        return keep(&FittedLinearRegression::merge(&ms, Some(weights))?);
    }
    if let Some(ms) = restored::<FittedLogisticRegression>(parts) {
        let ms: Vec<&FittedLogisticRegression> = ms.iter().collect();
        return keep(&FittedLogisticRegression::merge(&ms, Some(weights))?);
    }
    Err(Error::Other(
        "the parts to merge aren't all straight lines".into(),
    ))
}

fn kernel_machine(d: &Data, task: Task, of: &Inputs<'_>, w: &dyn Watch) -> Result<Made> {
    vectors(d, task, of, w, (1.0, 0.0))
}

/// The most bytes that a support vector machine keeps of how alike every two of
/// so many rows are, four for each.
pub fn alike_take(rows: usize) -> usize {
    rows.saturating_mul(rows).saturating_mul(4).min(ALIKE << 20)
}

/// How many megabytes of that it may keep in room bytes, 0 for no bound. It
/// works out again what it doesn't, and comes to the same answers.
fn alike_in(room: usize) -> usize {
    match room {
        0 => ALIKE,
        room => (room >> 20).clamp(1, ALIKE),
    }
}

/// A support vector machine with mistakes costing c, and gamma, 0 for one
/// over how many columns there are, for how near a row must be to count.
pub(super) fn vectors(
    d: &Data,
    task: Task,
    of: &Inputs<'_>,
    w: &dyn Watch,
    (c, gamma): (f64, f64),
) -> Result<Made> {
    go_on(w)?;
    let alike = alike_in(of.room);
    let kernel = Kernel::Rbf(if gamma > 0.0 {
        Gamma::Value(gamma)
    } else {
        Gamma::Auto
    });
    let d = at_most(d, SVM_ROWS, 11);
    let (s, even) = scaled(&d);
    let x = even.matrix()?;
    let mut made = match task {
        Task::Regression => {
            // The answers are evened out too, so the width of what counts
            // as right suits them.
            let y = Scaler::fit(&d.y, 1);
            let by = y.divisors().first().copied().unwrap_or(1.0);
            let mean = y.mean.first().copied().unwrap_or(0.0);
            let even: Vec<f64> = y.transform(&d.y).iter().map(|&v| f64::from(v)).collect();
            let m = Svr::new().c(c).kernel(kernel).cache_size(alike);
            let mut made = tended(w, || keep(&m.fit(&x, &even)?))?;
            put_answers(&mut made, mean, by)?;
            made
        }
        Task::Classification(k) => {
            let seen = Seen::of(&d, k);
            let m = Svc::new().c(c).kernel(kernel).cache_size(alike);
            let m = m.probability(true);
            seen.note(tended(w, || keep(&m.fit(&x, &seen.labels)?))?)?
        }
    };
    go_on(w)?;
    w.progress(1, 1);
    s.put(&mut made);
    Ok(made)
}

/// Notes in a support vector machine's shape how its answers are turned
/// back into the numbers they stand for.
fn put_answers(t: &mut Tensors, mean: f32, std: f32) -> Result<()> {
    let mut shape: serde_json::Value = serde_json::from_str(t.shape().unwrap_or_default())?;
    if let Some(s) = shape.as_object_mut() {
        s.insert("YMean".into(), mean.into());
        s.insert("YStd".into(), std.into());
    }
    let shape = shape.to_string();
    *t = std::mem::take(t).with_shape(shape);
    Ok(())
}

fn nearest(d: &Data, task: Task, _: &Inputs<'_>, w: &dyn Watch) -> Result<Made> {
    neighbours(d, task, w, NEIGHBOURS, Weights::Distance)
}

/// Asks the k rows nearest a question, counting them by how near they are
/// or all the same.
pub(super) fn neighbours(
    d: &Data,
    task: Task,
    w: &dyn Watch,
    k: usize,
    by: Weights,
) -> Result<Made> {
    go_on(w)?;
    let d = at_most(d, KNN_ROWS, 13);
    let mut s = Scaler::fit(&d.x, d.features);
    // A number that is only 0 or 1, such as one value of a category, stays
    // unscaled, as scikit-learn's usual pipeline leaves it: evened out, a
    // rare category's 1 lies many deviations from its 0 and swamps every
    // other column in the distance.
    for (j, (m, by)) in s.mean.iter_mut().zip(&mut s.std).enumerate() {
        let mut cells = d.x.iter().skip(j).step_by(d.features.max(1));
        if cells.all(|v| *v == 0.0 || *v == 1.0) {
            (*m, *by) = (0.0, 1.0);
        }
    }
    let even = Data {
        x: s.transform(&d.x),
        features: d.features,
        y: Vec::new(),
    };
    let x = even.matrix()?;
    let mut made = match task {
        Task::Regression => keep(&KnnRegressor::new().k(k).weights(by).fit(&x, &d.values())?),
        Task::Classification(classes) => {
            let seen = Seen::of(&d, classes);
            let m = KnnClassifier::new().k(k).weights(by);
            seen.note(keep(&m.fit(&x, &seen.labels)?)?)
        }
    }?;
    s.put(&mut made);
    w.progress(1, 1);
    Ok(made)
}

pub(super) fn naive_bayes(d: &Data, task: Task, _: &Inputs<'_>, w: &dyn Watch) -> Result<Made> {
    go_on(w)?;
    let Task::Classification(k) = task else {
        return Err(Error::Other(
            "naive Bayes picks a category, not a number".into(),
        ));
    };
    let seen = Seen::of(d, k);
    let made = seen.note(keep(&GaussianNb::new().fit(&d.matrix()?, &seen.labels)?)?)?;
    w.progress(1, 1);
    Ok(made)
}

pub static STRAIGHT: Learner = Learner {
    how: How::Table(straight),
    build: table,
    merge: Some(merge_straight),
    holds_back: false,
};

pub static KERNEL_MACHINE: Learner = Learner {
    how: How::Table(kernel_machine),
    build: table,
    merge: None,
    holds_back: false,
};

pub static NEAREST: Learner = Learner {
    how: How::Table(nearest),
    build: table,
    merge: None,
    holds_back: false,
};

pub static NAIVE_BAYES: Learner = Learner {
    how: How::Table(naive_bayes),
    build: table,
    merge: None,
    holds_back: false,
};
