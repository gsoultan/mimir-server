// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! Holt-Winters exponential smoothing (the `Smoothing` of mimir's forecast
//! package): a level, a damped trend and an additive season, each updated
//! a little by every new value. It needs one series of a few dozen steps,
//! so it suits a short history that boosted trees can't learn from.
//! ferrostat's own smoothing takes no series with a step missing, as days
//! without a sale are, so this server has its own.

use super::lags::scale;

/// How much of each new value the level, the trend and the season take,
/// and how much of the trend carries on each step, so that a forecast
/// flattens over time.
type Rates = [f64; 4];

const FIRST: Rates = [0.3, 0.05, 0.1, 0.98];
const LEAST: Rates = [0.01, 0.0, 0.0, 0.8];
const MOST: Rates = [0.99, 0.5, 0.99, 1.0];

/// The state after a step.
struct State {
    rates: Rates,
    level: f64,
    trend: f64,
    /// The season's effects, by a step's place in it; empty for none.
    season: Vec<f64>,
}

/// The mean of the values that are there, if any is.
fn mean(z: &[f64]) -> Option<f64> {
    let known = z.iter().filter(|v| !v.is_nan());
    let (sum, n) = known.fold((0.0, 0.0), |(sum, n), v| (sum + v, n + 1.0));
    (n > 0.0).then_some(sum / n)
}

impl State {
    fn new(season: usize) -> State {
        State {
            rates: FIRST,
            level: 0.0,
            trend: 0.0,
            season: vec![0.0; season],
        }
    }

    /// Starts from the first values of z: the level and trend from the
    /// first season or two, the season from the first one's departures
    /// from the level.
    fn start(&mut self, z: &[f64]) {
        let s = self.season.len();
        let of = |from: usize, to: usize| z.get(from..to.min(z.len())).unwrap_or_default();
        self.trend = 0.0;
        self.level = mean(of(0, s.max(1))).unwrap_or(0.0);
        if s == 0 {
            return;
        }
        if let Some(second) = mean(of(s, 2 * s)) {
            self.trend = (second - self.level) / s as f64;
        }
        for (e, v) in self.season.iter_mut().zip(z) {
            *e = if v.is_nan() { 0.0 } else { v - self.level };
        }
    }

    fn effect(&self, t: usize) -> f64 {
        let place = t.checked_rem(self.season.len()).unwrap_or(0);
        self.season.get(place).copied().unwrap_or(0.0)
    }

    /// The forecast of step t's value from the state after the one before.
    fn next(&self, t: usize) -> f64 {
        self.level + self.rates[3] * self.trend + self.effect(t)
    }

    /// Takes in step t's value v, or only carries on when it is missing.
    fn update(&mut self, t: usize, v: f64) {
        let [a, b, g, phi] = self.rates;
        let (level, trend) = (self.level, self.trend);
        if v.is_nan() {
            self.level = level + phi * trend;
            self.trend = phi * trend;
            return;
        }
        let effect = self.effect(t);
        self.level = a * (v - effect) + (1.0 - a) * (level + phi * trend);
        self.trend = b * (self.level - level) + (1.0 - b) * phi * trend;
        let place = t.checked_rem(self.season.len()).unwrap_or(0);
        if let Some(e) = self.season.get_mut(place) {
            *e = g * (v - self.level) + (1.0 - g) * effect;
        }
    }

    /// The squared errors of the forecasts of each step of z from those
    /// before it, after the first season or step, which it starts from.
    fn error(&mut self, z: &[f64], rates: Rates) -> f64 {
        self.rates = rates;
        self.start(z);
        let skip = self.season.len().max(1);
        let mut off = 0.0;
        for (t, &v) in z.iter().enumerate() {
            if t >= skip && !v.is_nan() {
                off += (self.next(t) - v).powi(2);
            }
            self.update(t, v);
        }
        off
    }

    /// The rates that forecast z best, found one at a time, in coarse then
    /// fine steps.
    fn search(&mut self, z: &[f64]) -> Rates {
        let (mut best, mut rates) = (f64::INFINITY, FIRST);
        let mut most = MOST;
        if self.season.is_empty() {
            (rates[2], most[2]) = (0.0, 0.0);
        }
        let mut by = 0.1;
        while by > 1e-3 {
            for round in 0..3 {
                let before = best;
                for (i, (&lo, &hi)) in LEAST.iter().zip(&most).enumerate() {
                    if lo == hi {
                        continue;
                    }
                    // Both ways from where this rate stands now.
                    let from = rates.get(i).copied().unwrap_or(lo);
                    for to in [from - by, from + by] {
                        let mut could = rates;
                        if let Some(r) = could.get_mut(i) {
                            *r = to.clamp(lo, hi);
                        }
                        let off = self.error(z, could);
                        if off < best {
                            (best, rates) = (off, could);
                        }
                    }
                }
                if best == before && round > 0 {
                    break;
                }
            }
            by /= 3.0;
        }
        rates
    }
}

/// The next steps values of a series, by the smoothing that forecast each
/// of its steps best from those before it. None for one too short: it
/// needs 3 steps, 2 of them known, and 2 seasons when there is a season.
pub fn smooth(series: &[f32], season: usize, steps: usize) -> Option<Vec<f32>> {
    let n = series.len();
    let known = series.iter().filter(|v| !v.is_nan()).count();
    if n < 3 || n < 2 * season || known < 2 {
        return None;
    }
    let k = scale(series);
    let z: Vec<f64> = series.iter().map(|v| f64::from(v / k)).collect();
    // A tenth is left out of the search, as many as mimir scored it on.
    let hold = (n / 10).min(season.max(14)).max(1).min(n - 2);
    let fit = z
        .get(..n - hold)
        .filter(|f| f.len() >= 2 * season)
        .unwrap_or(&z);
    let mut s = State::new(season);
    s.rates = s.search(fit);
    s.start(&z);
    for (t, &v) in z.iter().enumerate() {
        s.update(t, v);
    }
    let (mut damp, mut carry) = (0.0, 1.0);
    Some(
        (0..steps)
            .map(|h| {
                carry *= s.rates[3];
                damp += carry;
                (s.level + damp * s.trend + s.effect(n + h)) as f32 * k
            })
            .collect(),
    )
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    #[test]
    fn follows_a_season_and_a_trend() {
        let week = [5.0, 6.0, 7.0, 8.0, 12.0, 15.0, 10.0f32];
        let at = |t: usize| 100.0 + 0.2 * t as f32 + week[t % 7];
        let mut s: Vec<f32> = (0..70).map(at).collect();
        s[30] = f32::NAN;
        let next = smooth(&s, 7, 14).unwrap();
        for (h, v) in next.iter().enumerate() {
            assert!((v - at(70 + h)).abs() < 3.0, "{h}: {v}, not {}", at(70 + h));
        }
    }

    #[test]
    fn leaves_what_is_too_short() {
        assert!(smooth(&[1.0, 2.0], 0, 3).is_none());
        assert!(smooth(&[1.0; 13], 7, 3).is_none());
        assert!(smooth(&[1.0, f32::NAN, f32::NAN, f32::NAN], 0, 3).is_none());
        assert_eq!(smooth(&[2.0; 5], 0, 2).unwrap(), [2.0, 2.0]);
    }
}
