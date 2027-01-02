// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! How much memory a run takes, and narrowing a table to what fits.
//!
//! What a run holds follows from how many rows it learns from, how many
//! numbers each becomes and how many answers there are, by factors that were
//! measured for every kind ([`MEASURED`]). Only how large a model grows can't
//! be told before: rows that say little about their answers grow trees a
//! hundred times as large as clean ones. So a run plans to have enough memory
//! for a good model, and tells it how much there is ([`Plan::room`]), which
//! trees then keep to.

use std::collections::HashMap;

use mimir_arch::kinds::few;
use mimir_arch::kinds::straight::{alike_take, SVM_ROWS};
use mimir_arch::kinds::trees::{
    boosted_least, boosted_take, forest_take, grown_less, Folded, MOST_TREES,
};
use mimir_arch::registry::output;
use mimir_arch::{Architecture, Makes, Sheet};
use mimir_data::gorand::{Pcg, Rand};
use mimir_data::schema::Column;
use mimir_data::table::{Table, MAX_ROWS, MIN_ROWS};
use mimir_os::cpus;

use crate::balance::made_up;
use crate::examples::part;
use crate::settings::Settings;

/// What a run takes before its table: the model's code, its scores and
/// the server around it.
pub(crate) const BASE: i64 = 256 << 20;

/// The share of the server's memory a run here may plan to use; the rest
/// is left for the server and anything else it does.
pub const BUDGET_SHARE: f64 = 0.8;

/// What runs on a machine plan with when it may use `limit` bytes of memory: no
/// less than it takes to learn from a small table, for that is learned from
/// however little there is. 0 when that isn't known.
pub fn planned_limit(limit: i64) -> i64 {
    if limit <= 0 {
        return 0;
    }
    limit.max(((BASE + LEAST_ROOM) as f64 / BUDGET_SHARE).ceil() as i64)
}

/// What one run there may use of it, in bytes.
pub fn budget_of(limit: i64) -> i64 {
    (planned_limit(limit) as f64 * BUDGET_SHARE) as i64
}

const MB: f64 = (1 << 20) as f64;

/// The most memory a run plans to have for a forest: a table is narrowed to
/// leave it this. Trees that would grow larger make do with it, and take more
/// when there is more.
const FOREST: usize = 128 << 20;

/// The same for what a kernel machine keeps of how alike every two of its rows
/// are: with less it works more of it out again.
const ALIKE: usize = 16 << 20;

/// What a model may take however little memory there is, and what a table may.
pub(crate) const LEAST_ROOM: i64 = 32 << 20;

/// So many rows are learned from however little memory there is (see
/// [`planned`]).
pub(crate) const FEW: usize = 2000;

/// Of every hundred rows twenty are usually kept aside to score on, and trees
/// hold back one in ten of the others to see when to stop.
const ASIDE: usize = 20;
const LEARNED: f64 = 0.8;
const GROWN: f64 = 0.72;

/// The most ferrostat keeps of the sums that a boosted tree is split by, and of
/// those that the lines in its leaves are found from.
const SUMS: f64 = 64.0 * MB;
const LINES: f64 = 24.0 * MB;

/// What a kernel machine takes for each number of the rows that it compares
/// every two of.
const COMPARED: f64 = 25.0;

/// What a worker that shares a run holds of each row that it doesn't learn
/// from: every number of it, and its answer, its ticket and its places.
const SHARED_NUMBER: f64 = 4.0;
const SHARED_ROW: f64 = 40.0;

/// What a run of a kind holds at most while it learns and is scored, in bytes
/// unless said otherwise. A kind that isn't said to take something takes none.
#[derive(Clone, Copy)]
struct Takes {
    /// How many times what boosting takes for as many rows and numbers (see
    /// [`boosting`]).
    boosting: f64,
    /// How many times what trees take that grow from all of the rows, and from the
    /// numbers that it holds itself (see [`growing`]).
    growing: f64,
    /// For each row of the table.
    row: f64,
    /// For each number that the rows become.
    number: f64,
    /// For every two of the numbers that one row becomes.
    pair: f64,
    /// For each of these numbers' rows, for every answer there is.
    answer: f64,
    /// For each of what it holds beside the numbers (see [`Makes::beside`]).
    beside: f64,
    /// The most rows it learns from of which it compares every two, as a kernel
    /// machine does: as many as there are, or [`SVM_ROWS`] of them.
    compares: usize,
    /// It finds straight lines (see [`lines`]).
    lines: bool,
    /// Whatever the table is, in megabytes: the small models too.
    always: f64,
    model: Model,
}

/// What a kind's models are made of, when that may grow large.
#[derive(Clone, Copy)]
enum Model {
    Small,
    Boosted(Boosted),
    Forest,
}

/// Boosted trees.
#[derive(Clone, Copy)]
struct Boosted {
    /// The most rounds they grow for, and how many such models it holds at once.
    rounds: usize,
    models: usize,
    /// How much it still holds for each number when they have grown, which is
    /// when its rows aren't needed any more but by what comes after.
    held: f64,
}

const NOTHING: Takes = Takes {
    boosting: 0.0,
    growing: 0.0,
    row: 0.0,
    number: 0.0,
    pair: 0.0,
    answer: 0.0,
    beside: 0.0,
    compares: 0,
    lines: false,
    always: 4.0,
    model: Model::Small,
};

/// The kinds of a table's cells that grow boosted trees of their own on what
/// they make of it.
const fn trees(times: f64) -> Takes {
    Takes {
        boosting: times,
        number: 8.0,
        always: 32.0,
        ..NOTHING
    }
}

