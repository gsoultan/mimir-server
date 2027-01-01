// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! Forecasts by boosted trees over each step's latest values, as the
//! models that win forecasting contests do: one model learns from every
//! series at once (the `Model` of mimir's forecast package).
//!
//! Each series is scaled by the mean size of its values, so a model learns
//! the shape of series in thousands and in tens alike. A value of NaN is
//! missing. It forecasts a step at a time, reading each forecast as the
//! next step's latest value.

use std::f64::consts::TAU;

use ferrostat::linalg::Matrix;
use ferrostat::ml::{FittedGradientBoostingRegressor, GradientBoostingRegressor, Predict};
use ferrostat::random::Rng;

use super::super::daysoff::INPUTS;
use crate::error::{Error, Result};

/// The columns known ahead of each step, from the series' first on.
pub type Inputs<'a> = Option<&'a [[f32; INPUTS]]>;

/// The most series forecast at once, which bounds the memory it takes.
const TOGETHER: usize = 1024;

/// What a step reads.
#[derive(Clone, Copy)]
pub struct Reads {
    /// How many of the latest values.
    pub lags: usize,
    /// The length of the series' cycle; 0 for none.
    pub season: usize,
    /// Whether days off are known.
    pub inputs: bool,
}

impl Reads {
    /// How many numbers that is: the values, their mean, how many there
    /// are, the place in the season as a sine and a cosine, and the days
    /// off.
    pub fn width(&self) -> usize {
        let season = if self.season > 0 { 2 } else { 0 };
        self.lags + 2 + season + if self.inputs { INPUTS } else { 0 }
    }

    /// The fewest steps a series needs to be learned from.
    pub fn fewest(&self) -> usize {
        self.lags + 2
    }

    /// Adds to x the numbers of the step after those of the scaled series
    /// so_far.
    fn step(&self, x: &mut Vec<f64>, so_far: &[f32], inputs: Inputs<'_>) {
        let (mut sum, mut n) = (0.0, 0.0);
        let latest = so_far.iter().rev().copied();
        for v in latest.chain(std::iter::repeat(f32::NAN)).take(self.lags) {
            x.push(f64::from(v));
            if !v.is_nan() {
                sum += f64::from(v);
                n += 1.0;
            }
        }
        // 0/0 is NaN, the mean of nothing.
        x.extend([f64::from((sum / n) as f32), n]);
        let t = so_far.len();
        if self.season > 0 {
            let turn = TAU * (t % self.season) as f64 / self.season as f64;
            x.extend([turn.sin(), turn.cos()]);
        }
        if self.inputs {
            let own = inputs.and_then(|i| i.get(t)).copied();
            x.extend(own.unwrap_or([f32::NAN; INPUTS]).map(f64::from));
        }
    }
}

/// The mean size of the values that are there, or 1 when none is or all
/// are 0.
pub fn scale(s: &[f32]) -> f32 {
    let known = s.iter().filter(|v| !v.is_nan());
    let (sum, n) = known.fold((0.0, 0.0), |(sum, n), v| {
        (sum + f64::from(v.abs()), n + 1.0)
    });
    if sum == 0.0 {
        1.0
    } else {
        (sum / n) as f32
    }
}

/// Rows a booster learns from.
struct Rows {
    x: Vec<f64>,
    y: Vec<f64>,
}

impl Rows {
    /// None yet, and room for so many of that many numbers: they are most of
    /// what a forecast takes.
    fn with_room_for(rows: usize, width: usize) -> Rows {
        Rows {
            x: Vec::with_capacity(rows * width),
            y: Vec::with_capacity(rows),
        }
    }

    fn matrix(self, width: usize) -> Result<(Matrix, Vec<f64>)> {
        Ok((Matrix::from_vec(self.y.len(), width, self.x)?, self.y))
    }
}

/// Forecasts series.
pub struct Lags {
    reads: Reads,
    trees: FittedGradientBoostingRegressor,
}

