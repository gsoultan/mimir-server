// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! Narrowing a table of cells to the rows a run has memory for.
//!
//! How much a kind makes of a table's cells doesn't follow from how many rows
//! there are: a column of words becomes a number for each word, and a forecast
//! has a row for each day of each shop. So every kind can say what it would
//! make of a table, without making it ([`ByCells::makes`]), and which rows go
//! first ([`Keeps`]). It is asked about fewer and fewer rows until those fit,
//! and no rows are learned from that it wasn't asked about. That goes over the
//! table a few times and holds no more than its cells and a little beside them
//! for each row.

use std::cell::OnceCell;
use std::cmp::Reverse;
use std::collections::HashMap;

use mimir_arch::{Architecture, ByCells, Cells, Keeps, Makes, Sheet};
use mimir_data::gorand::{Pcg, Rand};
use mimir_data::table::{MAX_CLASSES, MIN_ROWS};

use crate::error::Result;
use crate::memory::{planned, Plan, Shares, FEW};

/// How many picks of rows are tried at most. Every one that is too large is
/// followed by one of a quarter of its rows or fewer, until one fits.
const TRIES: usize = 16;
/// The share a pick aims to take of the memory that the last one left.
const AIM: f64 = 0.97;
/// Another is tried for a twentieth more rows, and not for fewer.
const WORTH: usize = 20;

/// How the rows are picked that a run learns from when they don't all fit.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Picked {
    /// By chance, from all over the table.
    #[default]
    Any,
    /// The same, but each answer keeps its share.
    Answers,
    /// The same, but rows that belong together stay together.
    Together,
    /// The latest of them.
    Latest,
    /// Those at the top of the table.
    First,
}

/// A table's cells, and what a run of one kind makes of them.
pub struct Narrow<'a> {
    a: &'a Architecture,
    by: &'a ByCells,
    all: &'a Cells,
    /// What it makes of all rows.
    makes: Makes,
    /// Which go first when not all of them fit.
    first: OnceCell<First>,
}

/// The rows a run learns from.
pub struct Kept {
    /// None when those are all there are.
    pub rows: Option<Sheet>,
    pub plan: Plan,
}

