// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! The rows of a list in order, best first: search results, candidates for a
//! job, products on a page (put-in-order).

use std::collections::HashMap;

use ferrostat::ml::Loss;
use mimir_data::gorand::{Pcg, Rand};
use mimir_data::schema::{go_lower, parse_number};
use mimir_data::text::go_quote;

use super::cells::{is_yes, numbers, table_error, yes_no};
use super::fitted::table;
use super::rows::{answer, aside, cell, made_from, only, Described, Trees};
use super::trees::SHALLOW;
use crate::error::Result;
use crate::learner::{ByCells, Cells, How, Keeps, Learned, Learner, Makes, Stage, Task, Watch};

/// What the column that says which list a row was shown in may be called:
/// the search, the session, the shortlist.
const LIST: &[&str] = &[
    "query",
    "search",
    "session",
    "request",
    "list",
    "keyword",
    "race",
    "round",
    "batch",
    "shortlist",
    "basket",
    "page_view",
    "impression",
    "opening",
    "vacancy",
    "job_id",
    "tender",
];
/// And its whole name.
const LIST_NAMED: &[&str] = &["q", "qid"];

/// The fewest lists a model learns from, and from how many some are kept
/// aside to score.
const FEWEST_LISTS: usize = 20;
const FEWEST_PARTED: usize = 50;
/// How far down a list the score looks: the first ten.
const TOP: usize = 10;

/// Whether a column's name says that it tells which list each row was in.
pub fn names_a_list(column: &str) -> bool {
    let name = go_lower(column);
    LIST.iter().any(|w| name.contains(w)) || LIST_NAMED.contains(&name.as_str())
}

/// How close the order of these scores puts the best rows first, as gain
/// says, to the best order: 1 is the best order, over the first TOP. None
/// when every row is alike, so there is nothing to order.
fn ndcg(score: &[f32], gain: &[f64]) -> Option<f64> {
    let worth = |mut rows: Vec<(f64, f64)>| -> f64 {
        rows.sort_by(|a, b| b.0.total_cmp(&a.0));
        let top = rows.iter().take(TOP).zip(2u32..);
        top.map(|((_, g), k)| g / f64::from(k).log2()).sum()
    };
    let ideal = worth(gain.iter().map(|g| (*g, *g)).collect());
    let said = worth(
        score
            .iter()
            .map(|s| f64::from(*s))
            .zip(gain.iter().copied())
            .collect(),
    );
    (ideal != 0.0).then_some(said / ideal)
}

/// The lists whose rows turned out differently: each one's rows.
struct Lists {
    of: Vec<Vec<usize>>,
    /// How much better each row turned out than the worst of its list.
    gain: Vec<f64>,
    /// How much better than its list's usual row, on a scale where a
    /// list's spread counts the same: what the trees learn.
    better: Vec<f32>,
}

impl Lists {
    /// Of rows in these lists that turned out as y says.
    fn new(lists: Vec<Vec<usize>>, y: &[f64]) -> Lists {
        let mut out = Lists {
            of: Vec::new(),
            gain: vec![0.0; y.len()],
            better: vec![0.0; y.len()],
        };
        for rows in lists {
            let ys: Vec<f64> = rows.iter().filter_map(|&i| y.get(i).copied()).collect();
            let least = ys.iter().copied().fold(f64::INFINITY, f64::min);
            let most = ys.iter().copied().fold(f64::NEG_INFINITY, f64::max);
            // One row, or rows all alike, have nothing to order.
            if least >= most {
                continue;
            }
            let n = ys.len() as f64;
            let mean = ys.iter().sum::<f64>() / n;
            let spread = (ys.iter().map(|y| (y - mean) * (y - mean)).sum::<f64>() / n).sqrt();
            for (&i, y) in rows.iter().zip(&ys) {
                if let (Some(g), Some(b)) = (out.gain.get_mut(i), out.better.get_mut(i)) {
                    *g = y - least;
                    *b = ((y - mean) / spread.max(1e-9)) as f32;
                }
            }
            out.of.push(rows);
        }
        out
    }

    fn fit(&self, d: &Described, lists: &[&Vec<usize>], w: &dyn Watch) -> Result<Trees> {
        let rows: Vec<usize> = lists.iter().copied().flatten().copied().collect();
        let data = d.data(&rows, |i| self.better.get(i).copied().unwrap_or_default());
        let loss = Loss::SquaredError;
        Trees::grow(&data, Task::Regression, &d.columns, w, SHALLOW, loss)
    }

    /// Scores a first fit on whole lists kept aside: how close its order
    /// puts the best rows first.
    fn score(&self, d: &Described, w: &dyn Watch) -> Result<f64> {
        if self.of.len() < FEWEST_PARTED {
            return Ok(0.0);
        }
        let mut shuffled: Vec<&Vec<usize>> = self.of.iter().collect();
        Rand::new(Pcg::new(89, 97)).shuffle(&mut shuffled);
        let (held, train) = aside(&shuffled, 5);
        let m = self.fit(d, train, w)?;
        let mut scores = Vec::with_capacity(held.len());
        for rows in held {
            let gain: Vec<f64> = rows
                .iter()
                .map(|&i| self.gain.get(i).copied().unwrap_or_default())
                .collect();
            scores.extend(ndcg(&m.ask(&d.take(rows))?, &gain));
        }
        Ok(scores.iter().sum::<f64>() / scores.len().max(1) as f64)
    }
}

