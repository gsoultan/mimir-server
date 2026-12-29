// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! How much memory the models' arithmetic may take.
//!
//! The Go server bounds everything its tensors hold with one budget. Here
//! each engine of ferrostat counts its own memory, so the budget is shared
//! out: the runs going on tell this module what they hold, and each may
//! take what the others leave. Work that would go past it fails with
//! [`Error::MemoryBudget`](crate::Error::MemoryBudget) before it
//! allocates. Two runs that start at the same moment may be promised the
//! same bytes; the budget is then passed by what one of them takes.

use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};

static BUDGET: AtomicU64 = AtomicU64::new(0);
static HELD: AtomicUsize = AtomicUsize::new(0);

/// The least a critical level cuts the compute budget to.
const MIN_THROTTLED: u64 = 64 << 20;

/// What an engine may take when no budget is set, ferrostat's own measure
/// for a value: a damaged or hostile file may declare values of any size.
const NO_BUDGET: usize = 64 << 30;

/// Bounds the memory the models' computations may hold to bytes. 0 removes
/// the bound.
pub fn set_compute_budget(bytes: u64) {
    BUDGET.store(bytes, Ordering::Relaxed);
}

/// The bound [`set_compute_budget`] set, 0 for none. Training takes the
/// same one.
pub fn compute_budget() -> u64 {
    BUDGET.load(Ordering::Relaxed)
}

/// The compute budget for a normal budget of normal bytes: a quarter of it
/// while memory is critically short, though not under 64 MiB, so that work
/// goes on in smaller pieces rather than stopping.
pub fn compute_budget_at(critical: bool, normal: u64) -> u64 {
    if critical {
        normal.min((normal / 4).max(MIN_THROTTLED))
    } else {
        normal
    }
}

/// What one engine holds of the budget.
#[derive(Debug, Default)]
pub(crate) struct Share(usize);

impl Share {
    /// The most the engine may hold now, with what it holds already.
    pub fn limit(&self) -> usize {
        match compute_budget() {
            0 => NO_BUDGET,
            b => {
                let others = HELD.load(Ordering::Relaxed).saturating_sub(self.0);
                usize::try_from(b)
                    .unwrap_or(usize::MAX)
                    .saturating_sub(others)
            }
        }
    }

    /// Says how much the engine holds now.
    pub fn holds(&mut self, bytes: usize) {
        HELD.fetch_add(bytes, Ordering::Relaxed);
        HELD.fetch_sub(self.0, Ordering::Relaxed);
        self.0 = bytes;
    }
}

impl Drop for Share {
    fn drop(&mut self) {
        HELD.fetch_sub(self.0, Ordering::Relaxed);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn critical_memory_cuts_the_budget_to_a_quarter() {
        for (critical, normal, want) in [
            (false, 1 << 30, 1 << 30),
            (true, 1 << 30, 1 << 28),
            (true, 128 << 20, 64 << 20),
            (true, 32 << 20, 32 << 20),
        ] {
            assert_eq!(compute_budget_at(critical, normal), want);
        }
    }
}
