// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! Made-up rows of a table's rare answers, as SMOTE makes them.

use std::collections::BTreeMap;

use mimir_data::gorand::{Pcg, Rand};
use mimir_data::schema::{Column, NUMBER};
use mimir_data::table::MAX_ROWS;

use crate::examples::{part, Examples};

/// A run of a row's numbers that come from one column. `blend` says they
/// can be mixed between two rows, as a measurement can; others, like a
/// category's, are copied whole from one of them.
#[derive(Clone, Copy, Debug)]
struct Group {
    width: usize,
    blend: bool,
}

/// How many of a row's nearest rows of the same answer a made-up one may
/// be made towards, as SMOTE's k.
const NEIGHBOURS: usize = 5;

/// Bounds the rows of one answer that neighbours are looked for among, so
/// a large answer costs no more than a small one.
const POOL: usize = 500;

/// Adds made-up rows of each rare answer to train, a table's examples,
/// between real rows with that answer, until each answer has as many as
/// the most common one. A number blends between the two rows; a category,
/// yes-or-no or text, and a number that may be empty, is copied whole from
/// one of them. Rows kept aside for scoring are never used or added to.
/// std is each number's spread, so near is judged fairly across columns.
///
/// There are no more than `room` made-up rows, and never so many that there are
/// more than [`MAX_ROWS`] in all. Where that is too few, the rare answers get as
/// many rows as each other, but not as many as the most common one.
///
/// None when there is nothing to add.
pub fn balance(
    train: &Examples,
    columns: &[Column],
    std: &[f32],
    room: usize,
    seed: u64,
) -> Option<Examples> {
    let x = train.table().filter(|_| train.labelled())?;
    let groups: Vec<Group> = columns
        .iter()
        .map(|c| Group {
            width: c.width(),
            blend: c.kind == NUMBER && !c.blank,
        })
        .collect();
    let scale: Vec<f32> = std
        .iter()
        .map(|&s| if s > 0.0 { 1.0 / s } else { 1.0 })
        .collect();
    let from = Rows {
        x,
        width: train.width(),
        groups: &groups,
        scale: &scale,
    };
    let answers: Vec<(usize, usize)> = train
        .rows()
        .iter()
        .filter_map(|&i| Some((i, train.label(i)?)))
        .collect();
    let limit = MAX_ROWS.saturating_sub(train.len());
    let (x, labels) = from.balance(&answers, limit, room, seed);
    (!labels.is_empty()).then(|| train.with_made(x, labels))
}

/// How many rows are made up when every answer gets this many, of which there
/// are so many real ones each.
pub fn made_up(counts: &[usize], each: usize) -> usize {
    let more = counts.iter().map(|n| each.saturating_sub(*n));
    more.fold(0, usize::saturating_add)
}

/// The most rows that every answer can get with `room` made-up ones: as many
/// as the most common has at most.
pub fn level(counts: &[usize], room: usize) -> usize {
    let most = counts.iter().copied().max().unwrap_or(0);
    // There is room for low, and for no more than high at most.
    let (mut low, mut high) = (0, most);
    while low < high {
        let each = high - (high - low) / 2;
        if made_up(counts, each) <= room {
            low = each;
        } else {
            high = each - 1;
        }
    }
    low
}

/// A table's rows of numbers, and what each number is.
struct Rows<'a> {
    x: &'a [f32],
    width: usize,
    groups: &'a [Group],
    /// Weighs each number when judging how near rows are.
    scale: &'a [f32],
}

/// [0, 1) in steps of 2^-24.
fn float32(r: &mut Rand) -> f32 {
    let bits = (r.uint64() >> 32) & 0x00ff_ffff;
    bits as f32 / (1 << 24) as f32
}

