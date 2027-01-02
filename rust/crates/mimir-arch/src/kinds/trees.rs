// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! Trees: boosted ones and forests.
//!
//! Boosted trees grow on the GPU this program computes on, when there is
//! one and it takes the table; the processor grows the rest, and all of a
//! table the GPU failed on.
//!
//! How much memory trees take can't be told from a table: rows that say
//! little about their answers grow trees a hundred times as large as clean
//! ones, and every answer adds to each node. So whoever teaches says how much
//! room there is for the model ([`Inputs::room`]), and trees that might not
//! fit in it are judged by the first few of them. Those that fit are grown as
//! they always were.

use ferrostat::engine::{default_device, Device};
use ferrostat::linalg::Matrix;
use ferrostat::ml::{
    Category, FittedGradientBoostingClassifier, FittedGradientBoostingRegressor,
    FittedRandomForestClassifier, FittedRandomForestRegressor, GradientBoostingClassifier,
    GradientBoostingRegressor, Loss, RandomForestClassifier, RandomForestRegressor, Restore,
};
use ferrostat::random::Rng;
use mimir_data::schema::{Column, CATEGORY};
use serde_json::Value;

use super::auto::blended;
use super::fitted::{keep, table, Seen};
use crate::error::{Error, Result};
use crate::learner::{
    go_on, tended, Data, How, Inputs, Learner, Made, Quiet, Task, Watch, HOLD_BACK,
};
use crate::rules;
use crate::tensors::Tensors;

/// The most trees boosting grows; it stops sooner once the rows held back
/// stop improving.
pub const MOST_TREES: usize = 1000;
/// How many trees may go by without the held-back rows improving.
const PATIENCE: usize = 50;
/// As many rows as each boosted tree learns from in full: on a bigger
/// table each learns from a random half, which halves the time and costs
/// no accuracy on so many.
const ALL_ROWS: usize = 200_000;
/// A GPU grows the trees of tables with more rows than this. ferrostat
/// leaves smaller ones to the processor, which is as quick there.
const GPU_ROWS: usize = 1 << 14;
/// The deepest trees a GPU grows, and the most categories it tells apart.
const GPU_DEPTH: usize = 7;
const GPU_CLASSES: usize = 32;
/// The Tweedie power for amounts: midway between Poisson counts and
/// amounts that are never 0.
const COUNT_POWER: f64 = 1.5;
/// How many trees a forest grows.
const FOREST_TREES: usize = 200;
/// About the most leaves one tree of a forest has.
const FOREST_LEAVES: usize = 20_000;
/// The most values a category column may have for trees to read it as one.
const MOST_VALUES: usize = 255;
/// How many rounds of boosting, and how many trees of a forest, tell how large
/// the others will be.
const FIRST_ROUNDS: usize = 10;
const FIRST_TREES: usize = 4;
/// How many rounds, times the share of each that is used, learn all there is
/// to learn. ferrostat chooses the shape of its trees the same way whether
/// there may be this many or more, and otherwise for fewer.
const ENOUGH: f64 = 30.0;
/// The largest share of each tree that is used to make up for fewer of them.
const FASTEST: f64 = 0.3;
/// About how many nodes a tree usually has at most when there are more answers
/// than two or it asks of categories, and how many rounds these learn all in.
const USUAL: usize = 50;
const LEARNED: usize = 300;
/// The leaves of the first trees hold lines, which take as much again in the
/// file: those of this many rounds, times the share of each that is used.
const LINED: f64 = 3.0;

/// About how many bytes trees take at most while they are made into a model,
/// kept and opened again, which is when they take most: a few copies of what
/// ferrostat's file holds of them, and something for each node. Measured, on
/// trees of 2 to 200 answers.
fn taken(nodes: usize, file: usize) -> usize {
    nodes
        .saturating_mul(55)
        .saturating_add(file.saturating_mul(6))
}

/// The same for boosted trees that grow for so many rounds on a table of so
/// many rows, at the most that is usual.
pub fn boosted_take(rounds: usize, rows: usize, answers: usize, folded: Folded) -> usize {
    let values = valued(answers);
    let trees = values.saturating_mul(rounds.min(LEARNED));
    let nodes = USUAL.min(rows.saturating_mul(2)).saturating_mul(trees);
    let node = filed(values) + folded.filed();
    let least = boosted_least(rounds, rows, answers, folded);
    least.max(taken(nodes, nodes.saturating_mul(node)))
}

/// What full trees of one value take that grow for so many rounds.
fn full_trees(rounds: usize, rows: usize) -> usize {
    let nodes = full(OURS.depth).min(rows.saturating_mul(2));
    let nodes = nodes.saturating_mul(rounds);
    taken(nodes, nodes.saturating_mul(filed(1)))
}

