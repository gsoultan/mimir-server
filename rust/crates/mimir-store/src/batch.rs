// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! Statements about many rows, in a few sizes.
//!
//! The text of every statement is kept for the next time it is run, and each
//! connection keeps the last 64 it ran ready, as PostgreSQL does on its side.
//! One that writes 1,000 answers takes 300 KB on each connection, and with
//! one for every number of answers there happened to be, a busy server came
//! to hold 100 MB of them within half an hour. With only a few sizes, the
//! same few come back.

use stormbreaker::aio::{AsyncCrud, AsyncExecutor};
use stormbreaker::shard::Reaches;
use stormbreaker::Model;

/// The most rows that one statement writes.
const MOST: usize = 256;

/// Writes new rows, as `insert_many_async` does, in pieces of 256, 64, 16,
/// 4 and 1. Call it in a transaction: when one piece fails, those before it
/// are written.
pub async fn insert_all<M, E>(rows: &mut [M], db: &E) -> stormbreaker::Result<()>
where
    M: Model,
    E: AsyncExecutor + Reaches<M::Shard> + ?Sized,
{
    let mut left = rows;
    while !left.is_empty() {
        let (some, rest) = left.split_at_mut(piece(left.len()));
        M::insert_many_async(some, db).await?;
        left = rest;
    }
    Ok(())
}

/// How many of the `left` rows the next statement writes.
fn piece(left: usize) -> usize {
    let mut n = MOST;
    while n > left.max(1) {
        n /= 4;
    }
    n
}

/// The same ids to look for, the last one again and again until there are
/// 4, 16, 64, 256 and so on of them. None stay none.
pub fn filled_up(mut ids: Vec<String>) -> Vec<String> {
    let mut n = 1;
    while n < ids.len() {
        n *= 4;
    }
    if let Some(last) = ids.last().cloned() {
        ids.resize(n, last);
    }
    ids
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The sizes of the pieces that `left` rows are written in.
    fn pieces(mut left: usize) -> Vec<usize> {
        let mut all = Vec::new();
        while left > 0 {
            all.push(piece(left));
            left -= piece(left);
        }
        all
    }

    #[test]
    fn rows_are_written_in_few_sizes() {
        assert!(pieces(0).is_empty());
        assert_eq!(pieces(3), [1, 1, 1]);
        assert_eq!(pieces(1000), [256, 256, 256, 64, 64, 64, 16, 16, 4, 4]);
        for n in 0..3000 {
            assert_eq!(pieces(n).iter().sum::<usize>(), n);
            assert!(pieces(n).iter().all(|p| [256, 64, 16, 4, 1].contains(p)));
        }
    }

    #[test]
    fn ids_are_looked_for_in_few_sizes() {
        let ids = |n: usize| (0..n).map(|i| i.to_string()).collect::<Vec<_>>();
        for (n, want) in [(0, 0), (1, 1), (2, 4), (4, 4), (5, 16), (1000, 1024)] {
            let filled = filled_up(ids(n));
            assert_eq!(filled.len(), want);
            assert_eq!(filled.get(..n), Some(&ids(n)[..]));
            assert!(filled.iter().skip(n).all(|id| Some(id) == ids(n).last()));
        }
    }
}
