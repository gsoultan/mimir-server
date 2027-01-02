// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! What a run would do with its table in the places it could go, for whoever is
//! about to make one: over [`mimir_training::foresee`], which has to read the
//! table for some. What was read is kept for a while.

use kakarot::Result;
use mimir_arch::Architecture;
use mimir_store as tables;
use mimir_training::foresee::{self, Foreseen, Known, Place};
use mimir_training::memory::Size;
use mimir_training::{Error, Follow, Settings, Source};

use super::advise::{Leaves, Wanted};
use super::calls::Training;
use super::datasets::dataset_of;
use super::memo::{Memo, RowsOf};
use super::setting::MAX_GROUP_WORKERS;
use crate::datasets::archs::TABLE;
use crate::predict::places::Places;

/// How many times the size of a table's file reading it takes: its text, its
/// cells, and what is counted of them.
const READING: i64 = 4;

/// What a table was read for.
#[derive(Clone, PartialEq, Eq, Hash)]
struct Asked {
    rows: RowsOf,
    kind: String,
    also: String,
    /// What is kept aside for scoring, as the bits of its share, and whether
    /// that is learned from in the end.
    aside: (u64, bool),
    places: Vec<Place>,
}

/// What reading a table told of a run.
#[derive(Clone)]
enum Told {
    /// How many rows it would make up beside all of the table's own.
    MadeUp(usize),
    /// What it does in each of the places.
    Cells(Vec<Foreseen>),
}

/// What was told of tables lately: nothing of those that such a run can't learn
/// from.
pub struct Foresight {
    known: Memo<Asked, Option<Told>>,
    /// One table is read at a time.
    reading: Places,
}

impl Default for Foresight {
    fn default() -> Foresight {
        Foresight {
            known: Memo::default(),
            reading: Places::new(1),
        }
    }
}

/// A run that may be made, and what is known before of what it does.
pub(super) struct Ahead<'a> {
    a: &'a Architecture,
    s: Settings,
    known: Known,
    /// What it does in each place, when it took reading the table to tell.
    read: Vec<(Place, Foreseen)>,
}

impl Ahead<'_> {
    /// What it would do in one of the places it was asked about. None when that
    /// can't be told, as where it isn't known how much memory there is.
    pub fn at(&self, place: &Place) -> Option<Foreseen> {
        if place.budget <= 0 {
            return None;
        }
        if foresee::reads_cells(self.a) {
            let read = self.read.iter().find(|(of, _)| of == place);
            return read.map(|(_, foreseen)| *foreseen);
        }
        Some(foresee::by_record(self.a, &self.s, &self.known, place))
    }

    /// The fewest workers that learn from every row when the run is split between
    /// them and each is like this place.
    pub fn split_to_fit(&self, place: &Place) -> Option<usize> {
        foresee::split_to_fit(self.a, &self.s, &self.known, place, MAX_GROUP_WORKERS)
    }

    /// The memory a run of another kind takes there that gives the same answers
    /// and learns from every row. None when it doesn't, or that isn't known.
    pub fn instead(&self, other: &Architecture, place: &Place) -> Option<i64> {
        let same = other.name != self.a.name && other.answers == self.a.answers;
        let by_record = |a| foresee::tells(a) && !foresee::reads_cells(a);
        if !same || !by_record(self.a) || !by_record(other) {
            return None;
        }
        let foreseen = foresee::by_record(other, &self.s, &self.known, place);
        foreseen.keep.is_none().then_some(foreseen.need)
    }
}

/// Reads what a run with these settings does, or makes up.
fn read(
    src: &Source,
    a: &Architecture,
    s: &Settings,
    places: &[Place],
    follow: &dyn Follow,
) -> mimir_training::Result<Option<Told>> {
    let told = if foresee::reads_cells(a) {
        foresee::by_reading(src, a, s, places, follow).map(Told::Cells)
    } else {
        foresee::made_up_beside(src, a, s).map(Told::MadeUp)
    };
    match told {
        // A run can't learn from it either, and says why.
        Err(Error::Table(_)) => Ok(None),
        told => told.map(Some),
    }
}

impl Training {
    /// What is known of a run of kind a on d before it is made, for the places it
    /// could go. None when nothing is: of a kind that doesn't learn from a
    /// table's rows, or a table it would have to read and can't.
    pub(super) async fn ahead<'a>(
        &self,
        d: &tables::Dataset,
        a: &'a Architecture,
        s: Settings,
        places: &[Place],
    ) -> Result<Option<Ahead<'a>>> {
        let rows = usize::try_from(d.rows).unwrap_or(0);
        if d.kind != TABLE || rows == 0 || !foresee::tells(a) {
            return Ok(None);
        }
        let columns = dataset_of(d.clone()).columns;
        let mut ahead = Ahead {
            known: Known {
                rows,
                size: Size::of(a, &columns, d.features.len(), d.labels.len()),
                wanted: 0,
            },
            a,
            s,
            read: Vec::new(),
        };
        let cells = foresee::reads_cells(a);
        let mut known: Vec<Place> = Vec::new();
        for place in places.iter().filter(|place| cells && place.budget > 0) {
            if !known.contains(place) {
                known.push(*place);
            }
        }
        if !known.is_empty() || foresee::makes_up(a, &ahead.s) {
            match self.told(d, a, &ahead.s, known.clone()).await? {
                None => return Ok(None),
                Some(Told::MadeUp(wanted)) => ahead.known.wanted = wanted,
                Some(Told::Cells(of)) => ahead.read = known.into_iter().zip(of).collect(),
            }
        }
        Ok(Some(ahead))
    }

    /// What reading d tells of a run on it: read for that now, unless it was
    /// lately. None when there is no memory for that.
    async fn told(
        &self,
        d: &tables::Dataset,
        a: &Architecture,
        s: &Settings,
        places: Vec<Place>,
    ) -> Result<Option<Told>> {
        let foresight = self.shared.teacher.foresight();
        let asked = Asked {
            rows: RowsOf::now(d),
            kind: a.name.clone(),
            also: s.also.clone(),
            aside: (s.hold_out.to_bits(), s.learn_all),
            places: places.clone(),
        };
        if let Some(told) = foresight.known.get(&asked) {
            return Ok(told);
        }
        let turn = foresight.reading.take().await;
        // Whoever came before may have asked the same.
        if let Some(told) = foresight.known.get(&asked) {
            return Ok(told);
        }
        let takes = d.size_bytes.max(0).saturating_mul(READING);
        if !self.shared.teacher.memory().admit(takes) {
            return Ok(None);
        }
        let wanted = Wanted::default();
        let _leaves = Leaves(wanted.clone());
        let (a, s) = (a.clone(), s.clone());
        let told = self.with_rows(d, move |src| {
            // To the end, also when the caller has left.
            let _turn = turn;
            read(src, &a, &s, &places, &wanted)
        });
        let told = told.await?;
        foresight.known.keep(asked, told.clone());
        Ok(told)
    }
}