/// How much of that to have at least: with room for all rounds of one tree for a
/// number, or for as many of one tree for all answers as learn most of what
/// there is to learn, trees make do.
pub fn boosted_least(rounds: usize, rows: usize, answers: usize, folded: Folded) -> usize {
    let few = ENOUGH / FASTEST + LINED / OURS.rate;
    let nodes = full(OURS.depth).min(rows.saturating_mul(2));
    let nodes = nodes.saturating_mul(few as usize);
    let node = filed(valued(answers)) + folded.filed();
    full_trees(rounds, rows).max(taken(nodes, nodes.saturating_mul(node)))
}

/// How many times less boosted trees take while they grow: a node is small then,
/// for it holds no more than it needs, and only a leaf has values.
pub fn grown_less(answers: usize, folded: Folded) -> usize {
    let answers = valued(answers);
    let held = 85 + 4 * answers;
    (taken(1, filed(answers) + folded.filed()) / held).max(1)
}

/// The most a forest usually takes, whose trees may have a leaf for every few
/// rows.
pub fn forest_take(rows: usize, answers: usize) -> usize {
    let nodes = most_nodes(rows, forest_leaf(rows)).saturating_mul(FOREST_TREES);
    taken(nodes, nodes.saturating_mul(filed(answers)))
}

/// How many nodes a tree of this depth has at most.
fn full(depth: usize) -> usize {
    (2usize << depth.min(30)) - 1
}

/// How many nodes a tree has at most whose leaves each hold at least leaf of
/// so many rows: a leaf for each time that goes, and fewer splits than leaves.
fn most_nodes(rows: usize, leaf: usize) -> usize {
    2 * rows / leaf.max(1) + 1
}

/// The bytes ferrostat's file has for one node: what it asks, and its values.
fn filed(answers: usize) -> usize {
    32 + 4 * answers.max(1)
}

/// How many answers boosted trees have a value for: a number is one, and so
/// is yes or no.
fn valued(answers: usize) -> usize {
    match answers {
        0..=2 => 1,
        answers => answers,
    }
}

/// How many trees a model has, and about how many bytes each of them takes.
fn measured(made: &Made) -> Result<(usize, usize)> {
    let shape: Value = serde_json::from_str(made.shape().unwrap_or_default())?;
    let count = |of: &Value, name: &str| {
        let n = of.get(name).and_then(Value::as_u64);
        n.and_then(|n| usize::try_from(n).ok()).unwrap_or(0)
    };
    let (trees, nodes) = (count(&shape, "Trees").max(1), count(&shape, "Nodes"));
    // What ferrostat's file has of them beside what is kept of it (see [`keep`]).
    let whole = shape.get("Categories").and_then(Value::as_array);
    let values = whole
        .into_iter()
        .flatten()
        .map(|c| stepped(count(c, "width")));
    let asked = match made.tensors.get("Cat.Size") {
        Some(sizes) => sizes.ints()?.iter().filter(|n| **n > 0).count(),
        None => 0,
    };
    let more = 6 * nodes + asked * values.sum::<usize>();
    let file = made.bytes().saturating_add(more);
    Ok((trees, taken(nodes, file).div_ceil(trees)))
}

/// How many values ferrostat's file has room for of a column that has so many.
fn stepped(values: usize) -> usize {
    values.next_multiple_of(64)
}

/// The category columns of cols as trees read them: each one's run of
/// yes-or-no numbers, one per value, split on as one column. None when the
/// columns aren't those of the numbers.
fn categories(cols: &[Column], features: usize) -> Vec<Category> {
    if cols.iter().map(Column::width).sum::<usize>() != features {
        return Vec::new();
    }
    let mut out = Vec::new();
    let mut at = 0;
    for c in cols {
        let w = c.width();
        if read_whole(c) {
            out.push(Category::one_hot(at, w));
        }
        at += w;
    }
    out
}

/// Whether trees read this column's numbers as one: which of a few values a
/// category has.
fn read_whole(c: &Column) -> bool {
    c.kind == CATEGORY && (2..=MOST_VALUES).contains(&c.width())
}

/// The columns of a table that trees read as one each, though every value of
/// theirs is a number of its own: categories.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Folded {
    /// How many of the numbers trees don't see for themselves: all but one of
    /// each such column.
    pub numbers: usize,
    /// How many values ferrostat's file has room for of all these columns.
    pub values: usize,
}

impl Folded {
    /// Those of these columns.
    pub fn of(cols: &[Column]) -> Folded {
        let whole = cols.iter().filter(|c| read_whole(c));
        whole.fold(Folded::default(), |all, c| all.and(c.width()))
    }