/// What the kinds take, measured on tables of 3,000 to 180,000 rows of 4 to 900
/// numbers and rounded up; `tests/cells_memory.rs` holds them to it. Networks,
/// which read a batch at a time, aren't here.
const MEASURED: &[(&[&str], Takes)] = &[
    // The kinds that learn from a table's numbers.
    (
        &[
            "table-boost",
            "number-boost",
            "table-xgboost",
            "number-xgboost",
            "number-counts",
            "table-either",
            "number-either",
        ],
        Takes {
            boosting: 1.05,
            number: 4.0,
            model: Model::Boosted(Boosted {
                rounds: MOST_TREES,
                models: 1,
                held: 10.4,
            }),
            ..NOTHING
        },
    ),
    (
        &["table-forest", "number-forest"],
        Takes {
            row: 100.0,
            number: 24.0,
            model: Model::Forest,
            ..NOTHING
        },
    ),
    (
        &["table-auto", "number-auto"],
        Takes {
            boosting: 1.0,
            number: 16.0,
            compares: SVM_ROWS,
            model: Model::Forest,
            ..NOTHING
        },
    ),
    (
        &["table-linear", "number-linear"],
        Takes {
            row: 200.0,
            number: 18.0,
            answer: 9.0,
            lines: true,
            ..NOTHING
        },
    ),
    (
        &["table-svm", "number-svm"],
        Takes {
            row: 100.0,
            number: 18.0,
            compares: MAX_ROWS,
            ..NOTHING
        },
    ),
    (
        &["table-knn", "number-knn"],
        Takes {
            row: 200.0,
            number: 33.0,
            ..NOTHING
        },
    ),
    (
        &["table-bayes"],
        Takes {
            row: 250.0,
            number: 13.5,
            ..NOTHING
        },
    ),
    // Those that learn from its cells.
    (&["plan-ahead", "who-to-target"], trees(0.6)),
    (&["time-to-event"], trees(0.9)),
    (
        &["best-action", "number-range", "rating-scale"],
        trees(1.05),
    ),
    (
        &["discount-response", "multi-label", "several-numbers"],
        trees(1.15),
    ),
    (&["put-in-order"], trees(1.25)),
    (
        &["few-answers"],
        Takes {
            beside: 25.0,
            always: 16.0,
            model: Model::Boosted(Boosted {
                rounds: few::TREES,
                models: 2,
                held: 8.0,
            }),
            ..trees(1.15)
        },
    ),
    (
        &["find-groups"],
        Takes {
            row: 160.0,
            number: 24.0,
            ..NOTHING
        },
    ),
    (
        &["odd-one"],
        Takes {
            row: 240.0,
            number: 12.0,
            ..NOTHING
        },
    ),
    (
        &["odd-one-local"],
        Takes {
            row: 50.0,
            number: 20.0,
            ..NOTHING
        },
    ),
    (
        &["look-alike"],
        Takes {
            row: 45.0,
            number: 11.5,
            ..NOTHING
        },
    ),
    (
        &["find-duplicates"],
        Takes {
            number: 11.0,
            ..NOTHING
        },
    ),
    (
        &["map-rows"],
        Takes {
            row: 200.0,
            number: 5.0,
            pair: 16.0,
            beside: 8.0,
            ..NOTHING
        },
    ),
    (
        &["text-topics"],
        Takes {
            number: 25.0,
            beside: 0.5,
            always: 16.0,
            ..NOTHING
        },
    ),
    (
        &["pull-details"],
        Takes {
            beside: 16.0,
            ..NOTHING
        },
    ),
    (
        &["forecast"],
        Takes {
            growing: 1.05,
            row: 100.0,
            number: 9.0,
            beside: 4.0,
            ..NOTHING
        },
    ),
    (
        &["unusual-days"],
        Takes {
            row: 60.0,
            beside: 16.0,
            ..NOTHING
        },
    ),
    (
        &["goes-together"],
        Takes {
            row: 110.0,
            number: 16.0,
            beside: 100.0,
            ..NOTHING
        },
    ),
    (
        &["recommend"],
        Takes {
            row: 170.0,
            number: 16.0,
            ..NOTHING
        },
    ),
    (
        &["recommend-nearby"],
        Takes {
            row: 60.0,
            number: 8.0,
            ..NOTHING
        },
    ),
];

/// What a run of kind a takes.
fn takes(a: &Architecture) -> Takes {
    let measured = MEASURED.iter().find(|(names, _)| {
        let mut names = names.iter();
        names.any(|name| *name == a.name)
    });
    let number = if a.learned { 16.0 } else { 10.0 };
    measured.map_or(Takes { number, ..NOTHING }, |(_, takes)| *takes)
}

/// How many bytes boosted trees take that learn from these numbers, but for
/// themselves and the numbers that the kind itself holds.
///
/// The trees' rows and those held back are taken out of the ones learned from,
/// which are 4 bytes a number each. ferrostat has them as 8, and as 8 more where
/// it reads all values of a category as one, and two bytes for what each one
/// comes down to, four where trees see it. The rest is what [`growing`] takes.
fn boosting(made: &Makes, answers: usize, cpus: usize) -> f64 {
    let (rows, width, seen) = numbers(made);
    let whole = whole(made);
    let of_rows = (LEARNED * (16.0 + whole) + GROWN * 2.0) * width + GROWN * 2.0 * seen;
    rows * (100.0 + of_rows) + growing(made, GROWN * rows, answers, cpus)
}