impl<'a> Narrow<'a> {
    /// Of a run of kind a, which learns by that from all these cells.
    pub fn new(a: &'a Architecture, by: &'a ByCells, all: &'a Cells) -> Narrow<'a> {
        Narrow {
            a,
            by,
            all,
            makes: (by.makes)(all),
            first: OnceCell::new(),
        }
    }

    /// Which rows go first when not all of them fit.
    fn first(&self) -> &First {
        let first = || First::of(self.all, (self.by.keeps)(self.all));
        self.first.get_or_init(first)
    }

    /// How they are picked then.
    pub fn picked(&self) -> Picked {
        match self.first() {
            First::Shared(answers, _) if answers.is_empty() => Picked::Any,
            First::Shared(..) => Picked::Answers,
            First::Runs(runs) if runs.ordered => Picked::Latest,
            First::Runs(_) => Picked::Together,
            First::Top => Picked::First,
        }
    }

    /// How many of these rows say what is asked for: a table is said to have as
    /// many as do.
    pub fn answered(&self, rows: &Sheet) -> usize {
        let Some(target) = self.all.find(&self.all.target) else {
            return rows.len();
        };
        let says = |cell: &str| !cell.trim().is_empty();
        rows.iter().filter(|r| says(r.cell(target))).count()
    }

    /// What it takes to learn from all rows on so many CPUs.
    pub fn plan(&self, cpus: usize) -> Plan {
        Plan::of_cells(self.a, &self.all.rows, &self.makes, cpus)
    }

    /// What it takes to learn from some of them.
    fn plan_of(&self, rows: &Sheet, cpus: usize) -> Plan {
        let some = Cells {
            rows: rows.clone(),
            ..self.all.clone()
        };
        Plan::of_cells(self.a, rows, &(self.by.makes)(&some), cpus)
    }

    /// The same for ten rows as wide as these.
    fn plan_of_ten(&self, cpus: usize) -> Plan {
        let some = self.all.rows.len().min(MIN_ROWS);
        let some: Vec<usize> = (0..some).collect();
        let makes = Makes {
            rows: self.makes.rows.min(MIN_ROWS),
            beside: 0,
            ..self.makes
        };
        Plan::of_cells(self.a, &self.all.rows.only(&some), &makes, cpus)
    }

    /// About so many of the rows that go first, and what it takes to learn from
    /// them.
    fn some(&self, want: usize, cpus: usize) -> Kept {
        let rows = self.all.rows.only(&self.first().pick(want));
        let plan = self.plan_of(&rows, cpus);
        Kept {
            rows: Some(rows),
            plan,
        }
    }

    /// The rows to learn from in budget bytes, in their order; all of them when
    /// it is 0. `go_on` is asked before each try and ends it with its error.
    pub fn rows(&self, budget: i64, cpus: usize, go_on: impl Fn() -> Result<()>) -> Result<Kept> {
        let (all, plan) = (self.all.rows.len(), self.plan(cpus));
        let whole = Kept { rows: None, plan };
        if budget <= 0 || plan.least() <= budget {
            return Ok(whole);
        }
        let ten = self.plan_of_ten(cpus);
        let few = (all > FEW).then(|| self.some(FEW, cpus));
        let of_few = few.as_ref().map_or(plan, |few| few.plan);
        let budget = planned(budget, of_few, ten);
        if plan.least() <= budget {
            return Ok(whole);
        }
        let least = ten.rows.min(of_few.rows);
        let used = |plan: Plan| (plan.least() - least) as f64 / (budget - least).max(1) as f64;
        // So many rows fit, and this share of the memory is what they take; so
        // many don't.
        let (mut low, mut high) = ((MIN_ROWS, used(ten)), (all, used(plan)));
        let mut best = None;
        match few {
            Some(few) if of_few.least() <= budget => {
                low = (FEW, used(of_few));
                best = Some(few);
            }
            Some(_) => high = (FEW, used(of_few)),
            None => {}
        }
        for _ in 0..TRIES {
            go_on()?;
            let share = AIM * (1.0 - low.1) / (high.1 - low.1);
            let more = ((high.0 - low.0) as f64 * share.clamp(0.02, 0.98)) as usize;
            if best.is_some() && more < low.0 / WORTH {
                break;
            }
            let mut want = low.0 + more;
            if best.is_none() && high.0 < all {
                // Fewer rows took hardly less: it only samples them, say.
                want = want.min(high.0 / 4);
            }
            if want <= low.0 || want >= high.0 {
                break;
            }
            let some = self.some(want, cpus);
            if some.plan.least() <= budget {
                low = (want, used(some.plan));
                best = Some(some);
            } else {
                high = (want, used(some.plan));
            }
        }
        Ok(best.unwrap_or_else(|| self.some(MIN_ROWS, cpus)))
    }
}

/// Which rows of a table are kept first.
enum First {
    /// Any, but each of these answers, one for each row, keeps its share.
    Shared(Vec<i32>, usize),
    Runs(Runs),
    /// Those at the top.
    Top,
}

/// A table's rows in the order they are kept, and where each run of them ends
/// that is kept as a whole or not at all.
struct Runs {
    rows: Vec<usize>,
    ends: Vec<usize>,
    /// The first run that doesn't fit is the last that is looked at.
    ordered: bool,
}

impl First {
    fn of(c: &Cells, keeps: Keeps) -> First {
        let all = c.rows.len();
        match keeps {
            Keeps::Any => First::Shared(Vec::new(), all),
            Keeps::Shares(column) => {
                let (said, different) = numbered(c, column);
                let some = different <= MAX_CLASSES;
                First::Shared(if some { said } else { Vec::new() }, all)
            }
            Keeps::Whole(column) => {
                let (said, different) = numbered(c, column);
                let seed = Pcg::new(0x6d_656d, all as u64);
                let mut place = vec![0; different];
                for (at, of) in Rand::new(seed).perm(different).into_iter().enumerate() {
                    if let Some(place) = place.get_mut(of) {
                        *place = at;
                    }
                }
                let of = |n: &i32| usize::try_from(*n).ok().and_then(|n| place.get(n).copied());
                let nothing = c.rows.iter().map(|r| r.cell(column).is_empty());
                let place = said.iter().zip(nothing).map(|(n, nothing)| {
                    let place = of(n).filter(|_| !nothing);
                    place.unwrap_or(different)
                });
                let place: Vec<usize> = place.collect();
                let mut runs = Runs::by(&place, false);
                if place.contains(&different) {
                    // Rows that don't say what they belong to come last, and
                    // are no run of their own.
                    runs.ends.pop();
                }
                First::Runs(runs)
            }
            Keeps::Latest(of) => {
                let of: Vec<Reverse<i64>> = of.into_iter().map(Reverse).collect();
                First::Runs(Runs::by(&of, true))
            }
            Keeps::First => First::Top,
        }
    }