    /// These, and one of so many values.
    pub fn and(self, values: usize) -> Folded {
        if !(2..=MOST_VALUES).contains(&values) {
            return self;
        }
        Folded {
            numbers: self.numbers + values - 1,
            values: self.values + stepped(values),
        }
    }

    /// The bytes that file has for a node on top of [`filed`], if all that ask
    /// something ask it of one of these columns, which are half of all nodes: it
    /// says for the values of every one of these columns whether they go left,
    /// and once more for those of the one that is asked about.
    fn filed(self) -> usize {
        (self.values + 4 * self.values.min(MOST_VALUES + 1)) / 2
    }
}

/// How a booster grows its trees.
#[derive(Clone, Copy)]
pub(super) struct Settings {
    /// How much of what each tree learned is used.
    pub rate: f64,
    /// The most splits between a tree's root and a leaf.
    pub depth: usize,
    /// About the fewest rows a leaf may hold.
    pub leaf: f64,
    /// How much leaf values are held down.
    pub l2: f64,
    /// The share of the rows, and of the columns, each tree sees.
    pub rows: f64,
    pub cols: f64,
    /// Part the rows held back by.
    pub seed: u64,
    /// The most trees, and how many may go by without the held-back rows
    /// improving.
    pub trees: usize,
    pub patience: usize,
}

/// This server's own way of boosting.
pub(super) const OURS: Settings = Settings {
    rate: 0.05,
    depth: 6,
    leaf: 5.0,
    l2: 1.0,
    rows: 1.0,
    cols: 1.0,
    seed: 7,
    trees: MOST_TREES,
    patience: PATIENCE,
};

/// Shallow trees, for outcomes as noisy as whether a deal closes: deep ones
/// learn the noise first.
pub(super) const SHALLOW: Settings = Settings {
    leaf: 20.0,
    depth: 4,
    patience: 200,
    ..OURS
};

/// XGBoost's.
const XGBOOSTS: Settings = Settings {
    rate: 0.3,
    leaf: 0.0,
    ..OURS
};

/// Sets a booster up as Boost says.
macro_rules! set_up {
    ($m:expr, $b:expr) => {{
        let s = $b.settings;
        let mut m = $m
            .categorical(&$b.categories)
            .learning_rate(s.rate)
            .max_depth(s.depth)
            .min_child_weight($b.weight)
            .lambda(s.l2)
            .subsample($b.share())
            .colsample_bytree(s.cols)
            .device($b.device);
        if !$b.ways.is_empty() {
            m = m.monotone(&$b.ways);
        }
        if $b.held.is_some() {
            m = m.early_stopping(s.patience);
        }
        if $b.plain {
            m = m.linear_leaves(false);
        }
        m
    }};
}

/// Fits a booster to the rows, with its group's when it has one.
macro_rules! fit {
    ($m:expr, $b:expr, $of:expr, $answers:ident) => {{
        let mut rng = Rng::seed_from_u64(1);
        let (x, y) = ($b.train.matrix()?, $b.train.$answers());
        let held = match &$b.held {
            Some(h) => Some((h.matrix()?, h.$answers())),
            None => None,
        };
        let held = held.as_ref().map(|(x, y)| (x, y.as_slice()));
        match ($of.group, held) {
            (Some(g), held) => $m.fit_shared(&x, &y, held, g, &mut rng)?,
            (None, Some((hx, hy))) => $m.fit_with_validation(&x, &y, hx, hy, &mut rng)?,
            (None, None) => $m.fit(&x, &y, &mut rng)?,
        }
    }};
}

/// What a booster learns from, and how.
struct Boost {
    settings: Settings,
    /// How the errors of a number are weighed.
    loss: Loss,
    /// The least a leaf's rows may weigh together.
    weight: f64,
    /// How many rows there are in all, those of every worker of a group too.
    rows: usize,
    /// The one tree of each round answers for all categories, rather than
    /// each having a tree of its own.
    together: bool,
    /// The leaves of its trees hold no lines.
    plain: bool,
    ways: Vec<i8>,
    categories: Vec<Category>,
    train: Data,
    held: Option<Data>,
    /// Where the trees grow.
    device: Device,
}

impl Boost {
    /// Learns from train and watches held, when there is one, to know when
    /// more trees stop helping. rows is how many there are in all.
    fn new(
        (train, held): (Data, Option<Data>),
        rows: usize,
        task: Task,
        of: &Inputs<'_>,
        settings: Settings,
        loss: Loss,
    ) -> Result<Boost> {
        let weight = match (settings.leaf, task) {
            // XGBoost's own floor.
            (0.0, _) => 1.0,
            // A row weighs 1 when a number is learned, and a quarter at
            // most when a category is, less the surer it already is.
            (leaf, Task::Regression) => leaf,
            (leaf, Task::Classification(_)) => leaf / 5.0,
        };
        Ok(Boost {
            settings,
            loss,
            weight,
            rows,
            together: false,
            plain: false,
            ways: rules::ways(&of.rules, of.columns, train.features, task.classes())?,
            categories: categories(of.columns, train.features),
            train,
            held,
            device: Device::Cpu,
        })
    }

