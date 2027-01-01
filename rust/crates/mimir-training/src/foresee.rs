// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! What a run would take in each place it could go, and how much of its table
//! it would learn from there, told before the run is made.
//!
//! It goes by what the run itself goes by ([`crate::memory`] and
//! [`crate::narrow`]). Most kinds make as many numbers of every row, so what is
//! known of a table says enough ([`by_record`]), but for how many rows would be
//! made up beside them ([`made_up_beside`]). Others make what the cells say: for
//! those the table is read ([`by_reading`]).

use mimir_arch::registry::output;
use mimir_arch::{Architecture, ByCells, How, Learner};

use crate::cells::cells_of;
use crate::error::Result;
use crate::group::splittable;
use crate::load::Source;
use crate::memory::{fit, learns_every_row, wanted, Plan, Shares, Size};
use crate::narrow::{Narrow, Picked};
use crate::room;
use crate::settings::Settings;
use crate::task::{go_on, Follow};

/// A place where a run could go.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Place {
    /// The memory a run may use there, in bytes.
    pub budget: i64,
    pub cpus: usize,
}

/// What a run would do in a place.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Foreseen {
    /// About the most memory it takes or, when not all of its rows fit, what it
    /// would have to have for them all.
    pub need: i64,
    /// How many rows it learns from, when not from all.
    pub keep: Option<usize>,
    /// How those are picked.
    pub picked: Picked,
    /// How many made-up rows it would learn from beside them if there were
    /// memory for as many as it likes, and how many there is memory for (see
    /// [`Settings::balance`]).
    pub wanted: usize,
    pub made: usize,
}

/// A table as it is known without reading it.
#[derive(Clone, Copy, Debug)]
pub struct Known {
    pub rows: usize,
    pub size: Size,
    /// How many rows would be made up beside all of its own (see
    /// [`made_up_beside`]).
    pub wanted: usize,
}

/// Whether what a run of kind a takes can be told before, and what it has no
/// memory for left out: of the kinds that learn from a table's rows.
pub fn tells(a: &Architecture) -> bool {
    let elsewhere = [output::WRITTEN, output::BOXES, output::OUTLINE];
    !a.teach && !a.from_folders && !elsewhere.contains(&a.answers.as_str())
}

/// How a kind learns from a table's cells, when it doesn't from the numbers that
/// its columns make.
fn by_cells(a: &Architecture) -> Option<&'static ByCells> {
    match Learner::of(&a.name).map(|l| &l.how) {
        Some(How::Cells(by)) => Some(by),
        _ => None,
    }
}

/// Whether a kind learns from a table's cells rather than from the numbers that
/// its columns make.
pub fn reads_cells(a: &Architecture) -> bool {
    by_cells(a).is_some()
}

/// Whether a run with these settings makes up rows of the rarer answers.
pub fn makes_up(a: &Architecture, s: &Settings) -> bool {
    s.balance && a.answers != output::NUMBER && !reads_cells(a)
}

/// How many rows a run with these settings would make up beside all of a
/// table's own. The table is read for it: that follows from how many rows each
/// answer has.
pub fn made_up_beside(src: &Source, a: &Architecture, s: &Settings) -> Result<usize> {
    if !makes_up(a, s) {
        return Ok(0);
    }
    let t = src.table_of_numbers()?;
    Ok(wanted(&Shares::of(&t.y, t.rows), a, s))
}

/// What a run of kind a with settings s does in a place with a table, when it
/// learns from the numbers that the table's columns make.
pub fn by_record(a: &Architecture, s: &Settings, known: &Known, place: &Place) -> Foreseen {
    let Known { rows, wanted, .. } = *known;
    let size = Size {
        every: learns_every_row(s),
        cpus: place.cpus,
        ..known.size
    };
    let fit = fit(a, rows, size, place.budget, wanted);
    // Fewer rows need fewer others to be as many of each answer.
    let of_those = (wanted as f64 * (fit.rows as f64 / rows.max(1) as f64)) as usize;
    let short = fit.rows < rows || fit.made < of_those;
    Foreseen {
        need: need(Plan::of(a, size.counting(rows, wanted), size), short, place),
        keep: (fit.rows < rows).then_some(fit.rows),
        picked: if a.answers == output::NUMBER {
            Picked::Any
        } else {
            Picked::Answers
        },
        wanted: of_those,
        made: of_those.min(fit.made),
    }
}

/// The fewest workers, 2 to `most`, that together learn from all the rows when
/// such a run is split between them and each is like this place. None when it
/// can't be split, or that many would not be enough.
pub fn split_to_fit(
    a: &Architecture,
    s: &Settings,
    known: &Known,
    place: &Place,
    most: usize,
) -> Option<usize> {
    if !splittable(a) || known.rows == 0 {
        return None;
    }
    let fits = |&members: &usize| {
        let size = Size {
            every: learns_every_row(s),
            cpus: place.cpus,
            members,
            ..known.size
        };
        let fit = fit(a, known.rows, size, place.budget, known.wanted);
        fit.rows == known.rows
    };
    (2..=most).find(fits)
}

/// The least memory a run of kind a has to have when it learns from a file of
/// photos or sounds of so many bytes, with so many labels. None when it learns
/// however little there is, and for kinds that learn from tables or texts.
pub fn least(a: &Architecture, labels: usize, file: i64) -> Option<i64> {
    room::least(a, labels, file)
}

/// What a run of a kind that learns from a table's cells does in each place.
/// The table is read for it, which `follow` may stop. Nothing for other kinds.
pub fn by_reading(
    src: &Source,
    a: &Architecture,
    s: &Settings,
    places: &[Place],
    follow: &dyn Follow,
) -> Result<Vec<Foreseen>> {
    let Some(by) = by_cells(a) else {
        return Ok(Vec::new());
    };
    let cells = cells_of(src, s)?;
    go_on(follow)?;
    let narrow = Narrow::new(a, by, &cells);
    let of = |place| of_cells(&narrow, place, follow);
    places.iter().map(of).collect()
}

/// What a run that learns from a table's cells does with them.
fn of_cells(narrow: &Narrow<'_>, place: &Place, follow: &dyn Follow) -> Result<Foreseen> {
    let kept = narrow.rows(place.budget, place.cpus, || go_on(follow))?;
    let keep = kept.rows.map(|rows| rows.len());
    Ok(Foreseen {
        need: need(narrow.plan(place.cpus), keep.is_some(), place),
        keep,
        picked: keep.map_or(Picked::Any, |_| narrow.picked()),
        ..Foreseen::default()
    })
}

/// What a run with this plan for all of its rows takes: the least it would have
/// to have when not all of them fit, or else no more than there is.
fn need(all: Plan, short: bool, place: &Place) -> i64 {
    if short {
        all.least()
    } else {
        all.most().min(place.budget)
    }
}
