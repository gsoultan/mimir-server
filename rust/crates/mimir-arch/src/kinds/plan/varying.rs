// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! The columns of a situation worth a tree's look.
//!
//! A column of text is a thousand numbers, most of them 0 in every row of
//! a small table. No tree can split on a number that is always the same,
//! but each costs as much to look at as any other, and a plan is learned
//! from dozens of rounds of a hundred trees.

use serde_json::Value;

use crate::error::{Error, Result};
use crate::tensors::Tensors;

/// The tensor of the columns a model's trees split on, and where its shape
/// says how many numbers it reads.
const SPLITS: &str = "Feature";
const READS: &str = "Features";

/// The columns that aren't the same in every row, at least one of them.
#[derive(Clone, Debug, PartialEq)]
pub struct Varying {
    columns: Vec<usize>,
    width: usize,
}

impl Varying {
    /// Those of rows of width numbers each, end to end.
    pub fn of(rows: &[f32], width: usize) -> Varying {
        let mut varies = vec![false; width];
        let mut rows = rows.chunks_exact(width.max(1));
        if let Some(first) = rows.next() {
            for row in rows {
                for ((v, a), b) in varies.iter_mut().zip(first).zip(row) {
                    *v |= a.to_bits() != b.to_bits();
                }
            }
        }
        if !varies.contains(&true) {
            varies.iter_mut().take(1).for_each(|v| *v = true);
        }
        let columns = varies.iter().enumerate().filter(|(_, v)| **v);
        Varying {
            columns: columns.map(|(j, _)| j).collect(),
            width,
        }
    }

    /// How many there are.
    pub fn count(&self) -> usize {
        self.columns.len()
    }

    /// Those of one row.
    pub fn pick<'a>(&'a self, row: &'a [f32]) -> impl Iterator<Item = f64> + 'a {
        let at = |j: &usize| f64::from(row.get(*j).copied().unwrap_or(0.0));
        self.columns.iter().map(at)
    }

    /// Trees that learned from these columns, with others after them, as
    /// trees that read every column.
    pub fn widen(&self, mut trees: Tensors) -> Result<Tensors> {
        let left = self.width - self.columns.len();
        let wide = |j: i64| match usize::try_from(j) {
            Ok(j) => self.columns.get(j).copied().unwrap_or(j + left) as i32,
            Err(_) => -1, // a leaf, which splits on none
        };
        let splits: Vec<i32> = trees.ints(SPLITS)?.into_iter().map(wide).collect();
        let dims = &trees.tensor(SPLITS)?.dims;
        let dims: Vec<usize> = dims.iter().map(|&d| d as usize).collect();
        trees.put_ints(SPLITS, &dims, &splits);
        let mut shape: Value = serde_json::from_str(trees.shape().unwrap_or_default())?;
        let reads = shape.get(READS).and_then(Value::as_u64);
        let (Some(reads), Some(all)) = (reads, shape.as_object_mut()) else {
            return Err(Error::Weights("trees that don't say what they read".into()));
        };
        all.insert(READS.into(), (reads + left as u64).into());
        Ok(trees.with_shape(shape.to_string()))
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    #[test]
    fn finds_what_varies() {
        let rows = [1.0, 5.0, 0.0, f32::NAN, 1.0, 6.0, 0.0, f32::NAN];
        let v = Varying::of(&rows, 4);
        assert_eq!(v.columns, [1]);
        assert_eq!(v.pick(&rows[4..]).collect::<Vec<_>>(), [6.0]);
        // There is always one, unless there are none at all.
        assert_eq!(Varying::of(&[2.0, 2.0], 1).columns, [0]);
        assert_eq!(Varying::of(&[], 3).columns, [0]);
        assert_eq!(Varying::of(&[], 0).count(), 0);
    }

    #[test]
    fn trees_read_every_column_again() {
        let mut t = Tensors::new().with_shape(r#"{"Features":3}"#);
        t.put_ints(SPLITS, &[1, 4], &[0, 1, 2, -1]);
        // The second and fourth of five vary, and one comes after them.
        let v = Varying {
            columns: vec![1, 3],
            width: 5,
        };
        let t = v.widen(t).unwrap();
        assert_eq!(t.ints(SPLITS).unwrap(), [1, 3, 5, -1]);
        assert_eq!(t.shape(), Some(r#"{"Features":6}"#));
        assert!(v.widen(Tensors::new()).is_err());
    }
}
