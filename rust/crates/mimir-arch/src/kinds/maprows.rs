// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! Map rows: a table's rows drawn on a map of two directions, so that rows
//! alike fall near each other. It is principal component analysis on every
//! column, each evened out first. A new row can be put on the same map.

mod directions;

use std::collections::HashMap;
use std::sync::Arc;

use mimir_data::gorand::{Pcg, Rand};
use mimir_data::schema::{features, Column, CATEGORY, TEXT};
use serde::{Deserialize, Serialize};
use serde_json::json;

use self::directions::{directions, Directions};
use super::cells::{index, numbers, table_error};
use super::fitted::Scaler;
use super::recommend::cell;
use crate::error::{Error, Result};
use crate::learner::{go_on, ByCells, Cells, How, Keeps, Learned, Learner, Makes, Watch};
use crate::module::{questions, Module};
use crate::tensors::Tensors;

/// The most rows a map's picture shows.
const MOST_SPOTS: usize = 600;
/// The most values a column colouring the map may have.
const MOST_TAGS: usize = 6;
/// How many columns name each side of the map.
const NAMED_BY: usize = 3;
/// The most numbers the columns may become, which bounds the table of how
/// they vary together: 200 MB.
const MOST_NUMBERS: usize = 5000;

/// The shape of a map, which holds its weights too, as the file notes it.
#[derive(Clone, Serialize, Deserialize)]
struct Flat {
    features: usize,
    /// Even a row out: (x - mean) * scale.
    mean: Vec<f32>,
    scale: Vec<f32>,
    /// The two directions, one after the other.
    directions: Vec<f32>,
}

/// Puts a row on the map: how far across and how far up.
impl Module for Flat {
    fn width(&self) -> usize {
        self.features
    }

    fn answers(&self) -> usize {
        2
    }

    fn run(&self, rows: &[f32], out: &mut [f32]) -> Result<()> {
        questions(self.features, rows)?;
        let (across, up) = self
            .directions
            .split_at_checked(self.features)
            .unwrap_or_default();
        let answers = out.as_chunks_mut::<2>().0;
        for (x, out) in rows.chunks_exact(self.features).zip(answers) {
            *out = [0.0; 2];
            let even = x.iter().zip(&self.mean).zip(&self.scale);
            for (((x, mean), scale), (a, u)) in even.zip(across.iter().zip(up)) {
                let z = (x - mean) * scale;
                out[0] += z * a;
                out[1] += z * u;
            }
        }
        Ok(())
    }
}

fn open(shape: &str, _: &Tensors) -> Result<Arc<dyn Module>> {
    let s: Flat =
        serde_json::from_str(shape).map_err(|e| Error::Weights(format!("a map's shape: {e}")))?;
    let f = s.features;
    let both = s.directions.len() == s.mean.len() * 2;
    if f == 0 || s.mean.len() != f || s.scale.len() != f || !both {
        return Err(Error::Weights(format!(
            "a map's shape doesn't fit its {f} features"
        )));
    }
    Ok(Arc::new(s))
}

/// One of the numbers a table's columns become.
struct Feature {
    name: String,
    /// The column it is of, and whether it is one of many: a value of a
    /// category or a part of a text.
    of: usize,
    part: bool,
}

/// The numbers the columns become, in order.
fn parts(columns: &[Column]) -> Vec<Feature> {
    let mut out = Vec::new();
    for (of, c) in columns.iter().enumerate() {
        let part = c.kind == CATEGORY || c.kind == TEXT;
        let named = features(std::slice::from_ref(c)).into_iter();
        out.extend(named.map(|name| Feature { name, of, part }));
    }
    out
}

/// The places of a direction's weights, those that weigh most first.
fn ranked(weights: &[f32]) -> Vec<usize> {
    let mut by: Vec<(usize, f32)> = weights.iter().map(|w| w.abs()).enumerate().collect();
    by.sort_by(|a, b| b.1.total_cmp(&a.1));
    by.into_iter().map(|(j, _)| j).collect()
}

/// Turns a direction so that the number column that weighs most in it, or
/// else the column, points right or up: right is more spend.
fn turn(weights: &mut [f32], parts: &[Feature]) {
    let by = ranked(weights);
    let number = |j: &&usize| parts.get(**j).is_some_and(|p| !p.part);
    let top = by.iter().take(NAMED_BY).find(number).or(by.first());
    let back = top.and_then(|j| weights.get(*j)).is_some_and(|w| *w < 0.0);
    if back {
        weights.iter_mut().for_each(|w| *w = -*w);
    }
}