/// How many rows these are, of how many numbers each, and how many of those
/// trees see as they are.
fn numbers(made: &Makes) -> (f64, f64, f64) {
    let seen = made.width.saturating_sub(made.folded.numbers).max(1);
    (made.rows as f64, made.width.max(1) as f64, seen as f64)
}

/// How many bytes more a number takes where some are read as one.
fn whole(made: &Makes) -> f64 {
    if made.folded.numbers > 0 {
        8.0
    } else {
        0.0
    }
}

/// How many bytes boosted trees take beside their rows while they grow from so
/// many of these.
///
/// Before they grow ferrostat tries which shape does best: on up to 20,000 of the
/// rows, and the best two on up to 60,000, each shape on a half of them and as
/// many at once as there are CPUs. And each tree needs sums over the rows, and a
/// score of each row for every answer when those are more than two.
fn growing(made: &Makes, grown: f64, answers: usize, cpus: usize) -> f64 {
    let (rows, width, seen) = numbers(made);
    // Trees are split by sums that they hold for as long as they grow, and lines
    // are found from others, which are gone by then. All trees that grow at the
    // same time may find theirs at once; of many numbers about two do.
    let splits = (seen * MB / 16.0).min(SUMS);
    let sums = |rows: f64, at_once: f64| {
        let parts = (rows / 256.0).ceil().clamp(1.0, 64.0);
        let all = at_once * (8192.0 * width * parts).min(LINES).max(splits);
        let some = at_once.min(2.0);
        all.max(some * (9500.0 * width).max(splits) + (at_once - some) * splits)
    };
    let scores = if answers > 2 { answers as f64 } else { 0.4 } * 25.0;
    let tried = |most: f64, at_once: f64| {
        let half = grown.min(most) / 2.0;
        let each = (whole(made) + 2.0) * width + 2.0 * seen + 16.0 + scores;
        half * (16.0 * width + at_once * each) + sums(half, at_once)
    };
    let at_once = cpus.clamp(1, 8) as f64;
    let tried = tried(20_000.0, at_once).max(tried(60_000.0, at_once.min(2.0)));
    let mut all = sums(grown, 1.0);
    if answers > 2 {
        all = all.max((seen * answers as f64 * MB / 8.0).min(SUMS));
    }
    tried.max(rows * scores + all)
}

/// How many bytes finding the best lines takes beside the rows: ferrostat solves
/// for all of their numbers together, from how every two of them go together,
/// which it adds up in parts of 16 MB in all. Where there are answers to pick
/// from it walks to more than a thousand numbers, which takes next to nothing.
fn lines(width: usize, answers: usize) -> f64 {
    let each = (width + 1) as f64;
    let numbers = if answers > 2 {
        each * answers as f64
    } else {
        each
    };
    if answers > 0 && numbers > 1000.0 {
        return 0.0;
    }
    let pairs = 8.0 * numbers * numbers;
    2.0 * pairs + (64.0 * pairs).min(16.0 * MB)
}

impl Takes {
    /// How many bytes a run holds that learns from so many rows of a table, of
    /// which it makes this, but for its model: while it learns, and when that is
    /// made into a file.
    fn table(&self, rows: usize, made: &Makes, answers: usize, cpus: usize) -> (i64, i64) {
        if rows == 0 {
            return (0, 0);
        }
        let each = |takes: f64, of: usize| if takes > 0.0 { takes * of as f64 } else { 0.0 };
        let mut bytes = self.always * MB
            + each(self.row, rows)
            + each(self.number, made.rows.saturating_mul(made.width))
            + each(self.pair, made.width.saturating_mul(made.width))
            + each(self.answer, made.rows.saturating_mul(answers))
            + each(self.beside, made.beside);
        if self.boosting > 0.0 {
            bytes += self.boosting * boosting(made, answers, cpus);
        }
        if self.growing > 0.0 {
            bytes += self.growing * growing(made, made.rows as f64, answers, cpus);
        }
        if self.lines {
            bytes += lines(made.width, answers);
        }
        let held = match self.model {
            Model::Boosted(of) => {
                let numbers = made.rows.saturating_mul(made.width) as f64;
                self.always * MB + (100.0 + self.row) * rows as f64 + of.held * numbers
            }
            _ => bytes,
        };
        (bytes as i64, held.min(bytes) as i64)
    }

    /// How many rows it compares every two of when it learns from so many.
    fn compared(&self, learned: usize) -> usize {
        if learned > self.compares {
            return 0;
        }
        learned.min(SVM_ROWS)
    }

    /// What its model takes that learns from so many rows, and compares every two
    /// of so many.
    fn model(&self, rows: usize, compared: usize, answers: usize, folded: Folded) -> Takings {
        let bytes = |n: usize| i64::try_from(n).unwrap_or(i64::MAX);
        let alike = alike_take(compared);
        let forest = match self.model {
            Model::Boosted(Boosted { rounds, models, .. }) if rows > 0 => {
                let least = boosted_least(rounds, rows, answers, folded);
                return Takings {
                    most: bytes(boosted_take(rounds, rows, answers, folded).saturating_mul(models)),
                    enough: bytes(least.saturating_mul(models)),
                    less: bytes(grown_less(answers, folded)),
                    any: false,
                };
            }
            Model::Forest if rows > 0 => forest_take(rows, answers),
            _ => 0,
        };
        // A search has one of its models at a time.
        match forest.max(alike) {
            0 => Takings::default(),
            most => Takings {
                most: bytes(most),
                enough: bytes(forest.min(FOREST).max(alike.min(ALIKE))),
                less: 1,
                any: forest == 0,
            },
        }
    }
}