    /// The same trees, grown on gpu when that takes such a table.
    fn on(mut self, gpu: Device, task: Task, of: &Inputs<'_>) -> Boost {
        if self.suits_gpu(task, of) {
            self.device = gpu;
        }
        self
    }

    /// Whether a GPU grows these trees: those of a large table of numbers
    /// alone, each from all of its rows and columns. ferrostat grows the
    /// others on the processor whatever it is told.
    fn suits_gpu(&self, task: Task, of: &Inputs<'_>) -> bool {
        let s = &self.settings;
        let plain = self.categories.is_empty() && self.ways.iter().all(|way| *way == 0);
        let whole = s.rows >= 1.0 && s.cols >= 1.0;
        let known = !matches!(self.loss, Loss::AbsoluteError | Loss::Quantile(_));
        self.train.rows() > GPU_ROWS
            && of.group.is_none()
            && plain
            && whole
            && known
            && s.depth <= GPU_DEPTH
            && task.classes() <= GPU_CLASSES
    }

    /// The share of the rows each tree learns from: of a large table a
    /// half, but on a GPU, which grows trees from all of them or not at
    /// all.
    fn share(&self) -> f64 {
        let large = self.settings.leaf > 0.0 && self.rows > ALL_ROWS;
        match self.device {
            Device::Cpu if large => self.settings.rows.min(0.5),
            _ => self.settings.rows,
        }
    }

    /// Grows the trees, as many as there is room for.
    fn grow(&mut self, task: Task, of: &Inputs<'_>, w: &dyn Watch) -> Result<Made> {
        if of.room > 0 {
            self.fit_into(of.room, task, of, w)?;
        }
        self.fit(self.settings.trees, task, of, w)
    }

    /// Sees to it that the model takes no more than room bytes. Where too few
    /// rounds of trees for each category would fit, one tree a round answers
    /// for all of them: about as good, and as many times smaller as there are
    /// categories. Where not enough of those fit either, each adds more.
    ///
    /// A model that stops growing by itself before the rounds that fit stays
    /// what it would have been with more of them.
    ///
    /// The workers of a group grow the same trees, so they have to come to the
    /// same here: it goes by nothing that one of them knows better than another.
    fn fit_into(&mut self, room: usize, task: Task, of: &Inputs<'_>, w: &dyn Watch) -> Result<()> {
        let rounds = self.settings.trees;
        let sure = room / self.largest(task, of);
        if sure >= rounds {
            return Ok(());
        }
        let mut fit = match sure.min(FIRST_ROUNDS) {
            0 => 0,
            first => {
                let plain = room / self.usual(first, task, of, w)?;
                let lined = (LINED / self.settings.rate) as usize;
                plain.saturating_sub(lined).max(plain / 2)
            }
        };
        let few = fit < rounds && fit as f64 * self.settings.rate < ENOUGH;
        if few && valued(task.classes()) > 1 {
            self.together = true;
            fit = room / self.largest(task, of);
        }
        if fit < rounds {
            let s = &mut self.settings;
            s.trees = fit.max(1);
            s.rate = s.rate.max((ENOUGH / s.trees as f64).min(FASTEST));
        }
        Ok(())
    }

    /// The most bytes that the trees of one round can take.
    fn largest(&self, task: Task, of: &Inputs<'_>) -> usize {
        let answers = valued(task.classes());
        let trees = if self.together { 1 } else { answers };
        let full = full(self.settings.depth).min(2 * self.rows.max(1));
        let nodes = trees.saturating_mul(full);
        let node = filed(answers) + Folded::of(of.columns).filed();
        taken(nodes, nodes.saturating_mul(node))
    }

    /// About how many bytes the trees of one round take, going by the first
    /// few rounds: what is left to learn later grows no larger ones.
    fn usual(
        &mut self,
        rounds: usize,
        task: Task,
        of: &Inputs<'_>,
        w: &dyn Watch,
    ) -> Result<usize> {
        self.plain = true;
        let made = self.fit(rounds, task, of, &Quiet(w));
        self.plain = false;
        let (_, tree) = measured(&made?)?;
        Ok(tree.saturating_mul(valued(task.classes())).max(1))
    }

