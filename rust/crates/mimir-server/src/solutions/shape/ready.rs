// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! A result's settings checked against the columns of the answered rows.
//! Go's `newShape`: the checks go in its order, so that the first thing
//! wrong is the same one.

use std::sync::Arc;

use mimir_api::mimir::v1::SolutionResult as Settings;

use super::assign::Assign;
use super::best::Best;
use super::cells::{or, Cells};
use super::groups::Groups;
use super::held::{By, Held};
use super::listing::{Alerts, Ranked};
use super::plan::Plan;
use super::similar::Similar;
use super::summary::Summary;
use super::timeline::Timeline;
use super::Lists;
use crate::solutions::cond::eq_fold;
use crate::text::go_quote;

/// Go's `maxShapeTop`.
const MAX_TOP: i32 = 1_000_000;

/// The shapes and what people call them. Go's `shapeNames`.
const NAMES: [(&str, &str); 9] = [
    ("table", "table"),
    ("ranked", "ranked list"),
    ("summary", "summary"),
    ("alerts", "alerts"),
    ("assign", "assignment"),
    ("plan", "plan"),
    ("recommend", "recommendations"),
    ("timeline", "timeline"),
    ("groups", "groups"),
];

/// What people call a shape; none when there is no such shape. A result
/// saved without one is a table.
pub fn shape_name(shape: &str) -> Option<&'static str> {
    let shape = or(shape, "table");
    NAMES
        .iter()
        .find(|(s, _)| *s == shape)
        .map(|(_, name)| *name)
}

/// What makes the result, one for each shape. Recommendations are of the
/// best by a number, or of what similar ids have.
pub enum Make {
    Table,
    Ranked(Ranked),
    Summary(Summary),
    Alerts(Alerts),
    Assign(Box<Assign>),
    Plan(Box<Plan>),
    Best(Best),
    Similar(Box<Similar>),
    Timeline(Timeline),
    Groups(Groups),
}

/// The columns of the answered rows, and those the result keeps.
pub struct Columns {
    pub names: Vec<String>,
    pub keep: Arc<Keep>,
    /// The column with each row's id, and the one with each id's name.
    pub key: Option<usize>,
    pub key_name: Option<usize>,
}

/// Which columns a result of rows keeps, in their order.
pub struct Keep {
    at: Vec<usize>,
    /// Every column is kept.
    all: bool,
}

impl Keep {
    /// The row's kept cells, padded with empty ones when it is short. Go's
    /// `project`.
    pub fn take(&self, mut row: Vec<String>) -> Vec<String> {
        if self.all {
            row.resize(self.at.len(), String::new());
            return row;
        }
        self.at
            .iter()
            .map(|&i| row.get_mut(i).map(std::mem::take).unwrap_or_default())
            .collect()
    }

    /// The kept cells of a row held.
    pub fn of(&self, h: Held) -> Vec<String> {
        h.cells.unwrap_or_else(|| self.copy(&h.row))
    }

    pub fn copy(&self, row: &(impl Cells + ?Sized)) -> Vec<String> {
        self.at.iter().map(|&i| row.raw(i).to_owned()).collect()
    }

    /// `first`, then the kept cells of a row held.
    pub fn after<const N: usize>(&self, first: [String; N], h: Held) -> Vec<String> {
        let mut out = Vec::with_capacity(N + self.at.len() + 2);
        out.extend(first);
        match h.cells {
            Some(cells) => out.extend(cells),
            None => out.extend(self.at.iter().map(|&i| h.row.raw(i).to_owned())),
        }
        out
    }

    /// Where a column is among the kept.
    pub fn place(&self, col: Option<usize>) -> Option<usize> {
        let col = col?;
        self.at.iter().position(|&i| i == col)
    }

    /// Keeps these columns too.
    fn with(&mut self, cols: impl IntoIterator<Item = Option<usize>>) {
        for c in cols.into_iter().flatten() {
            if !self.at.contains(&c) {
                self.at.push(c);
            }
        }
        self.at.sort_unstable();
    }
}

impl Columns {
    pub fn name(&self, i: usize) -> &str {
        self.names.get(i).map_or("", String::as_str)
    }

    /// `first`, then the kept columns' names.
    pub fn header(&self, first: &[&str]) -> Vec<String> {
        let kept = self.keep.at.iter().map(|&i| self.name(i));
        first
            .iter()
            .copied()
            .chain(kept)
            .map(str::to_owned)
            .collect()
    }