/// The column that says which list each row was in.
fn list_column(c: &Cells, ans: usize) -> Option<usize> {
    let all = c.header.iter().enumerate();
    let mut lists = all.filter(|(j, h)| *j != ans && names_a_list(h));
    lists.next().map(|(j, _)| j)
}

/// What [`put_in_order`] makes of a table.
fn makes(c: &Cells) -> Makes {
    let at = c.find(&c.target);
    let Some((ans, list)) = at.and_then(|ans| Some((ans, list_column(c, ans)?))) else {
        return Makes::default();
    };
    made_from(c, &[ans, list], |r| {
        !cell(r, ans).is_empty() && !cell(r, list).is_empty()
    })
}

/// Whole lists, as part of one says little of its order.
fn keeps(c: &Cells) -> Keeps {
    let list = c.find(&c.target).and_then(|ans| list_column(c, ans));
    list.map_or(Keeps::Any, Keeps::Whole)
}

/// Learns to put the rows of a list in order, best first. The answer
/// column says how good each row turned out (a number, like clicks or a
/// grade, or yes and no, like bought), and another column says which list
/// it was in. Boosted trees learn each row's goodness against the others
/// of its list, so a busy search doesn't count as better than a quiet one,
/// and a new row gets a score: higher goes first.
fn put_in_order(c: &Cells, w: &dyn Watch) -> Result<Learned> {
    let ans = answer(c)?;
    let cells = c.column(ans);
    let chance = yes_no(&cells);
    if !chance && !numbers(&cells) {
        return table_error(format!("the {} column says how good each row turned out; it needs a number, like clicks or a grade, or yes and no, like bought", go_quote(&c.target)));
    }
    let Some(list) = list_column(c, ans) else {
        return table_error("no column says which list each row was in; add one named like search_id, session or shortlist, the same for every row shown together");
    };
    // The rows of each list, with how good each turned out.
    let mut place: HashMap<&str, usize> = HashMap::new();
    let mut lists: Vec<Vec<usize>> = Vec::new();
    let (mut rows, mut y) = (Vec::new(), Vec::new());
    for (i, r) in c.rows.iter().enumerate() {
        let (said, of) = (cell(r, ans), cell(r, list));
        if said.is_empty() || of.is_empty() {
            continue;
        }
        let good = if chance {
            Some(f64::from(u8::from(is_yes(said))))
        } else {
            parse_number(said)
        };
        let Some(good) = good else { continue };
        let at = *place.entry(of).or_insert(lists.len());
        if at == lists.len() {
            lists.push(Vec::new());
        }
        if let Some(l) = lists.get_mut(at) {
            l.push(rows.len());
        }
        rows.push(i);
        y.push(good);
    }
    let lists = Lists::new(lists, &y);
    if lists.of.len() < FEWEST_LISTS {
        return table_error(format!("{} lists in {} have rows that turned out differently; at least {FEWEST_LISTS} are needed to learn an order", lists.of.len(), go_quote(c.header.get(list).map_or("", String::as_str))));
    }
    let sub = only(c, &rows);
    let d = Described::by(&sub, &sub.situation(&[ans, list]));
    if d.width == 0 {
        return table_error(
            "no column describes the rows; add some, like price, rating or distance",
        );
    }
    let stage = |at| Stage {
        of: 2,
        at,
        whole: w,
    };
    let accuracy = lists.score(&d, &stage(0))?;
    let all: Vec<&Vec<usize>> = lists.of.iter().collect();
    let trees = lists.fit(&d, &all, &stage(1))?;
    Ok(Learned {
        model: trees.made,
        columns: d.columns,
        labels: vec!["order score".into()],
        accuracy,
        ..Learned::default()
    })
}

pub static PUT_IN_ORDER: Learner = Learner {
    how: How::Cells(ByCells {
        learn: put_in_order,
        makes,
        keeps,
    }),
    build: table,
    merge: None,
    holds_back: false,
};

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    #[test]
    fn scores_an_order() {
        assert_eq!(ndcg(&[3.0, 2.0, 1.0], &[2.0, 1.0, 0.0]), Some(1.0));
        assert_eq!(ndcg(&[3.0, 2.0], &[0.0, 0.0]), None);
        let worst = ndcg(&[1.0, 2.0], &[1.0, 0.0]).unwrap();
        assert!((worst - 1.0 / 3f64.log2()).abs() < 1e-12);
    }

    #[test]
    fn knows_the_column_of_the_list() {
        for name in ["Search ID", "q", "QID", "shortlist", "job_id"] {
            assert!(names_a_list(name), "{name}");
        }
        for name in ["price", "quality", "job"] {
            assert!(!names_a_list(name), "{name}");
        }
    }

    #[test]
    fn a_list_of_rows_all_alike_is_left_out() {
        let y = [1.0, 3.0, 2.0, 2.0, 5.0];
        let l = Lists::new(vec![vec![0, 1], vec![2, 3], vec![4]], &y);
        assert_eq!(l.of, [vec![0, 1]]);
        assert_eq!(l.gain, [0.0, 2.0, 0.0, 0.0, 0.0]);
        assert_eq!(l.better, [-1.0, 1.0, 0.0, 0.0, 0.0]);
    }
}
