// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! What the training page draws of a table's run, step by step, from the
//! run's own rows and model: what it read, how it split them, and pictures
//! of how its kind of model learned (Go's story.go).

use mimir_arch::kinds::auto;
use mimir_arch::{Data, Module, Tensors};
use mimir_data::gomath;
use mimir_data::schema::{Column, CATEGORY, KEY, NUMBER, TEXT, YES_NO};
use serde_json::Value;

use crate::recommend::family_of;
use crate::report::{
    Story, StoryClue, StoryColumn, StoryMap, StoryNode, StoryPoint, StoryRow, StoryTree,
    StoryWeight,
};
use crate::score::argmax;

/// How many rows a story follows, how many the drawn trees' nodes are
/// counted on, and how many the map places.
const EXAMPLES: usize = 6;
const COUNTED: usize = 2000;
const POINTS: usize = 150;
/// How many levels of a tree are drawn, and of a forest's.
const DEPTH: usize = 3;
const FOREST_DEPTH: usize = 2;
/// The most weights and clues a story tells.
const WEIGHTS: usize = 8;
const CLUES: usize = 4;
/// The rows the map's two columns are picked on.
const MAPPED: usize = 500;

/// What a story is told from.
pub(crate) struct Told<'a> {
    /// The real rows it learned from.
    pub data: &'a Data,
    /// The answers are numbers.
    pub number: bool,
    pub columns: &'a [Column],
    pub labels: &'a [String],
    /// How many rows were kept aside, and the date column they are the
    /// latest by.
    pub kept: usize,
    pub kept_by: &'a str,
    /// The name of its kind of model, what the kind made, and that opened.
    pub kind: &'a str,
    pub made: &'a Tensors,
    pub model: &'a dyn Module,
}

/// Tells the story of a table's run; None when it isn't one that can be
/// drawn.
pub(crate) fn story(t: &Told<'_>) -> Option<Story> {
    let d = t.data;
    let width: usize = t.columns.iter().map(Column::width).sum();
    let first = t.labels.first()?;
    if d.rows() == 0 || width != d.features {
        return None;
    }
    let mut s = Story {
        rows: d.rows(),
        kept: t.kept,
        kept_by: t.kept_by.to_owned(),
        family: family(t.kind, t.made.shape().unwrap_or_default()),
        columns: t
            .columns
            .iter()
            .map(|c| StoryColumn {
                name: c.name.clone(),
                kind: c.kind.clone(),
            })
            .collect(),
        ..Story::default()
    };
    if t.number {
        s.answer.clone_from(first);
        s.mean = d.values().iter().sum::<f64>() / d.rows() as f64;
    } else {
        s.labels = t.labels.to_vec();
        s.shares = shares(d, t.labels.len());
        // The pictures follow the rarer answer of two, which is usually
        // the one people care about; of more, the first.
        s.focus = match s.shares.as_slice() {
            [a, b] => usize::from(a >= b),
            _ => 0,
        };
    }
    let look = Look {
        told: t,
        focus: s.focus,
        places: places(t.columns),
    };
    let count = spread(d.rows(), COUNTED);
    let examples = look.examples(&count);
    let guesses = look.guesses(&rows_of(d, &examples));
    s.examples = examples
        .iter()
        .enumerate()
        .map(|(k, &i)| StoryRow {
            cells: cells(d.row(i), t.columns),
            answer: look.answer(i),
            guess: guesses
                .as_ref()
                .and_then(|g| g.get(k))
                .copied()
                .unwrap_or(0.0),
        })
        .collect();
    if let Some(trees) = Trees::read(t.made) {
        s.trees = trees.count;
        let (draw, depth) = if s.family == "forest" {
            (5, FOREST_DEPTH)
        } else {
            (2, DEPTH)
        };
        s.drawn = trees
            .roots
            .iter()
            .take(draw)
            .map(|&root| look.draw(&trees, root, depth, &count, &examples))
            .collect();
    } else if t.made.has("Weight") && t.made.has("Bias") && !t.made.has("Support") {
        s.weights = look.weights();
    }
    match s.family.as_str() {
        "knn" | "svm" => s.map = look.map(&count),
        "bayes" if !t.number => {
            if let Some(&i) = examples.first() {
                s.clues = look.clues(&count, i);
            }
        }
        _ => {}
    }
    Some(s)
}

