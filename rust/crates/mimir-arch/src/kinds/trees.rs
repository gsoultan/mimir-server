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

use ferrostat::engine::{default_device, Device};
use ferrostat::ml::{
    Category, FittedGradientBoostingClassifier, FittedGradientBoostingRegressor,
    FittedRandomForestClassifier, FittedRandomForestRegressor, GradientBoostingClassifier,
    GradientBoostingRegressor, Loss, RandomForestClassifier, RandomForestRegressor, Restore,
};
use ferrostat::random::Rng;
use mimir_data::schema::{Column, CATEGORY};

use super::auto::blended;
use super::fitted::{keep, table, Seen};
use crate::error::{Error, Result};
use crate::learner::{go_on, tended, Data, How, Inputs, Learner, Made, Task, Watch, HOLD_BACK};
use crate::rules;
use crate::tensors::Tensors;

/// The most trees boosting grows; it stops sooner once the rows held back
/// stop improving.
const MOST_TREES: usize = 1000;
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
        if c.kind == CATEGORY && (2..=MOST_VALUES).contains(&w) {
            out.push(Category::one_hot(at, w));
        }
        at += w;
    }
    out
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
    /// There are more than [`ALL_ROWS`].
    large: bool,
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
            large: settings.leaf > 0.0 && rows > ALL_ROWS,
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
        match self.device {
            Device::Cpu if self.large => self.settings.rows.min(0.5),
            _ => self.settings.rows,
        }
    }

    /// Grows the trees once.
    fn fit(&self, task: Task, of: &Inputs<'_>, w: &dyn Watch) -> Result<Made> {
        let trees = self.settings.trees;
        match task {
            Task::Regression => {
                let m = set_up!(GradientBoostingRegressor::new(trees), self).loss(self.loss);
                tended(w, || keep(&fit!(m, self, of, values)))
            }
            Task::Classification(k) => {
                let m = set_up!(GradientBoostingClassifier::new(trees), self).n_classes(k.max(2));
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
    if of.group.is_some() {
        rows *= of.parts.max(1); // those of every worker of the group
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
    let mut made = b.fit(task, of, w);
    if b.device != Device::Cpu && matches!(&made, Err(why) if *why != Error::Stopped) {
        b.device = Device::Cpu;
        made = b.fit(task, of, w);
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
    if d.y.iter().all(|y| *y == 0.0) {
        return Err(Error::Other(
            "every row's answer is 0, so there is nothing to learn".into(),
        ));
    }
    let loss = if d.y.iter().all(|y| *y == y.trunc()) {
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

/// A forest whose trees' leaves each hold at least leaf rows.
pub(super) fn forested(
    d: &Data,
    task: Task,
    of: &Inputs<'_>,
    w: &dyn Watch,
    leaf: usize,
) -> Result<Made> {
    go_on(w)?;
    // A forest split between workers grows its share of the trees on each,
    // so together they grow as many as one would.
    let trees = FOREST_TREES.div_ceil(of.parts.max(1));
    let cats = categories(of.columns, d.features);
    let mut rng = Rng::seed_from_u64(1);
    let x = d.matrix()?;
    let made = tended(w, || match task {
        Task::Regression => keep(
            &RandomForestRegressor::new(trees)
                .min_samples_leaf(leaf)
                .categorical(&cats)
                .fit(&x, &d.values(), &mut rng)?,
        ),
        Task::Classification(k) => {
            let seen = Seen::of(d, k);
            seen.note(keep(
                &RandomForestClassifier::new(trees)
                    .min_samples_leaf(leaf)
                    .categorical(&cats)
                    .fit(&x, &seen.labels, &mut rng)?,
            )?)
        }
    })?;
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