impl Lags {
    /// Learns to forecast from series and what was known of their steps.
    /// The last steps of each, a tenth of the longest and at most a season
    /// or 14, tell when more trees stop helping.
    pub fn fit(reads: Reads, series: &[(&[f32], Inputs<'_>)]) -> Result<Lags> {
        let longest = series.iter().map(|(s, _)| s.len()).max().unwrap_or(0);
        let hold = (longest / 10).min(reads.season.max(14)).max(1);
        // From where on the steps of one are held back.
        let cut = |s: &[f32]| s.len().saturating_sub(hold).max(1);
        let rows = |of: fn(&[f32], usize) -> &[f32]| {
            let known = |s: &[f32]| of(s, cut(s)).iter().filter(|v| !v.is_nan()).count();
            let rows = series.iter().map(|(s, _)| known(s)).sum();
            Rows::with_room_for(rows, reads.width())
        };
        let mut train = rows(|s, cut| s.get(1..cut).unwrap_or_default());
        let mut held = rows(|s, cut| s.get(cut..).unwrap_or_default());
        for (s, inputs) in series {
            let k = scale(s);
            let z: Vec<f32> = s.iter().map(|v| v / k).collect();
            let cut = cut(&z);
            for (t, &v) in z.iter().enumerate().skip(1) {
                if v.is_nan() {
                    continue; // no answer to learn
                }
                let to = if t < cut { &mut train } else { &mut held };
                reads.step(&mut to.x, z.get(..t).unwrap_or_default(), *inputs);
                to.y.push(f64::from(v));
            }
        }
        if train.y.len() < 2 {
            return Err(Error::Other(format!(
                "forecast: {} steps to learn from",
                train.y.len()
            )));
        }
        let m = GradientBoostingRegressor::new(1000)
            .learning_rate(0.05)
            .max_depth(6)
            .min_child_weight(5.0)
            .lambda(1.0);
        let mut rng = Rng::seed_from_u64(1);
        let (x, y) = train.matrix(reads.width())?;
        let trees = if held.y.is_empty() {
            m.fit(&x, &y, &mut rng)?
        } else {
            let (hx, hy) = held.matrix(reads.width())?;
            m.early_stopping(50)
                .fit_with_validation(&x, &y, &hx, &hy, &mut rng)?
        };
        Ok(Lags { reads, trees })
    }

    /// The next steps values of each series.
    pub fn ahead(&self, series: &[(&[f32], Inputs<'_>)], steps: usize) -> Result<Vec<Vec<f32>>> {
        let mut out = Vec::with_capacity(series.len());
        for some in series.chunks(TOGETHER) {
            out.extend(self.ahead_of(some, steps)?);
        }
        Ok(out)
    }

    fn ahead_of(&self, series: &[(&[f32], Inputs<'_>)], steps: usize) -> Result<Vec<Vec<f32>>> {
        let scales: Vec<f32> = series.iter().map(|(s, _)| scale(s)).collect();
        let mut z: Vec<Vec<f32>> = series
            .iter()
            .zip(&scales)
            .map(|((s, _), k)| {
                let mut z = Vec::with_capacity(s.len() + steps);
                z.extend(s.iter().map(|v| v / k));
                z
            })
            .collect();
        let width = self.reads.width();
        let mut next = vec![0.0; series.len()];
        let mut x = Vec::with_capacity(series.len() * width);
        for _ in 0..steps {
            x.clear();
            for (z, (_, inputs)) in z.iter().zip(series) {
                self.reads.step(&mut x, z, *inputs);
            }
            let rows = Matrix::from_vec(series.len(), width, x)?;
            self.trees.predict_into(&rows, &mut next)?;
            x = rows.into_vec();
            for (z, v) in z.iter_mut().zip(&next) {
                z.push(*v as f32);
            }
        }
        Ok(z.iter()
            .zip(&scales)
            .zip(series)
            .map(|((z, k), (s, _))| z.iter().skip(s.len()).map(|v| v * k).collect())
            .collect())
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    #[test]
    fn a_step_reads_the_latest_values_first() {
        let reads = Reads {
            lags: 3,
            season: 4,
            inputs: true,
        };
        let mut x = Vec::new();
        let days = [[0.0; INPUTS], [0.0; INPUTS], [1.0, 2.0, 3.0]];
        reads.step(&mut x, &[1.0, f32::NAN], Some(&days));
        assert_eq!(x.len(), reads.width());
        assert!(x[0].is_nan() && x[1] == 1.0 && x[2].is_nan(), "{x:?}");
        assert_eq!((x[3], x[4]), (1.0, 1.0));
        // Step 2 of 4 is half way round.
        assert!(x[5].abs() < 1e-9 && (x[6] + 1.0).abs() < 1e-9);
        assert_eq!(x[7..], [1.0, 2.0, 3.0]);
    }

    #[test]
    fn learns_a_week() {
        let week = [10.0, 12.0, 11.0, 13.0, 20.0, 30.0, 25.0f32];
        let s: Vec<f32> = (0..200).map(|t| week[t % 7]).collect();
        let reads = Reads {
            lags: 14,
            season: 7,
            inputs: false,
        };
        let m = Lags::fit(reads, &[(&s, None)]).unwrap();
        let next = m.ahead(&[(&s, None)], 10).unwrap();
        for (h, v) in next[0].iter().enumerate() {
            let want = week[(200 + h) % 7];
            assert!((v - want).abs() < 0.5, "{h}: {v}, not {want}");
        }
        assert!(Lags::fit(reads, &[(&[1.0, 2.0], None)]).is_err());
    }
}