/// What a model takes, in bytes, when it is made into a file, which is when it
/// takes most, and what is kept to make it with.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct Takings {
    /// The most it usually does, however little the rows say.
    most: i64,
    /// What is enough for a good one.
    enough: i64,
    /// How many times less it takes while it grows; 0 when it takes nothing.
    less: i64,
    /// Whether any room will do, as for a kernel machine: what it can't keep it
    /// works out again.
    any: bool,
}

/// What a run's memory follows besides how many rows it learns from.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Size {
    /// How many numbers a row becomes.
    pub width: usize,
    /// What trees read as one column each of these.
    pub folded: Folded,
    /// How many answers there are to pick from; 0 when it is a number.
    pub answers: usize,
    /// How many CPUs it learns on.
    pub cpus: usize,
    /// How many of every hundred rows it keeps aside to score on.
    pub aside: usize,
    /// How many workers share the run: each learns from its share of the rows,
    /// and holds them all. Up to 1 when it isn't shared.
    pub members: usize,
}

impl Size {
    /// That of a run of kind a, here, on a table with these columns, of which
    /// width numbers are made, and this many different answers.
    pub fn of(a: &Architecture, columns: &[Column], width: usize, answers: usize) -> Size {
        Size {
            folded: Folded::of(columns),
            answers: if a.answers == output::NUMBER {
                0
            } else {
                answers
            },
            ..Size::from(width)
        }
    }

    pub(crate) fn of_table(a: &Architecture, t: &Table) -> Size {
        let answers = t.classes.as_ref().map_or(0, Vec::len);
        Size::of(a, &t.columns, t.features.len(), answers)
    }

    /// How many rows these take as much as, with so many made-up ones beside
    /// them: none of those is kept aside, so each counts for a little more than
    /// a real one where some of those are.
    pub(crate) fn counting(&self, rows: usize, made_up: usize) -> usize {
        rows.saturating_add(made_up.saturating_mul(100) / self.learned())
    }

    /// How many of every hundred rows it learns from, or as many as it usually
    /// does when those are more: the ones kept aside take nearly as much.
    fn learned(&self) -> usize {
        100 - self.aside.min(ASIDE)
    }

    /// The numbers that so many rows become.
    fn made(&self, rows: usize) -> Makes {
        Makes {
            rows,
            width: self.width,
            folded: self.folded,
            beside: 0,
        }
    }
}

impl From<usize> for Size {
    /// So many columns of one number each, and a number or yes or no to answer.
    fn from(width: usize) -> Size {
        Size {
            width,
            folded: Folded::default(),
            answers: 0,
            cpus: cpus::count(),
            aside: ASIDE,
            members: 1,
        }
    }
}

/// The memory a run plans with.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Plan {
    /// What it takes while it learns, but for its model.
    pub rows: i64,
    /// What it holds beside its model when that is made into a file.
    held: i64,
    model: Takings,
}

impl Plan {
    /// That of a run of kind a, which learns from so many rows.
    pub fn of(a: &Architecture, rows: usize, size: Size) -> Plan {
        let takes = takes(a);
        let share = rows.div_ceil(size.members.max(1));
        let others = (rows - share) as f64 * (SHARED_ROW + SHARED_NUMBER * size.width as f64);
        // What kinds take was measured with one in five rows kept aside, and
        // those take less than the ones learned from.
        let counted = share.saturating_mul(size.learned()) / (100 - ASIDE);
        let (table, held) = takes.table(counted, &size.made(counted), size.answers, size.cpus);
        let compared = takes.compared(share * (100 - size.aside.min(100)) / 100);
        let beside = (COMPARED * compared as f64 * size.width as f64) as i64;
        let model = takes.model(counted, compared, size.answers, size.folded);
        Plan::new(others as i64, (table + beside, held + beside), model)
    }

    /// Of a run that holds this all the time, this for its table while it
    /// learns and then, and this for its model. No model needs more than the rows
    /// it learns from take, or a small server would have no room for even a small
    /// table.
    fn new(always: i64, (table, held): (i64, i64), model: Takings) -> Plan {
        let base = BASE.saturating_add(always);
        Plan {
            rows: base.saturating_add(table),
            held: base.saturating_add(held),
            model: Takings {
                enough: model.enough.min(table.saturating_add(always)),
                ..model
            },
        }
    }

    /// The same for a kind that learns from these rows of cells, of which it
    /// makes this, on so many CPUs.
    pub fn of_cells(a: &Architecture, rows: &Sheet, made: &Makes, cpus: usize) -> Plan {
        let takes = takes(a);
        let cells = i64::try_from(rows.bytes()).unwrap_or(i64::MAX);
        let table = takes.table(rows.len(), made, 0, cpus);
        // Only of a kind whose model may grow does this say how many answers
        // there are: it has a score of each for every row.
        let answers = made.beside / made.rows.max(1);
        let model = takes.model(made.rows, 0, answers, made.folded);
        Plan::new(cells, table, model)
    }

    /// What it takes with a model that takes this much.
    fn with(self, model: i64) -> i64 {
        let growing = self.rows.saturating_add(model / self.model.less.max(1));
        growing.max(self.held.saturating_add(model))
    }

    /// About the most memory it takes.
    pub fn most(self) -> i64 {
        self.with(self.model.most)
    }