/// The kind of table model kept, by the name the web app knows; empty for
/// others.
fn family(kind: &str, shape: &str) -> String {
    if let Some(p) = auto::pick_of(shape) {
        return p.family;
    }
    if mimir_arch::lookup(kind).is_some_and(|a| a.rival) {
        // Its trees; a network kept in their place has no story.
        return "boost".into();
    }
    family_of(kind).to_owned()
}

/// The share of the rows with each of k answers.
fn shares(d: &Data, k: usize) -> Vec<f64> {
    let mut counts = vec![0.0; k];
    for l in d.labels() {
        if let Some(n) = counts.get_mut(l) {
            *n += 1.0;
        }
    }
    counts.iter().map(|n| n / d.rows().max(1) as f64).collect()
}

/// Up to n places of rows, evenly, in order.
fn spread(rows: usize, n: usize) -> Vec<usize> {
    let n = n.min(rows);
    (0..n).map(|k| k * rows / n).collect()
}

/// The rows at these places, end to end.
fn rows_of(d: &Data, rows: &[usize]) -> Vec<f32> {
    rows.iter().flat_map(|&i| d.row(i)).copied().collect()
}

/// Where a column's numbers are in a row.
#[derive(Clone, Copy)]
struct Place {
    /// Which column, and the first of its numbers.
    column: usize,
    from: usize,
}

/// The place of each of a row's numbers.
fn places(cols: &[Column]) -> Vec<Place> {
    let mut out: Vec<Place> = Vec::new();
    for (column, c) in cols.iter().enumerate() {
        let from = out.len();
        out.extend((0..c.width()).map(|_| Place { column, from }));
    }
    out
}

/// A row's numbers back as the cells people wrote, one per column; text
/// and dates read as "…".
fn cells(row: &[f32], cols: &[Column]) -> Vec<String> {
    let mut rest = row;
    cols.iter()
        .map(|c| {
            let (own, more) = rest.split_at_checked(c.width()).unwrap_or((rest, &[]));
            rest = more;
            cell(own, c)
        })
        .collect()
}

fn cell(own: &[f32], c: &Column) -> String {
    let at = |i: usize| own.get(i).copied().unwrap_or(0.0);
    if c.blank && at(1) > 0.5 {
        return String::new();
    }
    match c.kind.as_str() {
        NUMBER => number(f64::from(at(0))),
        YES_NO if at(0) > 0.5 => "yes".into(),
        YES_NO => "no".into(),
        CATEGORY => value_of(own)
            .and_then(|j| c.values.get(j).cloned())
            .unwrap_or_default(),
        KEY => c.values.get(at(0) as usize).cloned().unwrap_or_default(),
        _ => "…".into(),
    }
}

/// Which of a category's values its numbers say; None when it is missing.
fn value_of(own: &[f32]) -> Option<usize> {
    own.iter().rposition(|&v| v > 0.5)
}

/// A number with up to 6 digits, as Go's `%.6g` writes it.
fn number(v: f64) -> String {
    if v.is_nan() {
        return String::new();
    }
    // Rounded to 6 digits, its shortest form is those.
    gomath::g(format!("{v:.5e}").parse().unwrap_or(v))
}

/// A run's rows and model, as the pictures look at them.
struct Look<'a> {
    told: &'a Told<'a>,
    /// The answer the pictures follow.
    focus: usize,
    places: Vec<Place>,
}