/// Names a side of the map by the columns that weigh most in its
/// direction, with a leading "-" for those that point away. A column of a
/// few values is named once, by its value that weighs most.
fn side(weights: &[f32], parts: &[Feature]) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    let mut seen = Vec::new();
    for j in ranked(weights) {
        let (Some(p), Some(&w)) = (parts.get(j), weights.get(j)) else {
            break;
        };
        if w == 0.0 || out.len() == NAMED_BY {
            break;
        }
        if p.part && seen.contains(&p.of) {
            continue;
        }
        seen.push(p.of);
        // Less of one value is better said as more of another.
        let other = parts
            .iter()
            .zip(weights)
            .filter(|(o, v)| w < 0.0 && p.part && o.of == p.of && **v > 0.0)
            .rev()
            .max_by(|a, b| a.1.total_cmp(b.1));
        out.push(match other {
            Some((o, _)) => o.name.clone(),
            None if w < 0.0 => format!("-{}", p.name),
            None => p.name.clone(),
        });
    }
    out
}

/// Some rows on the map: their places in the table, and across and up.
struct Spots {
    rows: Vec<usize>,
    at: Vec<[f32; 2]>,
}

impl Spots {
    /// The share of their spread that lies between the groups of rows with
    /// the same cell in column j: 1 when each group sits on one point, 0
    /// when they all sit around the same middle.
    fn apart(&self, c: &Cells, j: usize) -> f64 {
        #[derive(Default)]
        struct Sum {
            x: f64,
            y: f64,
            n: f64,
        }
        let mut groups: HashMap<&str, Sum> = HashMap::new();
        let mut all = Sum::default();
        let spots = || self.at.iter().map(|[x, y]| (f64::from(*x), f64::from(*y)));
        for ((x, y), i) in spots().zip(&self.rows) {
            let own = c.rows.get(*i).map_or("", |r| cell(r, j));
            for s in [groups.entry(own).or_default(), &mut all] {
                (s.x, s.y, s.n) = (s.x + x, s.y + y, s.n + 1.0);
            }
        }
        let from = |x: f64, y: f64| (x - all.x / all.n).powi(2) + (y - all.y / all.n).powi(2);
        let total: f64 = spots().map(|(x, y)| from(x, y)).sum();
        let between: f64 = groups
            .values()
            .map(|g| g.n * from(g.x / g.n, g.y / g.n))
            .sum();
        if total > 0.0 {
            between / total
        } else {
            0.0
        }
    }

    /// The column of a few values whose values sit most apart, to colour
    /// the spots by, when there is one.
    fn tag(&self, c: &Cells) -> Option<usize> {
        let few = |j: &usize| {
            let values = index(&c.column(*j));
            (2..=MOST_TAGS).contains(&values.len()) && !numbers(&values)
        };
        let scored = (0..c.header.len())
            .filter(few)
            .map(|j| (j, self.apart(c, j)));
        // The first of those as far apart.
        let best = scored.fold(None, |best: Option<(usize, f64)>, s| match best {
            Some(b) if s.1 <= b.1 => Some(b),
            _ => Some(s),
        });
        best.map(|(j, _)| j)
    }
}

/// The columns that say how rows are alike: one of names or codes, nearly
/// one a row, says nothing about it.
fn telling(c: &Cells) -> Vec<usize> {
    let names = |j: &usize| {
        let cells = c.column(*j);
        !numbers(&cells) && index(&cells).len() > c.rows.len() / 2
    };
    (0..c.header.len()).filter(|j| !names(j)).collect()
}

/// What [`map_rows`] makes of a table, beside how every two of a row's
/// numbers vary together.
fn makes(c: &Cells) -> Makes {
    let width = c.read(&telling(c)).width();
    if width > MOST_NUMBERS {
        return Makes::default();
    }
    Makes {
        rows: c.rows.len(),
        width,
        beside: width * width,
        ..Makes::default()
    }
}