    /// The least it learns from all of the rows in.
    pub fn least(self) -> i64 {
        self.with(self.model.enough)
    }

    /// How many bytes its model may take in budget bytes: what the rows leave,
    /// or a little when that is less than it can do with. 0 when there is no
    /// bound.
    pub(crate) fn room(self, budget: i64) -> usize {
        if budget <= 0 {
            return 0;
        }
        let left = budget.saturating_sub(self.rows);
        let left = left.saturating_mul(self.model.less.max(1));
        let left = left.min(budget.saturating_sub(self.held));
        let least = if self.model.any { 1 << 20 } else { LEAST_ROOM };
        usize::try_from(left.max(least)).unwrap_or(usize::MAX)
    }
}

/// About the most memory a run of kind a takes to learn from this many rows, of
/// this many numbers each when that is all there is to know.
pub fn need_memory(a: &Architecture, rows: usize, size: impl Into<Size>) -> i64 {
    Plan::of(a, rows, size.into()).most()
}

/// The memory that a run plans with in budget bytes, where `few` is the plan for
/// [`FEW`] rows and `ten` for ten of them: no less than it takes to learn from
/// those few, or from as many of them as take [`LEAST_ROOM`] more than ten do.
/// What a run takes whatever its rows are is planned for generously, and would
/// leave a small server no memory for most of a small table.
pub(crate) fn planned(budget: i64, few: Plan, ten: Plan) -> i64 {
    let rows = few.rows.min(ten.rows + LEAST_ROOM);
    let least = Plan {
        rows,
        held: few.held.min(rows),
        ..few
    };
    budget.max(least.least())
}

/// How many rows a run of kind a learns from in budget bytes of memory, where it
/// doesn't from `below`: ten or more, and one more would be too many.
///
/// That many may take less than fewer do, as a search tries no kernel machine on
/// many rows: of a table that doesn't fit, none larger is asked about.
fn rows_for(a: &Architecture, size: Size, budget: i64, below: usize) -> usize {
    // It learns from low rows, and not from high.
    let (mut low, mut high) = (MIN_ROWS, below.clamp(MIN_ROWS + 1, MAX_ROWS + 1));
    while high - low > 1 {
        let rows = low + (high - low) / 2;
        if Plan::of(a, rows, size).least() <= budget {
            low = rows;
        } else {
            high = rows;
        }
    }
    low
}

/// What of a table a run learns from.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Fit {
    /// How many of its rows.
    pub rows: usize,
    /// How many made-up rows there is room for beside them.
    pub made: usize,
}

/// How many of so many rows a run of kind a learns from in budget bytes, and how
/// many made-up ones it has room for.
///
/// `wanted` is how many it would make up beside all of the rows (see
/// [`Settings::balance`]). Where they don't all fit, the real ones leave them up
/// to a quarter of the room, or the rare answers of a big table would get none.
pub fn fit(
    a: &Architecture,
    rows: usize,
    size: impl Into<Size>,
    budget: i64,
    wanted: usize,
) -> Fit {
    let size = size.into();
    if budget <= 0 {
        return Fit {
            rows,
            made: MAX_ROWS,
        };
    }
    let plan = |rows| Plan::of(a, rows, size);
    let budget = planned(budget, plan(FEW), plan(MIN_ROWS));
    let all = size.counting(rows, wanted);
    let fits = plan(all).least() <= budget;
    if fits {
        let most = rows_for(a, size, budget, MAX_ROWS + 1);
        let more = most.saturating_sub(rows) * size.learned() / 100;
        return Fit {
            rows,
            made: more.max(wanted),
        };
    }
    let most = rows_for(a, size, budget, all);
    // As large a part of both, or what the made-up ones must leave.
    let part = most as f64 * (rows as f64 / all.max(1) as f64);
    let real = (part as usize).max(most - most / 4).min(rows);
    Fit {
        rows: real,
        made: (most - real) * size.learned() / 100,
    }
}

/// How many rows a run of kind a with settings s makes up beside all of a
/// table's when it has room for them (see [`Settings::balance`]).
pub(crate) fn wanted(answers: &Shares<'_>, a: &Architecture, s: &Settings) -> usize {
    if !s.balance || a.answers == output::NUMBER {
        return 0;
    }
    let counts: Vec<usize> = answers.count.values().copied().collect();
    let most = counts.iter().copied().max().unwrap_or(0);
    // Only the rows learned from get more beside them.
    let of = if learns_every_row(s) {
        1.0
    } else {
        1.0 - s.hold_out
    };
    let real = (answers.rows as f64 * of) as usize;
    let more = (made_up(&counts, most) as f64 * of) as usize;
    more.min(MAX_ROWS.saturating_sub(real))
}

/// Whether a run with these settings learns from every row at some time, and
/// keeps none aside to score on then.
pub(crate) fn learns_every_row(s: &Settings) -> bool {
    s.learn_all || s.hold_out <= 0.0
}

/// How many of every hundred rows a run with these settings keeps aside.
pub(crate) fn aside(s: &Settings) -> usize {
    if learns_every_row(s) {
        return 0;
    }
    (s.hold_out * 100.0).round() as usize
}

/// What of t, which has these answers, a run of kind a with settings s learns
/// from when so many members share it.
///
/// It is asked before the rows' numbers are made, which are most of what a
/// table takes: gigabytes for one with a column of text.
pub(crate) fn fit_table(
    t: &Table,
    answers: &Shares<'_>,
    a: &Architecture,
    s: &Settings,
    members: usize,
) -> Fit {
    let size = Size {
        aside: aside(s),
        members,
        ..Size::of_table(a, t)
    };
    fit(a, t.rows, size, s.budget, wanted(answers, a, s))
}

