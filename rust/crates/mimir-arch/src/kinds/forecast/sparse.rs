// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! Demand at few steps, such as sales of a spare part or a slow seller,
//! where smoothing and trees chase the last few sales and forecast too
//! much or too little (the `Intermittent` of mimir's forecast package,
//! after Croston, 1972). It smooths the size of the demand when there is
//! some apart from how often there is any. The forecast is flat: the
//! demand a step to plan stock for.

/// How the size and how often are put together.
#[derive(Clone, Copy, PartialEq)]
enum Way {
    /// The size over the steps between demands, with the correction of
    /// Syntetos and Boylan (2005).
    PerGap,
    /// The size times the chance of any demand at a step, which falls with
    /// every step without one, so that what nobody buys any more fades out
    /// (Teunter, Syntetos and Babai, 2011).
    ByChance,
}

const RATES: [f64; 6] = [0.02, 0.05, 0.1, 0.15, 0.2, 0.3];

/// The state after a step.
struct State {
    way: Way,
    /// How much of each new size the size takes, and of each new gap, or
    /// step's demand or none, how often does.
    rates: (f64, f64),
    size: f64,
    interval: f64,
    chance: f64,
    /// Steps since the last demand.
    gap: f64,
}

impl State {
    /// Starts from the mean size, the mean gap and the share of steps with
    /// any demand in z.
    fn start(way: Way, rates: (f64, f64), z: &[f32]) -> State {
        let demands: Vec<(usize, f64)> = z
            .iter()
            .enumerate()
            .filter(|(_, v)| **v > 0.0)
            .map(|(t, v)| (t, f64::from(*v)))
            .collect();
        let known = z.iter().filter(|v| !v.is_nan()).count();
        let n = demands.len();
        let interval = match (demands.first(), demands.last()) {
            (Some((a, _)), Some((b, _))) if n > 1 => (b - a) as f64 / (n - 1) as f64,
            _ => 1.0,
        };
        State {
            way,
            rates,
            size: demands.iter().map(|(_, v)| v).sum::<f64>() / n.max(1) as f64,
            interval,
            chance: n as f64 / known.max(1) as f64,
            gap: 0.0,
        }
    }

    /// The demand a step it forecasts now.
    fn rate(&self) -> f64 {
        match self.way {
            Way::ByChance => self.chance * self.size,
            Way::PerGap => self.size / self.interval * (1.0 - self.rates.1 / 2.0),
        }
    }

    /// Takes in a step's value, NaN when it isn't known.
    fn update(&mut self, v: f32) {
        self.gap += 1.0;
        if v.is_nan() {
            return;
        }
        let (a, b) = self.rates;
        if v > 0.0 {
            self.size += a * (f64::from(v) - self.size);
            self.interval += b * (self.gap - self.interval);
            self.chance += b * (1.0 - self.chance);
            self.gap = 0.0;
        } else {
            self.chance -= b * self.chance;
        }
    }

    /// The squared errors of its forecasts of each step of z from those
    /// before it, after the first demand.
    fn error(mut self, z: &[f32]) -> f64 {
        let (mut off, mut started) = (0.0, false);
        for &v in z {
            if started && !v.is_nan() {
                off += (self.rate() - f64::from(v)).powi(2);
            }
            started = started || v > 0.0;
            self.update(v);
        }
        off
    }
}

/// The demand a step after a series that is [`sparse`], by the way and the
/// smoothing that forecast its steps best.
pub fn demand(series: &[f32]) -> f32 {
    let n = series.len();
    // A tenth is left out of the search, as many as mimir scored it on.
    let hold = (n / 10).clamp(1, 14).min(n.saturating_sub(2));
    let fit = series
        .get(..n - hold)
        .filter(|f| f.iter().filter(|v| **v > 0.0).count() >= 2)
        .unwrap_or(series);
    let mut best = (f64::INFINITY, Way::PerGap, (0.1, 0.1));
    for way in [Way::PerGap, Way::ByChance] {
        for a in RATES {
            for b in RATES {
                let off = State::start(way, (a, b), fit).error(fit);
                if off < best.0 {
                    best = (off, way, (a, b));
                }
            }
        }
    }
    let mut s = State::start(best.1, best.2, series);
    for &v in series {
        s.update(v);
    }
    s.rate() as f32
}

/// Whether a series has demand at fewer than 3 in 4 of its known steps,
/// though at 2 at least, and none below 0: the rule of thumb (Syntetos,
/// Boylan and Croston, 2005, a mean gap above 1.32 steps) for when
/// [`demand`] forecasts better than smoothing.
pub fn sparse(series: &[f32]) -> bool {
    let known = series.iter().filter(|v| !v.is_nan()).count();
    let demands = series.iter().filter(|v| **v > 0.0).count();
    let below = series.iter().any(|v| *v < 0.0);
    !below && demands >= 2 && known as f64 / demands as f64 > 1.32
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn plans_for_a_slow_seller() {
        // Four sold every fourth step.
        let slow: Vec<f32> = (0..80)
            .map(|t| if t % 4 == 0 { 4.0 } else { 0.0 })
            .collect();
        assert!(sparse(&slow));
        let rate = demand(&slow);
        assert!((0.8..1.3).contains(&rate), "{rate}");
        // One nobody buys any more fades out.
        let mut gone = slow;
        gone.extend([0.0; 60]);
        assert!(demand(&gone) < rate, "{} after {rate}", demand(&gone));
    }

    #[test]
    fn knows_a_slow_seller() {
        assert!(!sparse(&[1.0; 20]));
        assert!(!sparse(&[0.0, 0.0, 1.0, 0.0]));
        assert!(!sparse(&[1.0, 0.0, 0.0, 1.0, -1.0]));
        assert!(!sparse(&[]));
    }
}