impl Rows<'_> {
    fn row(&self, i: usize) -> &[f32] {
        part(self.x, i, self.width)
    }

    /// Whether each number can be mixed between two rows.
    fn blends(&self) -> Vec<bool> {
        let mut out: Vec<bool> = self
            .groups
            .iter()
            .flat_map(|g| std::iter::repeat_n(g.blend, g.width))
            .collect();
        out.resize(self.width, false);
        out
    }

    /// Where each run copied whole starts and ends.
    fn copied(&self) -> Vec<std::ops::Range<usize>> {
        let mut at = 0;
        let mut out = Vec::new();
        for g in self.groups {
            let to = (at + g.width).min(self.width);
            if !g.blend && g.width > 0 {
                out.push(at.min(to)..to);
            }
            at += g.width;
        }
        out
    }

    /// Makes rows of each answer that has fewer than the most common one,
    /// until it has as many, or as many as `room` rows give all of them; no
    /// more than limit in all. answers are the rows to learn from, each with
    /// its label. Gives the made-up rows' numbers and labels.
    fn balance(
        &self,
        answers: &[(usize, usize)],
        limit: usize,
        room: usize,
        seed: u64,
    ) -> (Vec<f32>, Vec<usize>) {
        let mut by_label: BTreeMap<usize, Vec<usize>> = BTreeMap::new();
        for &(i, c) in answers {
            by_label.entry(c).or_default().push(i);
        }
        let counts: Vec<usize> = by_label.values().map(Vec::len).collect();
        let most = level(&counts, room);
        let (blend, copied) = (self.blends(), self.copied());
        let mut r = Rand::new(Pcg::new(seed, 0x5307e));
        let all = made_up(&counts, most).min(limit);
        let (mut x, mut labels) = (Vec::new(), Vec::with_capacity(all));
        x.reserve_exact(all * self.width);
        for (label, mut base) in by_label {
            let need = most.saturating_sub(base.len()).min(limit - labels.len());
            if need == 0 {
                continue;
            }
            if base.len() > POOL {
                r.shuffle(&mut base);
                base.truncate(POOL);
            }
            let near = self.nearest(&base, &blend);
            for _ in 0..need {
                let k = r.int_n(base.len());
                let a = base.get(k).copied().unwrap_or_default();
                let near = near.get(k).map_or(&[][..], Vec::as_slice);
                let b = if near.is_empty() {
                    a
                } else {
                    let to = near.get(r.int_n(near.len())).copied().unwrap_or_default();
                    base.get(to).copied().unwrap_or(a)
                };
                let gap = float32(&mut r);
                let (a, b) = (self.row(a), self.row(b));
                let at = x.len();
                x.extend(a.iter().zip(b).zip(&blend).map(|((&a, &b), &blend)| {
                    if blend {
                        a + gap * (b - a)
                    } else {
                        0.0
                    }
                }));
                for g in &copied {
                    let from = if r.int_n(2) == 1 { b } else { a };
                    let to = x.get_mut(at + g.start..at + g.end).unwrap_or_default();
                    for (to, from) in to.iter_mut().zip(from.get(g.clone()).unwrap_or_default()) {
                        *to = *from;
                    }
                }
                labels.push(label);
            }
            if labels.len() >= limit {
                break;
            }
        }
        (x, labels)
    }

    /// For each of rows, the places in rows of its nearest [`NEIGHBOURS`]
    /// others, judged on the numbers that blend; with none, on all.
    fn nearest(&self, rows: &[usize], blend: &[bool]) -> Vec<Vec<usize>> {
        let mut using: Vec<(usize, f32)> = Vec::with_capacity(self.width);
        let any = blend.contains(&true);
        for (j, &blend) in blend.iter().enumerate() {
            if blend || !any {
                using.push((j, self.scale.get(j).copied().unwrap_or(1.0)));
            }
        }
        // The rows' numbers to compare, weighed, end to end.
        let mut z = Vec::with_capacity(rows.len() * using.len());
        for &i in rows {
            let row = self.row(i);
            z.extend(
                using
                    .iter()
                    .map(|&(j, _)| row.get(j).copied().unwrap_or_default()),
            );
        }
        let distance = |a: &[f32], b: &[f32]| -> f32 {
            let mut sum = 0.0;
            for ((&a, &b), &(_, w)) in a.iter().zip(b).zip(&using) {
                let v = (a - b) * w;
                sum += v * v;
            }
            sum
        };
        let k = NEIGHBOURS.min(rows.len().saturating_sub(1));
        let mut others: Vec<(f32, usize)> = Vec::with_capacity(rows.len());
        (0..rows.len())
            .map(|i| {
                others.clear();
                let a = part(&z, i, using.len());
                for j in (0..rows.len()).filter(|&j| j != i) {
                    others.push((distance(a, part(&z, j, using.len())), j));
                }
                let order =
                    |p: &(f32, usize), q: &(f32, usize)| p.0.total_cmp(&q.0).then(p.1.cmp(&q.1));
                if k > 0 && k < others.len() {
                    others.select_nth_unstable_by(k - 1, order);
                }
                others.truncate(k);
                others.sort_unstable_by(order);
                others.iter().map(|&(_, j)| j).collect()
            })
            .collect()
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;
    use crate::examples::{split, Answers, Inputs, Parting, Pool};

    fn column(kind: &str, values: &[&str]) -> Column {
        Column {
            name: kind.into(),
            kind: kind.into(),
            values: values.iter().map(|v| (*v).into()).collect(),
            ..Column::default()
        }
    }

    #[test]
    fn rare_answers_get_rows_between_real_ones() {
        // 90 rows of one answer and 10 of another: a number, and which of
        // two values a category has.
        let mut x = Vec::new();
        for i in 0..100 {
            let rare = i >= 90;
            x.push(if rare { 100.0 + i as f32 } else { i as f32 });
            x.extend(if i % 2 == 0 { [1.0, 0.0] } else { [0.0, 1.0] });
        }
        let pool = Pool {
            inputs: Inputs::Rows { x, width: 3 },
            answers: Answers::Labels((0..100).map(|i| usize::from(i >= 90)).collect()),
        };
        let how = Parting {
            batch: 16,
            ..Parting::default()
        };
        let (train, _) = split(pool, vec![3], &how).unwrap();
        let columns = [column("number", &[]), column("category", &["a", "b"])];
        let all = balance(&train, &columns, &[1.0, 1.0, 1.0], MAX_ROWS, 42).unwrap();
        assert_eq!((all.made(), all.len()), (80, 180));
        assert_eq!(all.label_counts(2), [90, 10]);
        assert_eq!(all.real_only().len(), 100);
        let mut row = Vec::new();
        for &i in all.rows().iter().skip(100) {
            row.clear();
            all.write(i, &mut row);
            assert_eq!(all.label(i), Some(1));
            assert!((190.0..=199.0).contains(&row[0]), "{row:?}");
            assert_eq!(row[1] + row[2], 1.0);
            assert!(row[1] == 0.0 || row[1] == 1.0);
        }
    }

    /// With less room than it takes to give every answer as many rows as the
    /// most common one has, the rare ones get as many as each other.
    #[test]
    fn made_up_rows_stop_where_the_room_does() {
        let counts = [50, 10, 0, 30];
        let levels = [0, 5, 10, 11, 40, 110, 111, 999].map(|room| level(&counts, room));
        assert_eq!(levels, [0, 5, 10, 10, 25, 50, 50, 50]);
        assert_eq!(made_up(&counts, 25), 15 + 25);
        assert_eq!((level(&[], 9), made_up(&[], 9)), (0, 0));

        let labels: Vec<usize> = (0..90)
            .map(|i| [0, 0, 0, 0, 0, 0, 1, 1, 2][i % 9])
            .collect();
        let pool = Pool {
            inputs: Inputs::Rows {
                x: (0..90).map(|i| i as f32).collect(),
                width: 1,
            },
            answers: Answers::Labels(labels),
        };
        let (train, _) = split(pool, vec![1], &Parting::default()).unwrap();
        assert_eq!(train.label_counts(3), [60, 20, 10]);
        let counts = |room| {
            let all = balance(&train, &[column("number", &[])], &[1.0], room, 1)?;
            let mut made = [0; 3];
            for &i in all.rows().iter().skip(90) {
                made[all.label(i).unwrap()] += 1;
            }
            Some(made)
        };
        assert_eq!(counts(0), None);
        assert_eq!(counts(8), Some([0, 0, 8]));
        assert_eq!(counts(30), Some([0, 10, 20]));
        assert_eq!(counts(31), Some([0, 10, 20]));
        assert_eq!(counts(90), Some([0, 40, 50]));
        assert_eq!(counts(MAX_ROWS), Some([0, 40, 50]));
    }

    #[test]
    fn a_table_as_balanced_as_it_gets_is_left_alone() {
        let pool = Pool {
            inputs: Inputs::Rows {
                x: (0..20).map(|i| i as f32).collect(),
                width: 1,
            },
            answers: Answers::Labels((0..20).map(|i| i % 2).collect()),
        };
        let (train, _) = split(pool, vec![1], &Parting::default()).unwrap();
        assert!(balance(&train, &[column("number", &[])], &[1.0], MAX_ROWS, 1).is_none());
    }
}