impl Look<'_> {
    fn column(&self, feature: usize) -> Option<(&Column, usize)> {
        let p = self.places.get(feature)?;
        Some((self.told.columns.get(p.column)?, feature - p.from))
    }

    /// Whether row i has the answer the pictures follow.
    fn focused(&self, i: usize) -> bool {
        let y = self.told.data.y.get(i).copied().unwrap_or(-1.0);
        y >= 0.0 && y as usize == self.focus
    }

    /// Row i's answer as the pictures read it.
    fn value(&self, i: usize) -> f64 {
        if self.told.number {
            f64::from(self.told.data.y.get(i).copied().unwrap_or_default())
        } else {
            f64::from(u8::from(self.focused(i)))
        }
    }

    /// Row i's answer in words.
    fn answer(&self, i: usize) -> String {
        let y = self.told.data.y.get(i).copied().unwrap_or(-1.0);
        if self.told.number {
            number(f64::from(y))
        } else if y >= 0.0 {
            self.told
                .labels
                .get(y as usize)
                .cloned()
                .unwrap_or_default()
        } else {
            String::new()
        }
    }

    /// The rows the pictures follow. They follow the first closely, so it
    /// is one with the focus answer when there is one.
    fn examples(&self, count: &[usize]) -> Vec<usize> {
        let mut out = spread(self.told.data.rows(), EXAMPLES);
        let focused = |&i: &usize| self.focused(i);
        if !self.told.number && !out.first().is_none_or(focused) {
            let one = count
                .iter()
                .copied()
                .find(|i| focused(i) && !out.contains(i));
            if let (Some(first), Some(i)) = (out.first_mut(), one) {
                *first = i;
            }
        }
        out
    }

    /// The model's answers for rows laid end to end: the chance of the
    /// focus answer, or the number.
    fn guesses(&self, x: &[f32]) -> Option<Vec<f64>> {
        let out = self.told.model.ask(x).ok()?;
        let guess = |o: &[f32]| match o {
            [one] if self.told.number => f64::from(*one),
            // How much likelier answer 1 is than 0, as a logarithm.
            [one] => {
                let p = 1.0 / (1.0 + (-f64::from(*one)).exp());
                if self.focus == 1 {
                    p
                } else {
                    1.0 - p
                }
            }
            all => {
                let top = f64::from(all.get(argmax(all)).copied().unwrap_or_default());
                let sum: f64 = all.iter().map(|&v| (f64::from(v) - top).exp()).sum();
                let own = all.get(self.focus).map(|&v| (f64::from(v) - top).exp());
                own.unwrap_or(0.0) / sum
            }
        };
        let width = self.told.model.answers().max(1);
        Some(out.chunks_exact(width).map(guess).collect())
    }

    /// Draws the top of the tree at root, with how many of the rows in
    /// count reach each of its nodes, and where the examples end.
    fn draw(
        &self,
        trees: &Trees,
        root: usize,
        depth: usize,
        count: &[usize],
        examples: &[usize],
    ) -> StoryTree {
        let mut t = Drawn::default();
        t.grow(self, trees, root, depth);
        let mut sums = vec![0.0; t.nodes.len()];
        for &i in count {
            let value = self.value(i);
            t.walk(self.told.data.row(i), |k, n| {
                n.rows += 1;
                if let Some(s) = sums.get_mut(k) {
                    *s += value;
                }
            });
        }
        for (n, sum) in t.nodes.iter_mut().zip(sums) {
            if n.rows > 0 {
                n.value = sum / n.rows as f64;
            }
        }
        let paths = examples
            .iter()
            .map(|&i| t.walk(self.told.data.row(i), |_, _| {}))
            .collect();
        StoryTree {
            nodes: t.nodes,
            paths,
        }
    }

    /// Each column's pull on the answer, the biggest first: its weight
    /// times how much it usually varies, so columns in different units
    /// compare. A category's values each get their own.
    fn weights(&self) -> Vec<StoryWeight> {
        let d = self.told.data;
        let Ok(all) = self.told.made.floats("Weight") else {
            return Vec::new();
        };
        let outputs = all.len().checked_div(d.features).unwrap_or(0);
        let one = outputs == 1 && !self.told.number;
        // One output says how likely the second answer is.
        let sign = if one && self.focus == 0 { -1.0 } else { 1.0 };
        let row = if self.told.number || one {
            0
        } else {
            self.output()
        };
        let own = all.iter().skip(row * d.features).take(d.features);
        let (_, std) = averages(d);
        let mut out: Vec<StoryWeight> = own
            .zip(&std)
            .enumerate()
            .filter_map(|(f, (&w, &std))| self.weight(f, sign * f64::from(w), std))
            .filter(|w| w.weight != 0.0 && !w.weight.is_nan())
            .collect();
        out.sort_by(|a, b| b.weight.abs().total_cmp(&a.weight.abs()));
        out.truncate(WEIGHTS);
        out
    }

    /// The model's output for the focus answer: it has none for answers
    /// it never saw.
    fn output(&self) -> usize {
        let shape = self.told.made.shape().unwrap_or_default();
        let shape: Value = serde_json::from_str(shape).unwrap_or_default();
        let seen = shape.get("Seen").and_then(Value::as_array);
        let place = seen.and_then(|s| {
            s.iter()
                .position(|v| v.as_u64() == u64::try_from(self.focus).ok())
        });
        place.unwrap_or(self.focus)
    }

    /// The pull of one of a row's numbers, which varies by std; None for
    /// one no person would know, such as a word's.
    fn weight(&self, f: usize, weight: f64, std: f64) -> Option<StoryWeight> {
        let (c, at) = self.column(f)?;
        let mut w = StoryWeight {
            column: c.name.clone(),
            weight,
            ..StoryWeight::default()
        };
        match c.kind.as_str() {
            NUMBER | YES_NO if at > 0 => return None, // that the cell is empty
            NUMBER => {
                w.weight *= std;
                w.per = number(std);
            }
            CATEGORY => w.value = c.values.get(at).cloned().unwrap_or_default(),
            YES_NO => w.value = "yes".into(),
            TEXT => return None,
            _ => {}
        }
        Some(w)
    }

    /// Places rows on the two number columns the model leans on most:
    /// those whose values, moved between rows, hurt its answers most.
    fn map(&self, rows: &[usize]) -> Option<StoryMap> {
        let d = self.told.data;
        let rows = rows.get(..MAPPED.min(rows.len()))?;
        let miss = |x: &[f32]| -> Option<f64> {
            let g = self.guesses(x)?;
            let off = g.iter().zip(rows).map(|(g, &i)| g - self.value(i));
            let sum: f64 = off.map(|e| e * e).sum();
            (!sum.is_nan()).then_some(sum)
        };
        let sample = d.take(rows);
        let base = miss(&sample.x)?;
        let mut picks: Vec<(usize, f64)> = Vec::new();
        for f in 0..d.features {
            if !self
                .column(f)
                .is_some_and(|(c, at)| c.kind == NUMBER && at == 0)
            {
                continue;
            }
            // Each row takes the value of one far from it.
            let mut moved = sample.x.clone();
            for (r, row) in moved.chunks_exact_mut(d.features).enumerate() {
                let from = sample.row((r * 7919) % rows.len());
                if let (Some(to), Some(&v)) = (row.get_mut(f), from.get(f)) {
                    *to = v;
                }
            }
            if let Some(hurt) = miss(&moved) {
                picks.push((f, hurt - base));
            }
        }
        picks.sort_by(|a, b| b.1.total_cmp(&a.1));
        let [(fx, _), (fy, _), ..] = *picks else {
            return None;
        };
        let name = |f| self.column(f).map(|(c, _)| c.name.clone());
        let point = |&i: &usize| {
            let at = |f: usize| d.row(i).get(f).copied().map(f64::from);
            let (x, y) = (at(fx)?, at(fy)?);
            let a = self.value(i);
            (!x.is_nan() && !y.is_nan()).then_some(StoryPoint { x, y, a })
        };
        Some(StoryMap {
            x: name(fx)?,
            y: name(fy)?,
            points: rows.iter().take(POINTS).filter_map(point).collect(),
        })
    }

    /// How much each of a row's values changes the chance of the focus
    /// answer in the rows it learned from: the share with it among rows
    /// like this one, over the share in all; the strongest first.
    fn clues(&self, rows: &[usize], example: usize) -> Vec<StoryClue> {
        let d = self.told.data;
        let share = |rows: &[usize]| {
            let hits = rows.iter().filter(|&&i| self.focused(i)).count();
            hits as f64 / rows.len().max(1) as f64
        };
        let base = share(rows);
        if base == 0.0 {
            return Vec::new();
        }
        let (mean, _) = averages(d);
        let mut out = Vec::new();
        let mut at = 0;
        for c in self.told.columns {
            let own = at..at + c.width();
            at = own.end;
            let read = |i: usize| d.row(i).get(own.clone()).unwrap_or_default();
            let first = |i: usize| f64::from(read(i).first().copied().unwrap_or(f32::NAN));
            let mean = mean.get(own.start).copied().unwrap_or_default();
            let value = cell(read(example), c);
            let above = first(example) > mean;
            let (clue, like): (_, Vec<usize>) = match c.kind.as_str() {
                NUMBER if !value.is_empty() => (
                    StoryClue {
                        value,
                        above,
                        mean: number(mean),
                        ..StoryClue::default()
                    },
                    // One with no value counts as below the average.
                    rows.iter()
                        .copied()
                        .filter(|&i| (first(i) > mean) == above)
                        .collect(),
                ),
                YES_NO | CATEGORY if !value.is_empty() => (
                    StoryClue {
                        value: value.clone(),
                        ..StoryClue::default()
                    },
                    rows.iter()
                        .copied()
                        .filter(|&i| cell(read(i), c) == value)
                        .collect(),
                ),
                _ => continue,
            };
            if like.len() >= 5 {
                out.push(StoryClue {
                    column: c.name.clone(),
                    times: share(&like) / base,
                    ..clue
                });
            }
        }
        let strength = |c: &StoryClue| (c.times + 1e-9).ln().abs();
        out.sort_by(|a, b| strength(b).total_cmp(&strength(a)));
        out.truncate(CLUES);
        out
    }
}