    /// Where the id column is in a result with `before` columns ahead of
    /// the kept ones. Go's `keptKey`.
    pub fn kept_key(&self, before: usize) -> Option<usize> {
        self.keep.place(self.key).map(|i| i + before)
    }
}

/// Finds the columns settings name, case aside.
#[derive(Clone, Copy)]
pub struct Find<'a>(pub &'a [String]);

impl Find<'_> {
    /// The column called `name`, none when the setting is empty. `what`
    /// says what it is for: "to rank by".
    pub fn any(&self, name: &str, what: &str) -> Result<Option<usize>, String> {
        let name = name.trim();
        if name.is_empty() {
            return Ok(None);
        }
        match self.0.iter().position(|c| eq_fold(c, name)) {
            Some(i) => Ok(Some(i)),
            None => Err(format!(
                "There's no column called {} for {what}. Pick one of the list's columns or answers",
                go_quote(name)
            )),
        }
    }

    /// The column called `name`, which must be set.
    pub fn need(&self, name: &str, what: &str) -> Result<usize, String> {
        self.any(name, what)?
            .ok_or_else(|| format!("Pick the column {what}"))
    }

    pub fn name(&self, i: usize) -> &str {
        self.0.get(i).map_or("", String::as_str)
    }
}

/// What the checks of one shape read: the settings, the columns found so
/// far, and the solution's other lists.
pub struct Checking<'a> {
    pub r: &'a Settings,
    pub find: Find<'a>,
    pub key: Option<usize>,
    pub main: Option<usize>,
    /// How many of the columns are the list's own.
    pub own: usize,
    pub lists: &'a Arc<Lists>,
}

impl Checking<'_> {
    /// The column that says which rows come first.
    pub fn by(&self, what: &str) -> Result<By, String> {
        Ok(By {
            col: self.find.any(&self.r.by, what)?,
            ascending: self.r.ascending,
        })
    }

    pub fn need_by(&self, what: &str) -> Result<By, String> {
        Ok(By {
            col: Some(self.find.need(&self.r.by, what)?),
            ascending: self.r.ascending,
        })
    }
}

/// The columns kept and what makes the result, or what doesn't fit.
pub fn ready(
    r: Settings,
    names: &[String],
    own: usize,
    main: &str,
    lists: &Arc<Lists>,
) -> Result<(Columns, Make), String> {
    if shape_name(&r.shape).is_none() {
        return Err(format!(
            "{} isn't a shape a result can take",
            go_quote(&r.shape)
        ));
    }
    let find = Find(names);
    let key = find.any(&r.key, "with each row's id")?;
    let main = find.any(or(&r.main, main), "that is the answer")?;
    let key_name = find.any(&r.key_name, "with each id's name")?;
    let mut keep = Keep {
        at: Vec::new(),
        all: false,
    };
    for k in &r.keep {
        keep.with([Some(find.need(k, "the columns to keep")?)]);
    }
    if keep.at.is_empty() {
        keep.at = (0..names.len()).collect();
    } else {
        keep.with([main, key, key_name]);
    }
    if !(0..=MAX_TOP).contains(&r.top) {
        return Err(format!("Keep between 1 and {MAX_TOP} rows, or 0 for all"));
    }
    let c = Checking {
        r: &r,
        find,
        key,
        main,
        own,
        lists,
    };
    let make = match r.shape.as_str() {
        "ranked" => Make::Ranked(Ranked::new(&c)?),
        "summary" => Make::Summary(Summary::new(&c)?),
        "alerts" => Make::Alerts(Alerts::new(&c)?),
        "assign" => Make::Assign(Box::new(Assign::new(&c)?)),
        "plan" => {
            let plan = Plan::new(&c)?;
            // A route's places stay in its rows, so it can be drawn.
            keep.with(plan.places());
            Make::Plan(Box::new(plan))
        }
        "recommend" => {
            let key = key.ok_or("Pick the id column: recommendations are for each id")?;
            if r.from_list.trim().is_empty() {
                Make::Best(Best::new(&c, key)?)
            } else {
                Make::Similar(Box::new(Similar::new(&c, key)?))
            }
        }
        "timeline" => Make::Timeline(Timeline::new(&c)?),
        "groups" => Make::Groups(Groups::new(&c)?),
        _ => Make::Table,
    };
    keep.all = keep.at.len() == names.len();
    let columns = Columns {
        names: names.to_vec(),
        keep: Arc::new(keep),
        key,
        key_name,
    };
    Ok((columns, make))
}
