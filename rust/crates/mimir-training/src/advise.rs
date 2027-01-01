// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! Advice before anything is taught: what a table is like, for the
//! recommendation (see [`crate::recommend`]), and a quick test of every kind
//! of model on a sample of it.

use std::time::{Duration, Instant};

use mimir_arch::{Architecture, Data, How, Inputs, Learner, Task, Watch};
use mimir_data::gorand::{Pcg, Rand};
use mimir_data::schema;
use mimir_data::table::Table;

use crate::error::{Error, Result};
use crate::examples;
use crate::load::{from_table, Source};
use crate::recommend::{family_arch, Profile, FAMILIES};
use crate::score::{argmax, wilson};
use crate::settings::{DatasetKind, Settings};
use crate::task::{go_on, Follow};

/// The rows a quick test samples, and the least of each answer it keeps
/// when the table has them.
const ROWS: usize = 2000;
const EACH: usize = 200;
/// The most numbers kept for that least: 128 MB of them. A thousand answers
/// told from a column of text would otherwise take a gigabyte, and teaching
/// takes that a few times over.
const NUMBERS: usize = 32 << 20;
/// How long it may take. What wasn't tried by then counts as failed.
const BUDGET: Duration = Duration::from_secs(90);
/// How near two kinds' R² are when they are too close to call.
const CLOSE: f64 = 0.02;
/// How many parts the rows are cut into: each kind learns from all but one
/// and is scored on that one, each in turn.
const FOLDS: usize = 5;

/// Reads what the recommendation needs from a table: its size, its kinds
/// of column, how empty it is and how even its answers are. number says
/// the model will answer a number.
pub fn profile_of(src: &Source, number: bool) -> Result<Profile> {
    if src.kind != DatasetKind::Table {
        return Err(Error::table("only tables get a recommendation"));
    }
    let t = src.table()?;
    let kinds = |all: &[&str]| {
        let of = |c: &&schema::Column| all.contains(&c.kind.as_str());
        t.columns.iter().filter(of).count()
    };
    let cells = t.rows * t.columns.len();
    let empty: usize = t.profile.iter().map(|p| p.empty).sum();
    let mut p = Profile {
        rows: t.rows,
        inputs: t.columns.len(),
        numbers: kinds(&[schema::NUMBER]),
        texts: kinds(&[schema::TEXT]),
        categories: kinds(&[schema::CATEGORY, schema::YES_NO, schema::KEY]),
        empty: empty as f64 / cells.max(1) as f64,
        number,
        gives_away: t
            .columns
            .iter()
            .zip(&t.profile)
            .filter(|(_, p)| p.tells_answer)
            .map(|(c, _)| c.name.clone())
            .collect(),
        dated: t.date_column.clone(),
        ..Profile::default()
    };
    // The least common answer, the first by name of those as rare.
    let rarest = t.answers.iter().min_by_key(|&(label, &n)| (n, label));
    if let (false, Some((label, &n))) = (number, rarest) {
        let total: usize = t.answers.values().sum();
        p.labels = t.answers.len();
        p.rare = n as f64 / total.max(1) as f64;
        p.rare_label.clone_from(label);
    }
    Ok(p)
}

/// How one kind of model did in a quick test.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct QuickTry {
    /// One of [`FAMILIES`], and its name.
    pub family: &'static str,
    pub arch: String,
    /// The share right, or R² for a number, on rows it didn't learn from,
    /// and the range it likely falls in on new rows, 95% of the time
    /// (shares only).
    pub plain: f64,
    pub low: f64,
    pub high: f64,
    pub millis: i64,
    pub failed: bool,
}

/// What a quick test found.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct QuickResult {
    /// How many of the table's rows, `of`, it was taught on.
    pub rows: usize,
    pub of: usize,
    /// Scores are R². Else `baseline` is the share always answering
    /// `baseline_label` gets right.
    pub number: bool,
    pub baseline: f64,
    pub baseline_label: String,
    /// Each kind, best first.
    pub tries: Vec<QuickTry>,
    /// The best two are too close to call: their ranges overlap, or for a
    /// number their R² is within 0.02.
    pub close: bool,
}