/// Each number's average and spread over the rows, missing ones left out.
fn averages(d: &Data) -> (Vec<f64>, Vec<f64>) {
    let (mut mean, mut std) = (vec![0.0; d.features], vec![0.0; d.features]);
    let mut n = vec![0.0f64; d.features];
    let all = || d.x.chunks_exact(d.features.max(1));
    for row in all() {
        for ((m, n), &v) in mean.iter_mut().zip(&mut n).zip(row) {
            if !v.is_nan() {
                *m += f64::from(v);
                *n += 1.0;
            }
        }
    }
    for (m, n) in mean.iter_mut().zip(&n) {
        *m /= n.max(1.0);
    }
    for row in all() {
        for ((s, m), &v) in std.iter_mut().zip(&mean).zip(row) {
            if !v.is_nan() {
                *s += (f64::from(v) - m).powi(2);
            }
        }
    }
    for (s, n) in std.iter_mut().zip(&n) {
        *s = (*s / n.max(1.0)).sqrt();
    }
    (mean, std)
}

/// The nodes of a tree model, as its file keeps them: each one's feature
/// and threshold, and the nodes a row goes on to. A node that goes on to
/// itself is an end.
struct Trees {
    count: usize,
    roots: Vec<usize>,
    feature: Vec<usize>,
    threshold: Vec<f32>,
    left: Vec<usize>,
    right: Vec<usize>,
    missing: Vec<usize>,
    /// Where a node that asks for a category's value has its answers in
    /// `sent`, 1 for a value that goes left, and how many values.
    offset: Vec<usize>,
    size: Vec<usize>,
    sent: Vec<usize>,
    /// How many numbers a row has. Past them, a node's feature is one of
    /// these categories, by the first of its numbers.
    features: usize,
    categories: Vec<usize>,
}