    /// Grows at most this many rounds of trees.
    fn fit(&self, rounds: usize, task: Task, of: &Inputs<'_>, w: &dyn Watch) -> Result<Made> {
        match task {
            Task::Regression => {
                let m = set_up!(GradientBoostingRegressor::new(rounds), self).loss(self.loss);
                tended(w, || keep(&fit!(m, self, of, values)))
            }
            Task::Classification(k) => {
                let m = set_up!(GradientBoostingClassifier::new(rounds), self)
                    .n_classes(k.max(2))
                    .multi_output_tree(self.together);
                tended(w, || keep(&fit!(m, self, of, labels)))
            }
        }
    }
}

/// Boosted trees grown as s says.
pub(super) fn boosted(
    d: &Data,
    task: Task,
    of: &Inputs<'_>,
    w: &dyn Watch,
    s: Settings,
) -> Result<Made> {
    boosted_on(d, task, of, w, s, Loss::SquaredError)
}

/// The same, for a number whose errors are weighed by loss.
pub(super) fn boosted_on(
    d: &Data,
    task: Task,
    of: &Inputs<'_>,
    w: &dyn Watch,
    s: Settings,
    loss: Loss,
) -> Result<Made> {
    let mut rows = d.rows();
    if let Some(group) = of.group {
        let mut all = [rows as f64];
        group.sum(&mut all)?;
        rows = all[0].round() as usize;
    }
    // Some rows are held back to stop once more trees no longer help
    // them. In a group each worker holds back some of its own.
    let parts = if rows >= 50 {
        let (train, held) = d.split(HOLD_BACK, s.seed);
        (train, Some(held))
    } else {
        (d.clone(), None)
    };
    let b = Boost::new(parts, rows, task, of, s, loss)?;
    grown(b.on(default_device(), task, of), task, of, w)
}

/// Boosted trees that learn from all of train, and stop once more of them
/// no longer help held; all of them are kept when there is none.
pub(super) fn boosted_beside(
    train: Data,
    held: Option<Data>,
    task: Task,
    of: &Inputs<'_>,
    w: &dyn Watch,
    s: Settings,
) -> Result<Made> {
    let rows = train.rows();
    let b = Boost::new((train, held), rows, task, of, s, Loss::SquaredError)?;
    grown(b.on(default_device(), task, of), task, of, w)
}

/// Grows the trees as b says. A GPU may be too small for the table, or its
/// driver may fail: the processor grows them then, since a run that works
/// on the processor must not fail for having a GPU.
fn grown(mut b: Boost, task: Task, of: &Inputs<'_>, w: &dyn Watch) -> Result<Made> {
    go_on(w)?;
    let mut made = b.grow(task, of, w);
    if b.device != Device::Cpu && matches!(&made, Err(why) if *why != Error::Stopped) {
        b.device = Device::Cpu;
        made = b.grow(task, of, w);
    }
    let made = made?;
    go_on(w)?;
    w.progress(1, 1);
    Ok(made)
}

fn boosting(d: &Data, task: Task, of: &Inputs<'_>, w: &dyn Watch) -> Result<Made> {
    boosted(d, task, of, w, OURS)
}

/// Boosted trees with XGBoost's own default settings: a learning rate of
/// 0.3, trees 6 deep and an L2 penalty of 1 on leaf values.
fn xgboost(d: &Data, task: Task, of: &Inputs<'_>, w: &dyn Watch) -> Result<Made> {
    boosted(d, task, of, w, XGBOOSTS)
}

/// Learns a number that is never below 0 and often 0, such as orders a
/// week or a claim's cost, with boosted trees on its log: Poisson for whole
/// numbers, Tweedie for amounts. A plain number model can answer below 0
/// for such numbers, and is pulled about by the few large ones.
fn counts(d: &Data, _: Task, of: &Inputs<'_>, w: &dyn Watch) -> Result<Made> {
    if let Some(y) = d.y.iter().find(|y| **y < 0.0) {
        return Err(Error::Other(format!(
            "a count or amount can't be below 0, and one row has {y}"
        )));
    }
    // The workers of a group go by the rows of them all: what one of them has
    // may be all 0, or all whole.
    let count = |is: fn(f32) -> bool| d.y.iter().filter(|y| is(**y)).count() as f64;
    let mut seen = [count(|y| y != 0.0), count(|y| y != y.trunc())];
    if let Some(group) = of.group {
        group.sum(&mut seen)?;
    }
    let [some, broken] = seen.map(|n| n.round() as usize);
    if some == 0 {
        return Err(Error::Other(
            "every row's answer is 0, so there is nothing to learn".into(),
        ));
    }
    let loss = if broken == 0 {
        Loss::Poisson
    } else {
        Loss::Tweedie(COUNT_POWER)
    };
    boosted_on(d, Task::Regression, of, w, OURS, loss)
}

