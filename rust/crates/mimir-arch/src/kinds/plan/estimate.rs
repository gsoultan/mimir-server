// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! What following a plan would likely have brought on journeys it didn't
//! learn from, by weighted doubly robust off-policy evaluation (Thomas and
//! Brunskill, 2016), as mimir's rl package estimates it.
//!
//! Each journey's rewards count as much as its decisions so far were what
//! the plan would pick, against how likely they were as things were done;
//! and what following the plan brings from each situation, learned from
//! the other journeys (Le, Voloshin and Yue, 2019), steadies the sum where
//! those weights swing, as they do on long journeys. It counts totals,
//! undiscounted.

use mimir_data::gorand::{Pcg, Rand};

use super::offline::{look_ahead, Journey, Log, Plan};
use crate::error::Result;
use crate::learner::{go_on, Watch};

/// How often, for the estimate, the plan takes another action it counts on
/// than its best, since a log seldom holds a long run of exactly its
/// picks.
const STRAYS: f64 = 0.1;
/// The least chance an action is taken to have had, and the most a journey
/// may weigh, which keep the weights from running away.
const LEAST_CHANCE: f64 = 0.01;
const MOST_WEIGHT: f64 = 1e100;
/// The most steps ahead it looks.
const FAR: usize = 60;
/// How many times journeys are drawn again to see how far the estimate
/// swings.
const DRAWS: usize = 200;

/// What a plan would likely bring, against what was done, per journey.
#[derive(Clone, Copy, Debug, Default)]
pub struct Estimate {
    /// How many journeys were scored.
    pub journeys: usize,
    /// The mean total a journey brought as it was done.
    pub logged: f64,
    /// The mean total it would likely have brought following the plan, and
    /// the range that falls in 9 times in 10.
    pub plan: f64,
    pub low: f64,
    pub high: f64,
    /// How many journeys the estimate rests on, after weighing each by how
    /// much it went as the plan says.
    pub effective: f64,
    /// The share of decisions where the plan picks what was done.
    pub agrees: f64,
}

/// What following a plan does at every decision of a log.
struct Following {
    /// How likely it is to take each action, how likely each was as the
    /// log was run, and its best.
    takes: Vec<f64>,
    was: Vec<f32>,
    best: Vec<usize>,
}

impl Following {
    fn of(plan: &Plan, log: &Log) -> Result<Following> {
        let k = log.actions;
        let was = plan.habits(log)?;
        let best = plan.picks(log)?;
        let mut takes = Vec::with_capacity(was.len());
        for (counted, best) in plan.counted(&was).chunks(k).zip(&best) {
            let n = counted.iter().filter(|c| **c).count().max(1) as f64;
            let chance = |(a, c): (usize, &bool)| {
                let stray = if *c { STRAYS / n } else { 0.0 };
                stray + if a == *best { 1.0 - STRAYS } else { 0.0 }
            };
            takes.extend(counted.iter().enumerate().map(chance));
        }
        Ok(Following { takes, was, best })
    }

    /// What a situation of the log is worth following the plan, from what
    /// each action is.
    fn worth(&self, i: usize, actions: &[f64]) -> f64 {
        let own = self.takes.iter().skip(i * actions.len());
        own.zip(actions).map(|(p, v)| p * v).sum()
    }
}

/// How many decisions a journey that didn't end holds at most: how long
/// the log runs.
fn usual_span(log: &Log) -> usize {
    let on = log.journeys.iter().filter(|j| !j.ended);
    match on.map(|j| j.steps.len()).max() {
        None | Some(0) => log.longest(),
        Some(n) => n,
    }
}

/// The log with one more number for each situation: how many decisions it
/// has left of the journey, that one included, or, for one that ended for
/// good, as many as span would leave. A log stops at a date, not where a
/// journey's future does, so the same situation is worth more with more of
/// the log to come.
fn with_left(log: &Log, span: usize) -> Log {
    let f = log.features;
    let mut situations = Vec::with_capacity(log.taken.len() * (f + 1));
    for Journey { steps, ended } in &log.journeys {
        let n = steps.len().max(if *ended { span } else { 0 });
        for (t, i) in steps.clone().enumerate() {
            let own = log.situations.get(i * f..(i + 1) * f);
            situations.extend(own.unwrap_or_default());
            situations.push((n - t) as f32);
        }
    }
    Log {
        features: f + 1,
        situations,
        ..log.clone()
    }
}

/// One step of a journey: how much the journey weighs up to it, and what
/// more it brought than the action taken was worth, with what the
/// situation was.
#[derive(Clone, Copy)]
struct Step {
    weight: f64,
    more: f64,
    worth: f64,
}

/// The weighted sums of some journeys at one step.
#[derive(Clone, Copy, Default)]
struct Sums {
    weight: f64,
    /// The last weights of the journeys that ended just before this step,
    /// which count from here on.
    ended: f64,
    more: f64,
    worth: f64,
}