impl Trees {
    /// Reads the trees made holds; None when it holds something else.
    fn read(made: &Tensors) -> Option<Trees> {
        let shape: Value = serde_json::from_str(made.shape()?).ok()?;
        // A search keeps the shape of what it picked inside its own.
        let shape = shape.get("tree").unwrap_or(&shape);
        let size = |v: &Value| usize::try_from(v.as_u64()?).ok();
        let ints = |name: &str| -> Option<Vec<usize>> {
            let all = made.ints(name).ok()?;
            Some(
                all.iter()
                    .map(|&v| usize::try_from(v).unwrap_or(usize::MAX))
                    .collect(),
            )
        };
        let maybe = |name: &str| ints(name).unwrap_or_default();
        let categories = shape.get("Categories").and_then(Value::as_array);
        Some(Trees {
            count: size(shape.get("Trees")?)?,
            roots: ints("Roots")?,
            feature: ints("Feature")?,
            threshold: made.floats("Threshold").ok()?,
            left: ints("Left")?,
            right: ints("Right")?,
            missing: ints("Missing")?,
            offset: maybe("Cat.Offset"),
            size: maybe("Cat.Size"),
            sent: maybe("Cat.Left"),
            features: size(shape.get("Features")?)?,
            categories: categories
                .into_iter()
                .flatten()
                .filter_map(|c| size(c.get("feature")?))
                .collect(),
        })
    }
}

/// What a drawn node asks of a row.
enum Ask {
    /// Whether this number is at most a threshold.
    AtMost(usize, f32),
    /// Whether the category whose numbers start here has one of the values
    /// marked.
    Among(usize, Vec<bool>),
}

/// The question at a node, and the drawn node a row goes on to: left when
/// the answer is yes, and one with nothing there where the last says.
struct Fork {
    ask: Ask,
    left: usize,
    right: usize,
    missing: usize,
}