/// The fewest rows a leaf of a forest's tree may hold: 2, until there are
/// so many rows that trees grown to leaves of 2 would take more memory
/// than the table, and learn little more than trees whose leaves each hold
/// a few dozen.
fn forest_leaf(rows: usize) -> usize {
    (rows / FOREST_LEAVES).max(2)
}

fn forest(d: &Data, task: Task, of: &Inputs<'_>, w: &dyn Watch) -> Result<Made> {
    forested(d, task, of, w, forest_leaf(d.rows()))
}

/// What a forest learns from.
struct Forest<'a> {
    d: &'a Data,
    x: Matrix,
    task: Task,
    categories: Vec<Category>,
}

impl Forest<'_> {
    /// Grows this many trees whose leaves each hold at least leaf rows.
    fn fit(&self, trees: usize, leaf: usize, w: &dyn Watch) -> Result<Made> {
        let mut rng = Rng::seed_from_u64(1);
        tended(w, || match self.task {
            Task::Regression => keep(
                &RandomForestRegressor::new(trees)
                    .min_samples_leaf(leaf)
                    .categorical(&self.categories)
                    .fit(&self.x, &self.d.values(), &mut rng)?,
            ),
            Task::Classification(k) => {
                let seen = Seen::of(self.d, k);
                seen.note(keep(
                    &RandomForestClassifier::new(trees)
                        .min_samples_leaf(leaf)
                        .categorical(&self.categories)
                        .fit(&self.x, &seen.labels, &mut rng)?,
                )?)
            }
        })
    }

    /// The fewest rows a leaf may hold, leaf or more, for this many trees to
    /// take no more than room bytes. Every step makes the leaves a quarter
    /// larger at least, and leaves that hold all rows end it.
    fn leaf(
        &self,
        trees: usize,
        mut leaf: usize,
        room: usize,
        of: &Inputs<'_>,
        w: &dyn Watch,
    ) -> Result<usize> {
        let rows = self.d.rows();
        let filed = filed(self.task.classes()) + Folded::of(of.columns).filed();
        while leaf < rows {
            let most = most_nodes(rows, leaf);
            let sure = room / taken(most, most.saturating_mul(filed));
            if sure >= trees {
                break;
            }
            let over = match sure.min(FIRST_TREES) {
                0 => 2.0,
                few => {
                    let (_, tree) = measured(&self.fit(few, leaf, &Quiet(w))?)?;
                    tree as f64 * trees as f64 / room as f64
                }
            };
            if over <= 1.0 {
                break;
            }
            leaf = (leaf as f64 * over.max(1.25)).ceil() as usize;
        }
        Ok(leaf)
    }
}

/// A forest whose trees' leaves each hold at least leaf rows, and more where
/// there is no room for trees as large as that makes them.
pub(super) fn forested(
    d: &Data,
    task: Task,
    of: &Inputs<'_>,
    w: &dyn Watch,
    mut leaf: usize,
) -> Result<Made> {
    go_on(w)?;
    // A forest split between workers grows its share of the trees on each,
    // so together they grow as many as one would. Who makes one forest of them
    // all holds them twice over.
    let parts = of.parts.max(1);
    let trees = FOREST_TREES.div_ceil(parts);
    let room = if parts > 1 {
        of.room / (2 * parts)
    } else {
        of.room
    };
    let forest = Forest {
        d,
        x: d.matrix()?,
        task,
        categories: categories(of.columns, d.features),
    };
    if of.room > 0 {
        leaf = forest.leaf(trees, leaf, room, of, w)?;
    }
    let made = forest.fit(trees, leaf, w)?;
    go_on(w)?;
    w.progress(1, 1);
    Ok(made)
}

/// Reads each part back as M, or None when one is another kind.
pub(super) fn restored<M: Restore>(parts: &[Tensors]) -> Option<Vec<M>> {
    parts
        .iter()
        .map(|t| {
            let file = t.write().ok()?;
            let map = ferrostat::map::Map::keep(file);
            M::restore(&ferrostat::model::Model::from_map(map).ok()?).ok()
        })
        .collect()
}

/// Makes one model of trees learned from separate shares of the rows.
fn merge(parts: &[Tensors], weights: &[f64]) -> Result<Made> {
    if parts.iter().any(|t| Seen::noted(t).is_some()) {
        // Some share had no row of some category.
        return blended(parts, weights);
    }
    macro_rules! merged {
        ($($kind:ty),*) => {$(
            if let Some(ms) = restored::<$kind>(parts) {
                let ms: Vec<&$kind> = ms.iter().collect();
                return keep(&<$kind>::merge(&ms, Some(weights))?);
            }
        )*};
    }
    merged!(
        FittedGradientBoostingClassifier,
        FittedGradientBoostingRegressor,
        FittedRandomForestClassifier,
        FittedRandomForestRegressor
    );
    Err(Error::Other("the parts to merge aren't all trees".into()))
}