/// Teaches each kind of table model, with its usual settings, on a sample
/// of the table, scores each on rows it didn't learn from, and ranks them.
pub fn quick_test(src: &Source, number: bool, follow: &dyn Follow) -> Result<QuickResult> {
    let name = if number { "number-auto" } else { "table-auto" };
    let a = mimir_arch::lookup(name)
        .ok_or_else(|| Error::Other(format!("training: no {name} architecture")))?;
    let watch = Until {
        follow,
        end: Instant::now() + BUDGET,
    };
    let Tried { d, labels, of } = Tried::pick(src, a, number)?;
    let mut out = QuickResult {
        rows: d.rows(),
        of,
        number,
        ..QuickResult::default()
    };
    let task = if number {
        Task::Regression
    } else {
        let counts = counts(&d.y, labels.len());
        // The most common answer, the first of those as common.
        let top = (0..counts.len()).rev().max_by_key(|&i| counts.get(i));
        let top = top.unwrap_or_default();
        let n = counts.get(top).copied().unwrap_or_default();
        out.baseline = n as f64 / out.rows.max(1) as f64;
        out.baseline_label = labels.get(top).cloned().unwrap_or_default();
        Task::Classification(labels.len().max(2))
    };
    let parts = Folds::of(d, task);
    for family in FAMILIES {
        let Some(arch) = family_arch(family, number) else {
            continue;
        };
        let started = Instant::now();
        let scored = Learner::of(&arch)
            .ok_or_else(|| Error::other("no learner"))
            .and_then(|learner| parts.score(learner, &watch));
        go_on(follow)?;
        let mut t = QuickTry {
            family,
            arch,
            millis: i64::try_from(started.elapsed().as_millis()).unwrap_or(i64::MAX),
            failed: scored.is_err(),
            plain: scored.ok().filter(|v| v.is_finite()).unwrap_or_default(),
            ..QuickTry::default()
        };
        if !number && !t.failed {
            let n = out.rows as f64;
            (t.low, t.high) = wilson(t.plain * n, n);
        }
        out.tries.push(t);
    }
    let by = |t: &QuickTry| (t.failed, -t.plain);
    out.tries.sort_by(|a, b| {
        let ((a_failed, a), (b_failed, b)) = (by(a), by(b));
        a_failed.cmp(&b_failed).then(a.total_cmp(&b))
    });
    if let [best, next, ..] = out.tries.as_slice() {
        out.close = !next.failed
            && match number {
                true => best.plain - next.plain < CLOSE,
                false => next.high >= best.low,
            };
    }
    Ok(out)
}

/// Stops a quick test when it is told to, or out of time.
struct Until<'a> {
    follow: &'a dyn Follow,
    end: Instant,
}

impl Watch for Until<'_> {
    fn stopped(&self) -> bool {
        self.follow.stopped() || Instant::now() >= self.end
    }
}

/// How many of the answers are each label.
fn counts(answers: &[f32], labels: usize) -> Vec<usize> {
    let mut out = vec![0; labels.max(2)];
    for &y in answers {
        if let Some(n) = out.get_mut(y as usize) {
            *n += 1;
        }
    }
    out
}

/// Which rows with these answers to try: at most [`ROWS`], at random, with at
/// least [`EACH`] of each answer that has them, so a rare answer isn't lost.
/// With many answers and many numbers in a row, those of [`NUMBERS`].
fn sample(answers: &[f32], number: bool, labels: usize, width: usize) -> Vec<usize> {
    let n = answers.len();
    if n <= ROWS {
        return (0..n).collect();
    }
    let mut order = Rand::new(Pcg::new(1, 2)).perm(n);
    if number || labels < 2 {
        order.truncate(ROWS);
    } else {
        let each = EACH.min(NUMBERS / (labels * width.max(1))).max(1);
        let most: Vec<usize> = counts(answers, labels)
            .iter()
            .map(|&all| ((all as f64 / n as f64 * ROWS as f64).round() as usize).max(each))
            .collect();
        let mut taken = vec![0; most.len()];
        order.retain(|&i| {
            let label = answers.get(i).map_or(usize::MAX, |&y| y as usize);
            match (taken.get_mut(label), most.get(label)) {
                (Some(taken), Some(most)) if *taken < *most => {
                    *taken += 1;
                    true
                }
                _ => false,
            }
        });
    }
    order.sort_unstable();
    order
}

/// The rows a quick test tries, of how many, and the names of their answers.
struct Tried {
    d: Data,
    labels: Vec<String>,
    of: usize,
}

impl Tried {
    /// Picks some of a table's rows. Their answers alone say which, so only the
    /// rows picked become numbers.
    fn pick(src: &Source, a: &Architecture, number: bool) -> Result<Tried> {
        let once = Settings {
            epochs: 1,
            ..Settings::default()
        };
        let mut t = src.table_of_numbers()?;
        let none = examples::Inputs::Rows {
            x: Vec::new(),
            width: t.features.len(),
        };
        let l = from_table(&mut t, a, &once, 1, none, &[])?;
        let labels = l.spec.labels;
        let order = l.train.next_order();
        let answers: Vec<f32> = order.iter().map(|&i| l.train.number(i)).collect();
        let picked: Vec<(usize, f32)> = sample(&answers, number, labels.len(), t.features.len())
            .into_iter()
            .filter_map(|k| Some((*order.get(k)?, *answers.get(k)?)))
            .collect();
        Ok(Tried {
            d: examples(&t, &src.file, &picked),
            labels,
            of: order.len(),
        })
    }
}

/// The rows of a table at these places, each with its answer, in this order.
fn examples(t: &Table, b: &[u8], rows: &[(usize, f32)]) -> Data {
    // The file gives them in its own order.
    let mut by_place: Vec<(usize, &(usize, f32))> = rows.iter().enumerate().collect();
    by_place.sort_unstable_by_key(|&(_, &(place, _))| place);
    let found = Data {
        x: t.numbers(b, by_place.iter().map(|(_, &(place, _))| place)),
        features: t.features.len(),
        y: by_place.iter().map(|(_, &(_, answer))| answer).collect(),
    };
    let mut order: Vec<usize> = (0..rows.len()).collect();
    order.sort_unstable_by_key(|&at| by_place.get(at).map(|&(k, _)| k));
    found.take(&order)
}