/// The top of a tree, as a story keeps it, with what sends rows down it.
#[derive(Default)]
struct Drawn {
    nodes: Vec<StoryNode>,
    forks: Vec<Option<Fork>>,
}

impl Drawn {
    /// Draws a node and what is below it, depth levels more; one deeper is
    /// drawn as an end. Returns its place.
    fn grow(&mut self, look: &Look<'_>, trees: &Trees, node: usize, depth: usize) -> usize {
        let k = self.nodes.len();
        self.nodes.push(StoryNode {
            left: -1,
            right: -1,
            ..StoryNode::default()
        });
        self.forks.push(None);
        let next = |v: &[usize]| v.get(node).copied();
        let (Some(left), Some(right)) = (next(&trees.left), next(&trees.right)) else {
            return k;
        };
        if left == node || depth == 0 {
            return k;
        }
        let Some((asked, ask)) = question(look, trees, node) else {
            return k;
        };
        let missing_left = next(&trees.missing) == Some(left);
        let left = self.grow(look, trees, left, depth - 1);
        let right = self.grow(look, trees, right, depth - 1);
        let to = |k: usize| i64::try_from(k).unwrap_or(-1);
        if let (Some(n), Some(f)) = (self.nodes.get_mut(k), self.forks.get_mut(k)) {
            *n = StoryNode {
                left: to(left),
                right: to(right),
                ..asked
            };
            *f = Some(Fork {
                ask,
                left,
                right,
                missing: if missing_left { left } else { right },
            });
        }
        k
    }

    /// Sends a row down, telling each node it passes, and returns where it
    /// ends.
    fn walk(&mut self, row: &[f32], mut at: impl FnMut(usize, &mut StoryNode)) -> usize {
        let mut k = 0;
        loop {
            if let Some(n) = self.nodes.get_mut(k) {
                at(k, n);
            }
            let Some(Some(f)) = self.forks.get(k) else {
                return k;
            };
            let yes = match &f.ask {
                Ask::AtMost(i, most) => {
                    let v = row.get(*i).copied().unwrap_or(f32::NAN);
                    (!v.is_nan()).then_some(v <= *most)
                }
                Ask::Among(from, set) => {
                    let own = row.iter().skip(*from).take(set.len());
                    let own: Vec<f32> = own.copied().collect();
                    value_of(&own).map(|j| set.get(j).copied().unwrap_or(false))
                }
            };
            k = match yes {
                Some(true) => f.left,
                Some(false) => f.right,
                None => f.missing,
            };
        }
    }
}

/// What a node asks, in words and for rows; None when it can't be told.
fn question(look: &Look<'_>, trees: &Trees, node: usize) -> Option<(StoryNode, Ask)> {
    let feature = *trees.feature.get(node)?;
    let threshold = *trees.threshold.get(node)?;
    let size = trees.size.get(node).copied().unwrap_or(0);
    let mut n = StoryNode::default();
    if size > 0 {
        let first = *trees.categories.get(feature.checked_sub(trees.features)?)?;
        let (c, _) = look.column(first)?;
        let from = *trees.offset.get(node)?;
        let sent = trees.sent.get(from..from.checked_add(size)?)?;
        let set: Vec<bool> = sent.iter().map(|&v| v == 1).collect();
        n.column.clone_from(&c.name);
        let named = c.values.iter().zip(&set).filter(|(_, &left)| left);
        n.any_of = named.map(|(v, _)| v.clone()).collect();
        return Some((n, Ask::Among(first, set)));
    }
    let (c, at) = look.column(feature)?;
    n.column.clone_from(&c.name);
    n.at = f64::from(threshold);
    if c.blank && at > 0 {
        n.is = "empty".into();
    }
    if c.kind == CATEGORY {
        // One value's own number: at most a half goes left, so "not this
        // value".
        n.is = c.values.get(at)?.clone();
    }
    Some((n, Ask::AtMost(feature, threshold)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn numbers_have_six_digits() {
        for (v, want) in [
            (0.1 + 0.2, "0.3"),
            (1234.5678, "1234.57"),
            (100_000.0, "100000"),
            (1_000_000.0, "1e+06"),
            (-0.000_012_345_678, "-1.23457e-05"),
            (0.0, "0"),
            (f64::NAN, ""),
        ] {
            assert_eq!(number(v), want);
        }
    }
}