    /// About `want` rows, lowest first.
    fn pick(&self, want: usize) -> Vec<usize> {
        match self {
            First::Shared(answers, rows) => Shares::of(answers, *rows).pick(want),
            First::Runs(runs) => runs.pick(want),
            First::Top => (0..want).collect(),
        }
    }
}

/// A number for what each row says in a column, the same for the same, and how
/// many different ones there are.
fn numbered(c: &Cells, column: usize) -> (Vec<i32>, usize) {
    let mut seen: HashMap<&str, i32> = HashMap::new();
    let said = c.rows.iter().map(|r| {
        let next = i32::try_from(seen.len()).unwrap_or(i32::MAX);
        *seen.entry(r.cell(column)).or_insert(next)
    });
    (said.collect(), seen.len())
}

impl Runs {
    /// Rows with the same key are a run, and the lowest is kept first.
    fn by<K: Ord>(key: &[K], ordered: bool) -> Runs {
        let mut rows: Vec<usize> = (0..key.len()).collect();
        rows.sort_by_key(|&i| key.get(i));
        let same = |a: &usize, b: &usize| key.get(*a) == key.get(*b);
        let ends = rows.chunk_by(same).scan(0, |end, run| {
            *end += run.len();
            Some(*end)
        });
        Runs {
            ends: ends.collect(),
            rows,
            ordered,
        }
    }

    fn pick(&self, want: usize) -> Vec<usize> {
        let mut some = Vec::new();
        let mut from = 0;
        for &end in &self.ends {
            let run = self.rows.get(from..end).unwrap_or_default();
            from = end;
            if some.len() + run.len() <= want {
                some.extend_from_slice(run);
            } else if self.ordered {
                break;
            }
        }
        if some.is_empty() {
            // Each run alone is too long: a part of the first is better than
            // nothing.
            some.extend(self.rows.iter().take(want));
        }
        some.sort_unstable();
        some
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    fn cells(rows: &[&str]) -> Cells {
        Cells {
            header: vec!["what".into()],
            rows: rows.iter().map(|v| [v]).collect(),
            ..Cells::default()
        }
    }

    #[test]
    fn rows_that_belong_together_are_kept_together() {
        let c = cells(&["a", "b", "", "a", "c", "b", "b", ""]);
        let first = First::of(&c, Keeps::Whole(0));
        for want in 1..=8 {
            let rows = first.pick(want);
            assert!(!rows.is_empty() && rows.len() <= want && rows.is_sorted());
            for (of, all) in [("a", 2), ("b", 3), ("c", 1)] {
                let some = rows
                    .iter()
                    .filter(|&&i| c.rows.get(i).unwrap().cell(0) == of);
                let some = some.count();
                assert!(
                    some == 0 || some == all || rows.len() == want,
                    "{of} of {rows:?}"
                );
            }
            assert!(!rows.contains(&2) && !rows.contains(&7), "{rows:?}");
        }
        // Rows that say nothing are kept when there are no others.
        let c = cells(&["", "", ""]);
        assert_eq!(First::of(&c, Keeps::Whole(0)).pick(2), [0, 1]);
    }

    #[test]
    fn the_latest_go_first() {
        let c = cells(&["x"; 6]);
        let first = First::of(&c, Keeps::Latest(vec![3, 9, 9, 1, 3, 7]));
        let picks: Vec<Vec<usize>> = (1..=6).map(|want| first.pick(want)).collect();
        assert_eq!(
            picks,
            [
                vec![1],
                vec![1, 2],
                vec![1, 2, 5],
                vec![1, 2, 5],
                vec![0, 1, 2, 4, 5],
                vec![0, 1, 2, 3, 4, 5],
            ]
        );
    }

    #[test]
    fn answers_keep_their_shares() {
        let rows: Vec<&str> = (0..100)
            .map(|i| if i % 10 == 3 { "yes" } else { "no" })
            .collect();
        let c = cells(&rows);
        let some = First::of(&c, Keeps::Shares(0)).pick(20);
        let yes = some.iter().filter(|&&i| i % 10 == 3).count();
        assert_eq!((some.len(), yes), (20, 2));
        assert_eq!(some, Shares::of(&numbered(&c, 0).0, 100).pick(20));

        // Too many different ones to share between are no answers.
        let rows: Vec<String> = (0..1200).map(|i| i.to_string()).collect();
        let rows: Vec<&str> = rows.iter().map(String::as_str).collect();
        assert_eq!(
            First::of(&cells(&rows), Keeps::Shares(0)).pick(20).len(),
            20
        );
        assert_eq!(First::of(&c, Keeps::Any).pick(30).len(), 30);
        assert_eq!(First::of(&c, Keeps::First).pick(3), [0, 1, 2]);
    }
}