/// The mean total of the journeys drawn. sums is room to work in.
fn total<'a>(drawn: impl Iterator<Item = &'a Vec<Step>>, sums: &mut Vec<Sums>) -> f64 {
    sums.clear();
    let mut n = 0.0;
    for steps in drawn {
        n += 1.0;
        if sums.len() <= steps.len() {
            sums.resize(steps.len() + 1, Sums::default());
        }
        let mut before = 1.0;
        for (s, to) in steps.iter().zip(sums.iter_mut()) {
            to.weight += s.weight;
            // The reward, less what was expected of the action taken, plus
            // what was expected of the situation: their weighted sums
            // cancel on average, and steady the estimate.
            to.more += s.weight * s.more;
            to.worth += before * s.worth;
            before = s.weight;
        }
        if let Some(to) = sums.get_mut(steps.len()) {
            to.ended += before;
        }
    }
    // Averages over every journey at each step add up to the mean total.
    let share = |of: f64, all: f64| if all > 0.0 { of / all } else { 0.0 };
    let (mut before, mut ended, mut out) = (n, 0.0, 0.0);
    for s in sums.iter() {
        ended += s.ended;
        let all = s.weight + ended;
        out += share(s.more, all) + share(s.worth, before);
        before = all;
    }
    out
}

/// Estimates, from the journeys held, what following plan would likely
/// bring.
pub fn estimate(
    plan: &Plan,
    train: &Log,
    held: &Log,
    seed: u64,
    w: &dyn Watch,
) -> Result<Estimate> {
    let span = usual_span(train);
    let follow = Following::of(plan, train)?;
    let rounds = train.longest().clamp(1, FAR);
    let quiet = Quiet(w);
    let then = |i: usize, actions: &[f64]| follow.worth(i, actions);
    let worth = look_ahead(&with_left(train, span), rounds, then, &quiet)?;
    let worth = worth.of(&with_left(held, span))?;
    let follow = Following::of(plan, held)?;
    let k = held.actions;
    let journeys: Vec<Vec<Step>> = held
        .journeys
        .iter()
        .map(|j| {
            let mut weight = 1.0;
            j.steps
                .clone()
                .zip(held.taken.iter().zip(&held.reward).skip(j.steps.start))
                .map(|(i, (a, reward))| {
                    let own = worth.get(i * k..(i + 1) * k).unwrap_or_default();
                    let takes = follow.takes.get(i * k + a).copied().unwrap_or(0.0);
                    let was = follow.was.get(i * k + a).copied().unwrap_or(0.0);
                    weight = (weight * takes / f64::from(was).max(LEAST_CHANCE)).min(MOST_WEIGHT);
                    Step {
                        weight,
                        more: reward - own.get(*a).copied().unwrap_or(0.0),
                        worth: follow.worth(i, own),
                    }
                })
                .collect()
        })
        .collect();
    let n = journeys.len();
    let agree = follow.best.iter().zip(&held.taken).filter(|(a, b)| a == b);
    let last = journeys.iter().filter_map(|j| Some(j.last()?.weight));
    let (sum, squares) = last.fold((0.0, 0.0), |(s, q), v| (s + v, q + v * v));
    let mut room = Vec::new();
    let mut r = Rand::new(Pcg::new(seed, 0x6573_7469));
    let mut swings = Vec::with_capacity(DRAWS);
    for _ in 0..DRAWS {
        go_on(w)?;
        let drawn: Vec<usize> = (0..n).map(|_| r.int_n(n)).collect();
        let drawn = drawn.iter().filter_map(|i| journeys.get(*i));
        swings.push(total(drawn, &mut room));
    }
    swings.sort_unstable_by(f64::total_cmp);
    let at = |i: usize| swings.get(i).copied().unwrap_or(0.0);
    Ok(Estimate {
        journeys: n,
        logged: held.reward.iter().sum::<f64>() / n.max(1) as f64,
        plan: total(journeys.iter(), &mut room),
        low: at(DRAWS / 20),
        high: at(DRAWS - 1 - DRAWS / 20),
        effective: if squares > 0.0 {
            sum * sum / squares
        } else {
            0.0
        },
        agrees: agree.count() as f64 / held.taken.len().max(1) as f64,
    })
}

/// Passes on a wish to stop, but no progress: the learning before has told
/// it all.
struct Quiet<'a>(&'a dyn Watch);

impl Watch for Quiet<'_> {
    fn stopped(&self) -> bool {
        self.0.stopped()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn step(weight: f64, more: f64, worth: f64) -> Step {
        Step {
            weight,
            more,
            worth,
        }
    }

    #[test]
    fn adds_up_averages_of_every_step() {
        // As they were done, each weighs 1: the mean total is what is
        // expected of each situation plus what more it brought.
        let all = [
            vec![step(1.0, 1.0, 2.0), step(1.0, 0.0, 3.0)],
            vec![step(1.0, 3.0, 4.0)],
        ];
        let mut room = Vec::new();
        assert_eq!(total(all.iter(), &mut room), 2.0 + 3.0 + 1.5);
        // One that went against the plan stops counting after it did, and
        // one that ended still weighs in.
        let all = [
            vec![step(0.0, 9.0, 2.0), step(0.0, 9.0, 9.0)],
            vec![step(2.0, 1.0, 4.0)],
        ];
        assert_eq!(total(all.iter(), &mut room), 3.0 + 1.0);
    }

    #[test]
    fn knows_how_much_is_left() {
        let log = Log {
            features: 0,
            actions: 2,
            taken: vec![0; 6],
            reward: vec![0.0; 6],
            journeys: vec![
                Journey {
                    steps: 0..2,
                    ended: true,
                },
                Journey {
                    steps: 2..6,
                    ended: false,
                },
            ],
            ..Log::default()
        };
        assert_eq!(usual_span(&log), 4);
        let left = with_left(&log, 4);
        assert_eq!(left.situations, [4.0, 3.0, 4.0, 3.0, 2.0, 1.0]);
    }
}