/// The rows of t a run learned from that left this many out to fit its memory:
/// the ones [`Shares::pick`] gave it, whatever its budget was. None when it
/// learned from all of them.
pub(crate) fn rows_without(t: &Table, left: usize) -> Option<Vec<usize>> {
    let want = t.rows.checked_sub(left).filter(|_| left > 0)?;
    let shares = Shares::of(&t.y, t.rows);
    // Every room for rows that makes as many picks the same ones.
    let (mut low, mut high) = (0, t.rows);
    while low < high {
        let kept = low + (high - low) / 2;
        if shares.total(kept) < want {
            low = kept + 1;
        } else {
            high = kept;
        }
    }
    Some(shares.pick(low))
}

/// How many rows of a table have each answer.
pub(crate) struct Shares<'a> {
    rows: usize,
    /// Each row's answer; empty when the answers are numbers and nothing to
    /// share between.
    answers: &'a [i32],
    count: HashMap<i32, usize>,
}

impl Shares<'_> {
    pub fn of(answers: &[i32], rows: usize) -> Shares<'_> {
        let mut count = HashMap::new();
        for &y in answers {
            *count.entry(y).or_default() += 1;
        }
        Shares {
            rows,
            answers,
            count,
        }
    }

    /// How many rows an answer that all of them have keeps when `kept` of the
    /// table are.
    fn share(&self, all: usize, kept: usize) -> usize {
        (all * kept / self.rows.max(1)).max(1)
    }

    /// How many rows [`Shares::pick`] gives.
    fn total(&self, kept: usize) -> usize {
        if self.answers.is_empty() {
            return kept;
        }
        self.count.values().map(|&all| self.share(all, kept)).sum()
    }

    /// About `kept` rows, lowest first. Each answer keeps its share of them, so
    /// rare answers are kept as often as common ones; they are the same rows
    /// each time for the same table and number.
    pub fn pick(&self, kept: usize) -> Vec<usize> {
        let order = Rand::new(Pcg::new(0x6d_656d, self.rows as u64)).perm(self.rows);
        let mut rows: Vec<usize> = if self.answers.is_empty() {
            order.into_iter().take(kept).collect()
        } else {
            // Each answer keeps its share: the first of its rows in the
            // shuffled order, as many as its share of those kept.
            let mut taken: HashMap<i32, usize> = HashMap::new();
            let first = |&i: &usize| {
                let y = self.answers.get(i).copied().unwrap_or_default();
                let all = self.count.get(&y).copied().unwrap_or_default();
                let taken = taken.entry(y).or_default();
                let some = *taken < self.share(all, kept);
                *taken += usize::from(some);
                some
            };
            order.into_iter().filter(first).collect()
        };
        rows.sort_unstable();
        rows
    }
}

/// Narrows what there is one of for each row to the given rows, in order.
pub(crate) fn narrow<T: Clone>(v: &mut Vec<T>, rows: &[usize]) {
    if !v.is_empty() {
        *v = rows.iter().filter_map(|&i| v.get(i).cloned()).collect();
    }
}