/// Rows cut into parts, each with its share of every answer.
struct Folds {
    task: Task,
    d: Data,
    /// Which rows to learn from and which to score on, for each part. They
    /// are taken one part at a time, so there is one copy of the rows and not
    /// one for each.
    parts: Vec<(Vec<usize>, Vec<usize>)>,
    /// The answers' average, which a number's R² is measured against.
    mean: f64,
}

impl Folds {
    fn of(d: Data, task: Task) -> Folds {
        let mut order = Rand::new(Pcg::new(1, 1)).perm(d.rows());
        if let Task::Classification(_) = task {
            order.sort_by_key(|&i| d.y.get(i).map_or(0, |&y| y as usize));
        }
        let part = |k: usize| {
            let of = |held: bool| -> Vec<usize> {
                let rows = order.iter().enumerate();
                rows.filter(|(at, _)| (at % FOLDS == k) == held)
                    .map(|(_, &i)| i)
                    .collect()
            };
            (of(false), of(true))
        };
        Folds {
            task,
            parts: (0..FOLDS.min(d.rows())).map(part).collect(),
            mean: d.y.iter().map(|&y| f64::from(y)).sum::<f64>() / d.rows().max(1) as f64,
            d,
        }
    }

    /// Teaches a kind on all parts but one, each in turn, and gives the
    /// share it answers right on the ones it didn't learn from, or its R².
    fn score(&self, learner: &Learner, watch: &dyn Watch) -> Result<f64> {
        let How::Table(fit) = learner.how else {
            return Err(Error::other("training: this kind reads a table's cells"));
        };
        let (mut right, mut rows) = (0, 0);
        let (mut missed, mut spread) = (0.0, 0.0);
        for (learn, held) in &self.parts {
            if watch.stopped() {
                return Err(Error::Stopped);
            }
            let (learn, held) = (self.d.take(learn), self.d.take(held));
            let made = fit(&learn, self.task, &Inputs::default(), watch)?;
            let model = (learner.build)(made.shape().unwrap_or_default(), &made)?;
            let answers = model.ask(&held.x)?;
            rows += held.rows();
            match self.task {
                Task::Classification(_) => {
                    let each = answers.chunks(model.answers().max(1)).zip(&held.y);
                    right += each.filter(|(a, y)| argmax(a) == **y as usize).count();
                }
                Task::Regression => {
                    for (&a, &y) in answers.iter().zip(&held.y) {
                        missed += (f64::from(a) - f64::from(y)).powi(2);
                        spread += (f64::from(y) - self.mean).powi(2);
                    }
                }
            }
        }
        Ok(match self.task {
            Task::Classification(_) => right as f64 / rows.max(1) as f64,
            Task::Regression if spread > 0.0 => 1.0 - missed / spread,
            Task::Regression => 0.0,
        })
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use mimir_arch::Unwatched;

    use crate::learn::collect;
    use crate::load::load;

    use super::*;

    /// The rows tried are the same as if all had been made numbers first.
    #[test]
    fn rows_are_picked_before_they_are_numbers() {
        // 5,000 rows, the last of three answers in 50 of them.
        let mut csv = String::from("a,b,y\n");
        for i in 0..5000 {
            let y = [i % 2, 2][usize::from(i % 100 == 0)];
            csv += &format!("{},{},{y}\n", i * 3, i % 7);
        }
        let src = Source {
            file: csv.into_bytes(),
            ..Source::default()
        };
        for (name, number) in [("table-auto", false), ("number-auto", true)] {
            let a = mimir_arch::lookup(name).unwrap();
            let got = Tried::pick(&src, a, number).unwrap();
            let l = load(&src, a, &Settings::default(), 1, &Unwatched).unwrap();
            let all = collect(&l.train).unwrap();
            let want = all.take(&sample(&all.y, number, l.spec.labels.len(), 2));
            assert_eq!((&got.labels, got.of), (&l.spec.labels, 5000));
            assert!(got.d == want, "{name}");
            if !number {
                assert_eq!(counts(&got.d.y, 3).last(), Some(&50));
            }
        }
    }

    #[test]
    fn many_answers_and_numbers_leave_fewer_rows_of_each() {
        // 100 answers, 1,000 rows each.
        let answers: Vec<f32> = (0..100_000).map(|i| (i % 100) as f32).collect();
        let each = |width| counts(&answers_at(&answers, width), 100);
        assert_eq!(each(1000), vec![EACH; 100]);
        let fewer = each(4096);
        assert_eq!(fewer, vec![NUMBERS / 409_600; 100]);
        assert!(fewer.iter().all(|n| (50..EACH).contains(n)));
    }

    fn answers_at(answers: &[f32], width: usize) -> Vec<f32> {
        let rows = sample(answers, false, 100, width);
        rows.into_iter().map(|i| answers[i]).collect()
    }
}