/// Draws a table's rows on a map.
fn map_rows(c: &Cells, w: &dyn Watch) -> Result<Learned> {
    let (columns, x) = c.encode(&telling(c));
    let parts = parts(&columns);
    let f = parts.len();
    if f < 2 {
        return table_error(
            "a map needs at least 2 columns that describe the rows, like spend and visits",
        );
    }
    if f > MOST_NUMBERS {
        return table_error(format!("the columns make {f} numbers a row, more than the {MOST_NUMBERS} a map can be drawn from; leave out columns with many different words"));
    }
    go_on(w)?;
    let s = Scaler::fit(&x, f);
    let Directions { weights, shares } = match directions(&x, &s) {
        Ok(d) => d,
        Err(e) => return table_error(format!("the rows can't be drawn: {e}")),
    };
    go_on(w)?;
    let [across, up] = weights.map(|d| {
        let mut d: Vec<f32> = d.into_iter().map(|w| w as f32).collect();
        turn(&mut d, &parts);
        d
    });
    let sides = [side(&across, &parts), side(&up, &parts)];
    let flat = Flat {
        features: f,
        scale: s
            .std
            .iter()
            .map(|s| if *s == 0.0 { 0.0 } else { 1.0 / s })
            .collect(),
        mean: s.mean,
        directions: [across, up].concat(),
    };
    let mut rows = Rand::new(Pcg::new(101, 103)).perm(c.rows.len());
    rows.truncate(MOST_SPOTS);
    rows.sort_unstable();
    let shown: Vec<f32> = rows
        .iter()
        .filter_map(|i| x.get(i * f..(i + 1) * f))
        .flatten()
        .copied()
        .collect();
    let spots = Spots {
        rows,
        at: flat.ask(&shown)?.as_chunks::<2>().0.to_vec(),
    };
    let shown = shares[0] + shares[1];
    w.progress(1, 1);
    Ok(Learned {
        model: Tensors::new().with_shape(serde_json::to_string(&flat)?),
        columns,
        labels: vec!["across".into(), "up".into()],
        accuracy: shown,
        report: report(c, &spots, sides, shown),
        ..Learned::default()
    })
}

/// What the map shows, as a run's report keeps it.
fn report(
    c: &Cells,
    spots: &Spots,
    [across, up]: [Vec<String>; 2],
    shown: f64,
) -> serde_json::Map<String, serde_json::Value> {
    let tag = spots.tag(c);
    let places = spots.rows.iter().zip(&spots.at).map(|(i, [x, y])| {
        let mut spot = json!({"x": f64::from(*x), "y": f64::from(*y)});
        let own = tag.and_then(|j| Some(cell(c.rows.get(*i)?, j)));
        if let Some(own) = own.filter(|v| !v.is_empty()) {
            spot["tag"] = own.into();
        }
        spot
    });
    let mut out = serde_json::Map::new();
    out.insert("kind".into(), "map".into());
    out.insert("examples".into(), c.rows.len().into());
    out.insert("on_training".into(), true.into());
    out.insert("spots".into(), places.collect());
    for (name, side) in [("across", across), ("up", up)] {
        if !side.is_empty() {
            out.insert(name.into(), side.into());
        }
    }
    if let Some(name) = tag.and_then(|j| c.header.get(j)) {
        out.insert("tag".into(), name.clone().into());
    }
    if shown != 0.0 {
        out.insert("shown".into(), shown.into());
    }
    out
}

pub static MAP_ROWS: Learner = Learner {
    how: How::Cells(ByCells {
        learn: map_rows,
        makes,
        keeps: |_| Keeps::Any,
    }),
    build: open,
    merge: None,
    holds_back: false,
};

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;
    use crate::learner::Unwatched;

    fn column(name: &str, values: &[&str]) -> Column {
        Column {
            name: name.into(),
            kind: if values.is_empty() {
                "number"
            } else {
                CATEGORY
            }
            .into(),
            values: values.iter().map(|v| (*v).to_owned()).collect(),
            ..Column::default()
        }
    }

    #[test]
    fn a_side_names_a_category_once() {
        let of = parts(&[column("spend", &[]), column("plan", &["a", "b", "c"])]);
        // Less of a is more of c.
        let mut w = [0.3, -0.8, 0.1, 0.5];
        assert_eq!(side(&w, &of), ["plan=c", "spend"]);
        turn(&mut w, &of);
        assert_eq!(w[0], 0.3);
        let mut w = [-0.3, 0.8, 0.0, 0.0];
        assert_eq!(side(&w, &of), ["plan=a", "-spend"]);
        turn(&mut w, &of);
        assert_eq!(w, [0.3, -0.8, 0.0, 0.0]);
        assert_eq!(side(&w, &of), ["-plan=a", "spend"]);
    }

    #[test]
    fn says_what_a_table_lacks() {
        let c = Cells {
            header: vec!["spend".into()],
            rows: (0..20).map(|i| [i.to_string()]).collect(),
            ..Cells::default()
        };
        assert_eq!(
            map_rows(&c, &Unwatched).unwrap_err().to_string(),
            "this table doesn't fit: a map needs at least 2 columns that describe the rows, like spend and visits"
        );
    }
}