/// Narrows the table to the given rows, in order.
pub(crate) fn keep(t: &mut Table, rows: &[usize]) {
    if !t.x.is_empty() {
        let width = t.features.len();
        let mut x = Vec::with_capacity(rows.len() * width);
        for &i in rows {
            x.extend_from_slice(part(&t.x, i, width));
        }
        t.x = x;
    }
    narrow(&mut t.y, rows);
    narrow(&mut t.v, rows);
    narrow(&mut t.photos, rows);
    narrow(&mut t.when, rows);
    t.rows = rows.len();
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use std::fmt::Write;

    use mimir_arch::{registry, How, Learner};
    use mimir_data::table::parse_table;

    use super::*;

    /// Narrows t to the rows that fit and says how many it left out.
    fn fit_memory(t: &mut Table, a: &Architecture, budget: i64) -> usize {
        let s = Settings {
            budget,
            hold_out: 0.2,
            ..Settings::default()
        };
        let answers = Shares::of(&t.y, t.rows);
        let fit = fit_table(t, &answers, a, &s, 1);
        if fit.rows == t.rows {
            return 0;
        }
        let rows = answers.pick(fit.rows);
        let left = t.rows - rows.len();
        keep(t, &rows);
        left
    }

    fn kind(name: &str) -> &'static Architecture {
        mimir_arch::lookup(name).unwrap()
    }

    /// The most rows of any table that a kind learns from.
    fn most_rows(a: &Architecture, size: Size, budget: i64) -> usize {
        rows_for(a, size, budget, MAX_ROWS + 1)
    }

    #[test]
    fn every_kind_that_learns_at_once_was_measured() {
        let measured = |name: &str| MEASURED.iter().filter(|(of, _)| of.contains(&name)).count();
        for a in registry::all() {
            let how = Learner::of(&a.name).map(|l| &l.how);
            let table = matches!(how, Some(How::Table(_) | How::Cells(_)));
            assert_eq!(measured(&a.name), usize::from(table), "{}", a.name);
        }
        for name in MEASURED.iter().flat_map(|(of, _)| *of) {
            assert!(mimir_arch::lookup(name).is_some(), "there is no {name}");
        }
    }

    #[test]
    fn as_many_rows_fit_as_there_is_memory_for() {
        let plain = Size::from(160);
        let words = |answers| Size {
            folded: (0..4).fold(Folded::default(), |all, _| all.and(40)),
            answers,
            ..plain
        };
        for name in ["table-boost", "table-forest", "table-svm", "table-mlp"] {
            let a = kind(name);
            assert_eq!(need_memory(a, 0, 160), BASE);
            assert_eq!(most_rows(a, plain, BASE), MIN_ROWS);
            assert_eq!(most_rows(a, plain, i64::MAX), MAX_ROWS);
            for size in [plain, words(2), words(30)] {
                for budget in [BASE + (200 << 20), 1300 << 20] {
                    let rows = most_rows(a, size, budget);
                    assert!(
                        (MIN_ROWS..MAX_ROWS).contains(&rows),
                        "{name} {size:?} {rows}"
                    );
                    let least = |rows| Plan::of(a, rows, size).least();
                    assert!(least(rows) <= budget && least(rows + 1) > budget);
                    assert!(need_memory(a, rows, size) >= least(rows));
                }
            }
        }
    }

    /// What a kind takes whatever its table is may be all a small server has.
    #[test]
    fn a_few_rows_are_learned_from_however_little_memory_there_is() {
        for (names, _) in MEASURED {
            for name in *names {
                let of = |width: usize, rows| fit(kind(name), rows, width, 1, 0).rows;
                assert_eq!((of(20, 2000), of(150, 2000)), (2000, 2000), "{name}");
                assert!((300..=2000).contains(&of(2000, 2000)), "{name}");
                assert!(of(20, 200_000) >= 2000, "{name}");
            }
        }
        // All of them when they take less than what a machine plans with.
        let least = budget_of(1);
        assert_eq!(fit(kind("table-boost"), 5000, 20, least, 0).rows, 5000);
        assert_eq!(budget_of(0), 0, "it isn't known");
    }

    /// 300,000 rows of ten numbers fit a server of 2 GB when they say yes or
    /// no, and not when each has a score for 800 answers.
    #[test]
    fn answers_take_memory_too() {
        let of = |answers| Size {
            answers,
            ..Size::from(10)
        };
        let budget = 1300 << 20;
        for name in ["table-boost", "table-auto", "table-xgboost"] {
            let a = kind(name);
            assert!(most_rows(a, of(2), budget) > 300_000, "{name}");
            let rows = most_rows(a, of(800), budget);
            assert!((10_000..100_000).contains(&rows), "{name}: {rows}");
        }
        // The leaves of a forest hold a share for each answer.
        let a = kind("table-forest");
        assert!(need_memory(a, 5000, of(100)) > 2 * need_memory(a, 5000, of(2)));
        // A number is a number, however many different ones there are.
        let a = kind("number-boost");
        assert_eq!(Size::of(a, &[], 10, 800), Size::of(a, &[], 10, 0));
    }

    /// The real rows leave made-up ones up to a quarter of the memory, and as
    /// much as they don't take themselves.
    #[test]
    fn made_up_rows_have_their_part_of_the_memory() {
        let (a, size) = (kind("table-boost"), Size::from(140));
        let budget = 1300 << 20;
        let most = most_rows(a, size, budget);
        let all = Fit {
            rows: 1000,
            made: MAX_ROWS,
        };
        assert_eq!(fit(a, 1000, size, 0, 50), all, "there is no limit");
        for (rows, wanted, real, made) in [
            (most, 0, most, 0),
            (most * 2, 0, most, 0),
            (most / 2, 0, most / 2, most * 2 / 5),
            (most / 2, most / 5, most / 2, most * 2 / 5),
            (most / 2, most * 9, most / 2, most * 2 / 5),
            (most, most * 9, most * 3 / 4, most / 5),
            // A tenth of them, before and after.
            (most * 4, most * 2 / 5, most * 8 / 9, most * 4 / 45),
        ] {
            let got = fit(a, rows, size, budget, wanted);
            let near = |n: usize, about: usize| n.abs_diff(about) <= 8;
            assert!(
                near(got.rows, real) && near(got.made, made),
                "{got:?} of {rows} and {wanted}, of {most}"
            );
            let taken = Plan::of(a, got.rows + got.made * 5 / 4, size);
            assert!(taken.least() <= budget, "{got:?}");
        }
        // As many as a table may have beside them, and none is said to be too
        // many where there is room for all.
        for (rows, wanted) in [(900_001, 279_999), (500_003, 599_997)] {
            let got = fit(a, rows, Size::from(4), i64::MAX, wanted);
            assert_eq!((got.rows, got.made), (rows, wanted));
        }
    }

    /// A search tries a kernel machine on up to ten thousand rows, which takes
    /// more than many more rows do without one.
    #[test]
    fn a_search_keeps_to_its_memory_with_a_kernel_machine_and_without() {
        for (name, width) in [("table-auto", 40), ("number-auto", 400)] {
            let a = kind(name);
            let of = |rows, aside| {
                let size = Size {
                    aside,
                    ..Size::from(width)
                };
                Plan::of(a, rows, size)
            };
            for (most, aside) in [(12_501, 20), (10_000, 0), (20_001, 50)] {
                let (with, without) = (of(most, aside), of(most + 1, aside));
                assert!(without.rows < with.rows, "{name} {aside}");
            }
            for rows in [6000, 11_000, 12_501, 12_502, 13_000] {
                let all = of(rows, 20).least();
                for budget in [all - 1, all] {
                    let kept = fit(a, rows, width, budget, 0).rows;
                    assert!(of(kept, 20).least() <= budget, "{name}: {kept} of {rows}");
                    assert_eq!(kept == rows, budget == all, "{name}: {kept} of {rows}");
                    assert!(kept > rows / 2, "{name}: {kept} of {rows}");
                }
            }
        }
    }

    #[test]
    fn rows_that_are_learned_from_take_more_than_those_kept_aside() {
        let some = Size::from(10);
        let keeping = |aside| Size { aside, ..some };
        for name in ["table-boost", "table-forest", "table-svm"] {
            let a = kind(name);
            let of = |rows, size| Plan::of(a, rows, size);
            assert_eq!(of(4000, keeping(0)), of(5000, some), "{name}");
            assert_eq!(of(4000, keeping(10)), of(4500, some), "{name}");
            let (many, usual) = (of(4000, keeping(50)), of(4000, some));
            assert!(many.least() <= usual.least(), "{name}");
        }
        for (learn_all, hold_out, kept) in [
            (false, 0.2, 20),
            (true, 0.2, 0),
            (false, 0.0, 0),
            (false, 0.07, 7),
        ] {
            let s = Settings {
                learn_all,
                hold_out,
                ..Settings::default()
            };
            assert_eq!(aside(&s), kept);
        }
    }

    /// A worker of several learns from its share of the rows, and holds the
    /// numbers of them all.
    #[test]
    fn a_shared_run_takes_less_of_each_worker() {
        let shared = |members| Size {
            members,
            ..Size::from(100)
        };
        for name in ["table-boost", "table-mlp"] {
            let a = kind(name);
            let of = |members| Plan::of(a, 400_000, shared(members)).rows - BASE;
            let held = 400_000 * 100 * 4;
            assert_eq!(
                Plan::of(a, 400_000, shared(0)),
                Plan::of(a, 400_000, shared(1))
            );
            assert!(of(1) > of(2) && of(2) > of(16) && of(16) > held, "{name}");
            let own = Plan::of(a, 25_000, shared(1)).rows - BASE;
            assert!(of(16) < held + 2 * own, "{name}");
        }
    }

    #[test]
    fn a_model_has_what_the_rows_leave() {
        let (a, size) = (kind("table-boost"), Size::from(40));
        let plan = Plan::of(a, 100_000, size);
        assert_eq!(plan.room(0), 0, "there is no limit");
        // It takes a third of what it does in the end while it grows, and then
        // has what its rows leave it.
        assert_eq!(plan.room(plan.rows + (20 << 20)), 60 << 20);
        let much = plan.rows + (1 << 30);
        assert_eq!(plan.room(much) as i64, much - plan.held);
        assert_eq!(plan.room(1), LEAST_ROOM as usize);
        for model in [plan.model.most, plan.model.enough] {
            assert!(plan.room(plan.with(model)) as i64 >= model - plan.model.less);
        }
        // A kernel machine makes do with what there is.
        let plan = Plan::of(kind("table-svm"), 100_000, size);
        assert_eq!(plan.room(plan.rows + (7 << 20)), 7 << 20);
        assert_eq!(plan.room(1), 1 << 20);
    }

    #[test]
    fn a_table_too_big_is_narrowed_to_what_fits() {
        let mut csv = String::from("a,b,answer\n");
        for i in 0..20_000 {
            let answer = if i % 10 == 0 { "yes" } else { "no" };
            writeln!(csv, "{},{},{answer}", i % 97, i % 13).unwrap();
        }
        let parse = || parse_table(csv.as_bytes(), "answer", &HashMap::new(), &[]).unwrap();
        let whole = parse();
        let a = mimir_arch::lookup("table-boost").unwrap();

        let mut fits = parse();
        let need = need_memory(a, whole.rows, whole.features.len());
        assert_eq!((fit_memory(&mut fits, a, need), fits.rows), (0, 20_000));

        let mut small = parse();
        let budget = Plan::of(a, 5000, Size::of_table(a, &whole)).least();
        let left = fit_memory(&mut small, a, budget);
        assert_eq!(small.rows + left, 20_000);
        assert!((4900..=5000).contains(&small.rows), "{} rows", small.rows);
        assert_eq!(small.y.len(), small.rows);
        assert_eq!(small.x.len(), small.rows * small.features.len());
        let yes = small.y.iter().filter(|&&y| y == 1).count();
        let share = yes as f64 / small.rows as f64;
        assert!((0.095..=0.105).contains(&share), "{share}");

        let mut again = parse();
        fit_memory(&mut again, a, budget);
        assert_eq!(again.x, small.x);
    }

    /// The rows a run learned from are found again from how many it left out,
    /// for what it could use of the memory then isn't known later.
    #[test]
    fn a_runs_rows_are_found_from_how_many_it_left() {
        // Of an answer that a few rows have, one is kept.
        let answers = ["no", "no", "no", "yes", "yes", "maybe"];
        let mut csv = String::from("a,answer\n");
        for i in 0..1500 {
            let answer = if i % 400 == 7 { "rare" } else { answers[i % 6] };
            writeln!(csv, "{i},{answer}").unwrap();
        }
        for target in ["answer", "a"] {
            let t = parse_table(csv.as_bytes(), target, &HashMap::new(), &[]).unwrap();
            assert_eq!(rows_without(&t, 0), None);
            for kept in [10, 11, 500, 900] {
                let rows = Shares::of(&t.y, t.rows).pick(kept);
                assert_eq!(rows_without(&t, t.rows - rows.len()), Some(rows));
            }
        }
    }
}