pub static BOOSTING: Learner = Learner {
    how: How::Table(boosting),
    build: table,
    merge: Some(merge),
    holds_back: true,
};

pub static XGBOOST: Learner = Learner {
    how: How::Table(xgboost),
    build: table,
    merge: Some(merge),
    holds_back: true,
};

pub static COUNTS: Learner = Learner {
    how: How::Table(counts),
    build: table,
    merge: Some(merge),
    holds_back: true,
};

pub static FOREST: Learner = Learner {
    how: How::Table(forest),
    build: table,
    merge: Some(merge),
    holds_back: false,
};

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use ferrostat::ml::{Export, Predict};

    use super::*;
    use crate::learner::Unwatched;

    /// A GPU this machine most likely hasn't got.
    const GPU: Device = Device::Cuda(0);

    /// One number a row, and an answer it says most of.
    fn table(rows: usize) -> Data {
        let x: Vec<f32> = (0..rows).map(|i| (i * 7919 % 1009) as f32).collect();
        let y = x.iter().map(|x| (x / 100.0).floor()).collect();
        Data { x, features: 1, y }
    }

    /// Where the trees of a table grow when there is a GPU, and the share
    /// of the rows each learns from.
    fn place(rows: usize, of: &Inputs<'_>, s: Settings, loss: Loss) -> (Device, f64) {
        let parts = (table(rows), None);
        let task = Task::Regression;
        let b = Boost::new(parts, rows, task, of, s, loss).unwrap();
        let b = b.on(GPU, task, of);
        (b.device, b.share())
    }

    struct Alone;

    impl ferrostat::ml::Group for Alone {
        fn rank(&self) -> usize {
            0
        }
        fn size(&self) -> usize {
            1
        }
        fn sum(&self, _: &mut [f64]) -> ferrostat::Result<()> {
            Ok(())
        }
    }

    #[test]
    fn a_gpu_grows_the_trees_of_large_tables_of_numbers() {
        let (plain, squared) = (Inputs::default(), Loss::SquaredError);
        let gpu = (GPU, 1.0);
        assert_eq!(place(GPU_ROWS + 1, &plain, OURS, squared), gpu);
        assert_eq!(place(GPU_ROWS + 1, &plain, XGBOOSTS, squared), gpu);
        assert_eq!(place(GPU_ROWS + 1, &plain, OURS, Loss::Poisson), gpu);
        // Every tree sees every row there, however many there are.
        assert_eq!(place(ALL_ROWS + 1, &plain, OURS, squared), gpu);

        let cpu = (Device::Cpu, 1.0);
        assert_eq!(place(GPU_ROWS, &plain, OURS, squared), cpu, "too small");
        assert_eq!(place(20_000, &plain, OURS, Loss::Quantile(0.9)), cpu);
        let some = Settings { cols: 0.8, ..OURS };
        assert_eq!(place(20_000, &plain, some, squared), cpu);
        let halves = (Device::Cpu, 0.5);
        assert_eq!(place(ALL_ROWS + 1, &plain, some, squared), halves);
        let group = Inputs {
            group: Some(&Alone),
            ..Inputs::default()
        };
        assert_eq!(place(20_000, &group, OURS, squared), cpu);
    }

    /// Two columns, of which the first is a number or a category.
    #[test]
    fn a_column_of_categories_keeps_a_table_on_the_processor() {
        let task = Task::Classification(2);
        for (kind, suits) in [("number", true), (CATEGORY, false)] {
            let mut data = table(40_000);
            data.features = 2;
            data.y.truncate(20_000);
            let columns = [Column {
                kind: kind.into(),
                values: vec!["a".into(), "b".into()],
                ..Column::default()
            }];
            let of = Inputs {
                columns: &columns,
                ..Inputs::default()
            };
            let parts = (data, None);
            let b = Boost::new(parts, 20_000, task, &of, OURS, Loss::SquaredError).unwrap();
            assert_eq!(b.suits_gpu(task, &of), suits, "{kind}");
        }
    }

    /// Rows whose answers follow from three of their numbers together, which
    /// takes many trees to learn, but for one in twenty that says anything.
    fn puzzle(rows: usize, answers: usize) -> Data {
        let mut r = mimir_data::gorand::Rand::new(mimir_data::gorand::Pcg::new(3, 5));
        let mut d = Data {
            features: 4,
            ..Data::default()
        };
        for _ in 0..rows {
            let of: Vec<usize> = (0..4).map(|_| r.int_n(1000)).collect();
            let known = of[0] / 200 * 3 + of[1] / 200 * 7 + of[2] / 200 * 11;
            let said = if r.int_n(20) == 0 { r.int_n(84) } else { known };
            d.x.extend(of.iter().map(|&v| v as f32));
            d.y.push(if answers == 0 { said } else { said % answers } as f32);
        }
        d
    }

    /// How many bytes a model takes, and the share of d's answers it gets
    /// right, or R².
    fn told(made: &Made, d: &Data, task: Task) -> (usize, f64) {
        let (trees, tree) = measured(made).unwrap();
        let model = super::table(made.shape().unwrap_or_default(), made).unwrap();
        let y = model.ask(&d.x).unwrap();
        (trees * tree, super::super::auto::plain(task, &y, &d.y))
    }

    /// Trees are kept without what only the program in ferrostat's file reads,
    /// and how much they take is told as if they had it: that file is made
    /// before.
    #[test]
    fn trees_are_measured_with_what_isnt_kept_of_them() {
        let d = puzzle(600, 0);
        let mut x = Vec::new();
        for &[which, one, other, _] in d.x.as_chunks().0 {
            // Which of five values it has, and two numbers.
            x.extend((0..5).map(|v| f64::from(u8::from(v == which as usize / 200))));
            x.extend([one, other].map(f64::from));
        }
        let x = Matrix::from_vec(600, 7, x).unwrap();
        for cats in [vec![], vec![Category::one_hot(0, 5)]] {
            let m = GradientBoostingRegressor::new(40)
                .categorical(&cats)
                .fit(&x, &d.values(), &mut Rng::seed_from_u64(1))
                .unwrap();
            let whole = Tensors::read(&m.to_mim().unwrap()).unwrap();
            let kept = keep(&m).unwrap();
            assert!(kept.bytes() * 10 < whole.bytes() * 9);
            let model = super::table(kept.shape().unwrap(), &kept).unwrap();
            let asked: Vec<f32> = x.as_slice().iter().map(|&v| v as f32).collect();
            let said = m.predict(&x).unwrap();
            for (now, was) in model.ask(&asked).unwrap().iter().zip(said) {
                assert!((f64::from(*now) - was).abs() < 1e-3);
            }
            let shape: Value = serde_json::from_str(kept.shape().unwrap()).unwrap();
            let nodes = shape["Nodes"].as_u64().unwrap() as usize;
            let (trees, tree) = measured(&kept).unwrap();
            let off = (trees * tree) as f64 / taken(nodes, whole.bytes()) as f64;
            assert!((0.97..1.03).contains(&off), "{off}");
        }
    }

    #[test]
    fn trees_keep_to_the_room_there_is() {
        type Fit = fn(&Data, Task, &Inputs<'_>, &dyn Watch) -> Result<Made>;
        let kinds: [(&str, Fit); 2] = [("boosted", boosting), ("forest", forest)];
        for (kind, fit) in kinds {
            for (answers, task) in [(0, Task::Regression), (8, Task::Classification(8))] {
                let d = puzzle(1000, answers);
                let grown = |room: usize| {
                    let of = Inputs {
                        room,
                        ..Inputs::default()
                    };
                    fit(&d, task, &of, &Unwatched).unwrap()
                };
                let free = grown(0);
                let (takes, right) = told(&free, &d, task);
                // What fits is what it was, bit for bit.
                assert!(grown(100 * takes) == free, "{kind} {answers}");
                for part in [2, 6] {
                    let room = takes / part;
                    let (now, still) = told(&grown(room), &d, task);
                    let what = format!("{kind} {answers}: {now} of {room} bytes, {still} right");
                    assert!(now <= room, "{what}");
                    assert!(now > room / 3, "{what}, and there is room for more");
                    assert!(still > right / 2.0, "{what}, not {right}");
                }
            }
        }
    }

    /// Whether the GPU isn't there, is too small or fails, the trees are
    /// grown.
    #[test]
    fn the_processor_takes_over_from_a_gpu() {
        let few = Settings { trees: 3, ..OURS };
        let of = Inputs::default();
        for task in [Task::Regression, Task::Classification(11)] {
            let parts = table(GPU_ROWS + 2000).split(HOLD_BACK, 7);
            let (rows, parts) = (parts.0.rows(), (parts.0, Some(parts.1)));
            let b = Boost::new(parts, rows, task, &of, few, Loss::SquaredError).unwrap();
            let b = b.on(GPU, task, &of);
            assert_eq!(b.device, GPU);
            let made = grown(b, task, &of, &Unwatched).unwrap();
            let model = super::table(made.shape().unwrap_or_default(), &made).unwrap();
            assert_eq!(model.width(), 1);
        }
    }
}
