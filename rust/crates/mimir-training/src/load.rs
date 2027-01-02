// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! Reading what was uploaded into the examples of one kind of model: its
//! questions, its answers, and those kept aside.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Mutex, PoisonError};

use mimir_arch::media::{PHOTO_PIXELS, PHOTO_SIZE, SOUND_SAMPLES};
use mimir_arch::registry::{input, output};
use mimir_arch::{Architecture, Spec, Watch};
use mimir_data::csv;
use mimir_data::schema::{self, Column};
use mimir_data::table::{self, Table, MIN_ROWS};

use mimir_arch::kinds::oddphoto;

use crate::archive::{good_photo_labels, photo_labels, sound_labels, Archive, Folders, MAX_PHOTOS};
use crate::balance::balance;
use crate::error::{Error, Result};
use crate::examples::{split, Answers, Examples, Inputs, Parting, Pool, SAMPLE};
use crate::group::{agreed, Group};
use crate::held::{Filling, Held};
use crate::holdout::go_by_no_date;
use crate::memory::{fit_table, keep, narrow, Plan, Shares, Size};
use crate::room::{most, picked};
use crate::settings::{DatasetKind, Settings};
use crate::tickets;
use crate::{closely, digits};

/// Where a job's examples come from: a table, a ZIP or writing in one file, or
/// the built-in handwritten digits in a folder.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Source {
    pub kind: DatasetKind,
    /// The CSV of a table, the ZIP of the photo and sound kinds, or the
    /// writing a language model learns from.
    pub file: Held,
    /// The answer column, or empty for the last.
    pub target: String,
    /// The dataset's columns as first found; their kinds are kept, so a
    /// column read as text stays text.
    pub columns: Vec<Column>,
    /// Where the handwritten digits are (see [`crate::digits`]).
    pub digits: PathBuf,
    /// A folder on a disk to keep photos and sounds in for as long as a run
    /// learns from them, when there is too little memory for that. Without it
    /// the run learns from as many as fit.
    pub spare: Option<PathBuf>,
}

impl Source {
    /// The column kinds the source was first read with.
    pub fn hints(&self) -> HashMap<String, String> {
        hints(&self.columns)
    }

    /// The table the source is, all but its rows' numbers: those of a whole
    /// table may not fit in memory (see [`Table::numbers`]).
    pub fn table(&self) -> Result<Table> {
        self.parse(&self.file)
    }

    /// The same for a table to learn from, whose rows are numbers alone.
    pub(crate) fn table_of_numbers(&self) -> Result<Table> {
        let t = self.table()?;
        if schema::photo_column(&t.columns).is_some() {
            return Err(Error::table("a table with a photo column needs its photos; upload a ZIP with the table and the photos"));
        }
        Ok(t)
    }

    /// The date column whose latest rows a run keeps aside for scoring, "" when
    /// it picks them by their tickets (see [`crate::tickets`]).
    pub(crate) fn dated(&self) -> Result<String> {
        let t = match self.kind {
            DatasetKind::Table => self.table()?,
            DatasetKind::PhotoTable => self.parse(&Archive::open(&self.file)?.table()?.1)?,
            _ => return Ok(String::new()),
        };
        Ok(t.date_column)
    }

    fn parse(&self, b: &[u8]) -> Result<Table> {
        table::read_table(b, &self.target, &self.hints(), &self.columns).map_err(Error::Table)
    }
}

/// Each column's kind, by its name.
pub(crate) fn hints(columns: &[Column]) -> HashMap<String, String> {
    let kind = |c: &Column| (c.name.clone(), c.kind.clone());
    columns.iter().map(kind).collect()
}

/// A source made ready for one kind of model.
#[derive(Debug)]
pub struct Loaded {
    pub train: Examples,
    /// None when nothing is held out.
    pub test: Option<Examples>,
    pub spec: Spec,
    /// The numbers of a table row.
    pub features: Vec<String>,
    /// The input columns.
    pub columns: Vec<Column>,
    /// Examples left out: an empty answer, or a photo missing or
    /// unreadable.
    pub skipped: usize,
    /// The date column whose latest rows were held out for scoring; empty
    /// when they were picked at random.
    pub held_out_by: String,
    /// The made-up rows of rare answers added to `train` (see
    /// `Settings::balance`).
    pub made: usize,
    /// Rows left out so the run fits the memory it may use (see
    /// `Settings::budget`).
    pub left: usize,
    /// Above 0, how many of a photo's own dots a side the pieces are that
    /// the photos were cut into (see [`crate::closely`]).
    pub piece: usize,
}

/// A source's examples for learning and scoring a model of kind a, and the
/// spec it learns: shape, answers, and for tables the columns and their
/// averages and spreads.
pub fn load(
    src: &Source,
    a: &Architecture,
    s: &Settings,
    seed: u64,
    watch: &dyn Watch,
) -> Result<Loaded> {
    load_together(src, a, s, seed, watch, None)
}

/// The same for a member of a group. They all learn from the same rows, as many
/// as the one with the least memory can.
pub(crate) fn load_together(
    src: &Source,
    a: &Architecture,
    s: &Settings,
    seed: u64,
    watch: &dyn Watch,
    group: Option<&dyn Group>,
) -> Result<Loaded> {
    match src.kind {
        DatasetKind::Table => load_table(src, a, s, seed, group),
        DatasetKind::Photos if s.look_closely > 0 => {
            closely::from_folders(src, a, s, seed, watch, group)
        }
        DatasetKind::Photos => load_photos(src, a, s, seed, watch, group),
        DatasetKind::Boxes if a.input == input::IMAGE => {
            closely::from_boxes(src, a, s, seed, watch, group)
        }
        DatasetKind::Sounds => load_sounds(src, a, s, seed, watch, group),
        DatasetKind::PhotoTable => load_photo_table(src, a, s, seed, watch, group),
        DatasetKind::Mnist => load_digits(src, s, seed),
        k => Err(Error::Other(format!(
            "training: unknown dataset kind {}",
            k as i32
        ))),
    }
}

fn load_table(
    src: &Source,
    a: &Architecture,
    s: &Settings,
    seed: u64,
    group: Option<&dyn Group>,
) -> Result<Loaded> {
    let mut t = src.table_of_numbers()?;
    if s.hold_out > 0.0 && !s.keep_together.is_empty() {
        go_by_no_date(&mut t);
    }
    let mut tickets = tickets::of_table(&t, &src.file, s, seed)?;
    let all = t.rows;
    let answers = Shares::of(&t.y, all);
    let mut fit = fit_table(&t, &answers, a, s, group.map_or(1, Group::size));
    if let Some(group) = group {
        fit = agreed(group, fit)?;
    }
    let x = match (fit.rows < all).then(|| answers.pick(fit.rows)) {
        Some(rows) => {
            keep(&mut t, &rows);
            narrow(&mut tickets, &rows);
            t.numbers(&src.file, rows.into_iter())
        }
        None => t.numbers(&src.file, 0..all),
    };
    let left = all - t.rows;
    let width = t.features.len();
    let mut l = from_table(&mut t, a, s, seed, Inputs::Rows { x, width }, &tickets)?;
    l.left = left;
    if s.balance && a.answers != output::NUMBER {
        if let Some(more) = balance(&l.train, &l.columns, &l.spec.std, fit.made, seed) {
            l.made = more.made();
            l.train = more;
        }
    }
    Ok(l)
}

/// Reads a data.csv and the photos it names.
fn load_photo_table(
    src: &Source,
    a: &Architecture,
    s: &Settings,
    seed: u64,
    watch: &dyn Watch,
    group: Option<&dyn Group>,
) -> Result<Loaded> {
    let zip = Archive::open(&src.file)?;
    let (name, csv) = zip.table()?;
    let mut t = src.parse(&csv)?;
    if s.hold_out > 0.0 && !s.keep_together.is_empty() {
        go_by_no_date(&mut t);
    }
    if schema::photo_column(&t.columns).is_none() {
        return Err(Error::table("no column of data.csv names the photos"));
    }
    let row = t.features.len();
    let like = Spec {
        input_shape: vec![PHOTO_PIXELS + row],
        labels: t.classes.clone().unwrap_or_default(),
        ..Spec::default()
    };
    let size = (t.rows, PHOTO_PIXELS + row * size_of::<f32>());
    let room = most(src, a, &like, s, size, group)?;
    let rows = match room.files {
        fit if fit < t.rows => Shares::of(&t.y, t.rows).pick(fit),
        _ => (0..t.rows).collect(),
    };
    let mut kept = Vec::new();
    let mut pixels = room.into;
    let photo = |&i: &usize| {
        let cell = t.photos.get(i).and_then(|cell| zip.find(&name, cell))?;
        zip.photo(cell, PHOTO_SIZE).ok()
    };
    each(&rows, watch, photo, |&i, photo| {
        let Some(photo) = photo else {
            return Ok(());
        };
        kept.push(i);
        pixels.add(&photo)?;
        match kept.len() > MAX_PHOTOS {
            true => Err(Error::Table(format!("at most {MAX_PHOTOS} photos"))),
            false => Ok(()),
        }
    })?;
    let (skipped, left) = (rows.len() - kept.len(), t.rows - rows.len());
    let x = t.numbers(&csv, kept.iter().copied());
    keep(&mut t, &kept);
    t.skipped += skipped;
    if t.rows < MIN_ROWS {
        return Err(Error::Table(format!(
            "only {} rows have a photo the server can read; at least {MIN_ROWS} are needed",
            t.rows
        )));
    }
    let inputs = Inputs::Photos {
        pixels: pixels.done()?,
        size: PHOTO_PIXELS,
        x,
        width: t.features.len(),
    };
    let tickets = tickets::of_photo_table(&t, &csv, &kept, &inputs, s, seed)?;
    Ok(Loaded {
        left,
        ..from_table(&mut t, a, s, seed, inputs, &tickets)?
    })
}

/// Splits a table for a model of kind a, taking its answers; inputs are its
/// rows, and tickets what they drew (see [`crate::tickets`]). Rows without
/// numbers are examples to pick from by their answers, before any numbers are
/// made.
pub(crate) fn from_table(
    t: &mut Table,
    a: &Architecture,
    s: &Settings,
    seed: u64,
    inputs: Inputs,
    tickets: &[u64],
) -> Result<Loaded> {
    let shape = vec![inputs.width()];
    // Worked out once the rows are split, from those it learns from alone.
    let mut spec = Spec {
        input_shape: shape.clone(),
        ..Spec::default()
    };
    let quoted = mimir_data::text::go_quote(&t.target);
    let answers = if a.answers == output::NUMBER {
        if !t.numeric {
            return Err(Error::Table(format!(
                "a number model needs a number in every row of {quoted}"
            )));
        }
        spec.labels = vec![t.target.clone()];
        Answers::Numbers(std::mem::take(&mut t.v))
    } else {
        spec.labels = t.classes.take().ok_or_else(|| {
            Error::Table(format!("the {quoted} column has too many different values to pick from; try a number model"))
        })?;
        Answers::Labels(
            t.y.iter()
                .map(|&c| usize::try_from(c).unwrap_or(0))
                .collect(),
        )
    };
    let how = Parting {
        when: &t.when,
        ..parting(s, seed, tickets)
    };
    let (train, test) = split(Pool { inputs, answers }, shape, &how)?;
    (spec.mean, spec.std) = train.spread_of_inputs(t.features.len());
    if let Some((mean, std)) = train.spread_of_answers() {
        (spec.target_mean, spec.target_std) = (mean, std);
    }
    let held_out_by = if test.is_some() {
        t.date_column.clone()
    } else {
        String::new()
    };
    Ok(Loaded {
        train,
        test,
        spec,
        features: t.features.clone(),
        columns: t.columns.clone(),
        skipped: t.skipped,
        held_out_by,
        made: 0,
        left: 0,
        piece: 0,
    })
}

pub(crate) fn parting<'a>(s: &Settings, seed: u64, tickets: &'a [u64]) -> Parting<'a> {
    Parting {
        when: &[],
        tickets,
        together: !s.keep_together.is_empty(),
        pieces: false,
        aside: s.hold_out,
        seed,
        batch: s.batch_size,
    }
}

/// Fails when whoever watches the run stopped it.
pub(crate) fn go_on(watch: &dyn Watch) -> Result<()> {
    if watch.stopped() {
        return Err(Error::Stopped);
    }
    Ok(())
}

/// The files of the folders called labels, in order, each with the place of its
/// label.
pub(crate) fn files_of<'a>(folders: &'a Folders, labels: &[String]) -> Vec<(&'a str, usize)> {
    let of = |(c, label)| {
        let names = folders.get(label).into_iter().flatten();
        names.map(move |name| (name.as_str(), c))
    };
    labels.iter().enumerate().flat_map(of).collect()
}

/// Of files, each with the place of its label, as many as there is room for:
/// every label keeps its share of them. They stay in order.
pub(crate) fn some_of(files: &mut Vec<(&str, usize)>, most: usize) {
    let classes: Vec<usize> = files.iter().map(|f| f.1).collect();
    narrow(files, &picked(&classes, most));
}

/// So many photos are read at once at most: one of 50 megapixels takes 150 MB
/// until it is shrunk.
const AT_ONCE: usize = 4;

/// Gives `take` what `read` makes of each, in order. A few are read at once, on
/// the CPUs the run may use.
pub(crate) fn each<T: Sync, R: Send>(
    all: &[T],
    watch: &dyn Watch,
    read: impl Fn(&T) -> R + Sync,
    mut take: impl FnMut(&T, R) -> Result<()>,
) -> Result<()> {
    for some in all.chunks(4 * AT_ONCE) {
        go_on(watch)?;
        let made: Vec<Mutex<Option<R>>> = some.iter().map(|_| Mutex::default()).collect();
        let next = AtomicUsize::new(0);
        looma::for_each_index(0..AT_ONCE, |_| loop {
            let i = next.fetch_add(1, Ordering::Relaxed);
            let (Some(one), Some(made)) = (some.get(i), made.get(i)) else {
                break;
            };
            let one = read(one);
            *made.lock().unwrap_or_else(PoisonError::into_inner) = Some(one);
        });
        for (one, made) in some.iter().zip(made) {
            if let Some(made) = made.into_inner().unwrap_or_else(PoisonError::into_inner) {
                take(one, made)?;
            }
        }
    }
    Ok(())
}

/// What is read from files that each have one answer.
struct Read {
    /// Their bytes, end to end, and the place of each one's label.
    all: Held,
    classes: Vec<usize>,
    /// How many couldn't be read.
    skipped: usize,
}

fn read_files(
    files: &[(&str, usize)],
    mut all: Filling,
    watch: &dyn Watch,
    read: impl Fn(&str) -> Result<Vec<u8>> + Sync,
) -> Result<Read> {
    let (mut classes, mut skipped) = (Vec::new(), 0);
    let read = |&(name, _): &(&str, usize)| read(name).ok();
    each(files, watch, read, |&(_, c), one| {
        let Some(one) = one else {
            skipped += 1;
            return Ok(());
        };
        classes.push(c);
        Ok(all.add(&one)?)
    })?;
    Ok(Read {
        all: all.done()?,
        classes,
        skipped,
    })
}

/// Reads a ZIP of photos sorted into one folder per answer.
fn load_photos(
    src: &Source,
    a: &Architecture,
    s: &Settings,
    seed: u64,
    watch: &dyn Watch,
    group: Option<&dyn Group>,
) -> Result<Loaded> {
    let zip = Archive::open(&src.file)?;
    let (folders, _) = zip.folders();
    let labels = labels_of(a, &folders)?;
    let side = a.photo_size();
    let like = Spec {
        input_shape: vec![3, side, side],
        labels: labels.clone(),
        ..Spec::default()
    };
    let size = like.size();
    let mut files = files_of(&folders, &labels);
    let all = files.len();
    let room = most(src, a, &like, s, (all, size), group)?;
    some_of(&mut files, room.files);
    let read = read_files(&files, room.into, watch, |n| zip.photo(n, side))?;
    let (labels, classes) = match a.name == ODD_PHOTO {
        true => good_or_odd(&labels, &read.classes)?,
        false => (labels, read.classes),
    };
    if classes.len() < MIN_ROWS {
        return Err(Error::Table(format!(
            "only {} photos could be read; at least {MIN_ROWS} are needed",
            classes.len()
        )));
    }
    let inputs = Inputs::Photos {
        pixels: read.all,
        size,
        x: Vec::new(),
        width: 0,
    };
    Ok(Loaded {
        skipped: read.skipped,
        left: all - files.len(),
        ..from_files(inputs, classes, labels, like.input_shape, s, seed)?
    })
}

/// The folders of photos that a model of kind a learns from. One that learns
/// from good photos alone may find them in a single folder.
pub(crate) fn labels_of(a: &Architecture, folders: &Folders) -> Result<Vec<String>> {
    match a.name == ODD_PHOTO {
        true => good_photo_labels(folders),
        false => photo_labels(folders),
    }
}

/// The name of the kind that learns from good photos alone.
pub(crate) const ODD_PHOTO: &str = "odd-photo";

/// Photos' labels and classes as a model that learns from good photos alone
/// has them: [`oddphoto::labels`], good and odd, with the photos of the good
/// folder good and the rest odd.
pub(crate) fn good_or_odd(
    labels: &[String],
    classes: &[usize],
) -> Result<(Vec<String>, Vec<usize>)> {
    let Some(g) = oddphoto::good_folder(labels) else {
        return Err(Error::Table(
            "put the good photos in a folder named normal or good, or all of them in one folder"
                .into(),
        ));
    };
    let classes = classes.iter().map(|&c| usize::from(c != g)).collect();
    Ok((oddphoto::labels(), classes))
}

/// Reads a ZIP of sounds sorted into one folder per answer.
fn load_sounds(
    src: &Source,
    a: &Architecture,
    s: &Settings,
    seed: u64,
    watch: &dyn Watch,
    group: Option<&dyn Group>,
) -> Result<Loaded> {
    let zip = Archive::open(&src.file)?;
    let (folders, _) = zip.folders_of(schema::is_sound_name);
    let labels = sound_labels(&folders)?;
    let like = Spec {
        input_shape: vec![SOUND_SAMPLES],
        labels: labels.clone(),
        ..Spec::default()
    };
    let mut files = files_of(&folders, &labels);
    let all = files.len();
    let room = most(src, a, &like, s, (all, SOUND_SAMPLES * SAMPLE), group)?;
    some_of(&mut files, room.files);
    let sound = |n: &str| {
        let samples = zip.sound(n)?.into_iter();
        Ok(samples.flat_map(i16::to_le_bytes).collect())
    };
    let read = read_files(&files, room.into, watch, sound)?;
    if read.classes.len() < MIN_ROWS {
        return Err(Error::Table(format!(
            "only {} sounds could be read; at least {MIN_ROWS} are needed. Sounds must be WAV files",
            read.classes.len()
        )));
    }
    let inputs = Inputs::Sounds {
        samples: read.all,
        size: SOUND_SAMPLES,
    };
    Ok(Loaded {
        skipped: read.skipped,
        left: all - files.len(),
        ..from_files(inputs, read.classes, labels, like.input_shape, s, seed)?
    })
}

/// Splits photos or sounds that each have one answer.
fn from_files(
    inputs: Inputs,
    classes: Vec<usize>,
    labels: Vec<String>,
    shape: Vec<usize>,
    s: &Settings,
    seed: u64,
) -> Result<Loaded> {
    let tickets = tickets::of_files(&inputs, s, seed);
    let pool = Pool {
        inputs,
        answers: Answers::Labels(classes),
    };
    let (train, test) = split(pool, shape.clone(), &parting(s, seed, &tickets))?;
    Ok(Loaded::plain(train, test, shape, labels))
}

fn load_digits(src: &Source, s: &Settings, seed: u64) -> Result<Loaded> {
    let (train, test) = digits::read(&src.digits)?;
    let shape = vec![1, digits::SIDE, digits::SIDE];
    let whole = |pool: Pool| {
        let n = match &pool.answers {
            Answers::Labels(y) => y.len(),
            Answers::Numbers(y) => y.len(),
        };
        Examples::new(
            pool.into(),
            (0..n).collect(),
            shape.clone(),
            s.batch_size,
            seed,
        )
    };
    let labels = (0..10).map(|d| d.to_string()).collect();
    Ok(Loaded::plain(
        whole(train),
        Some(whole(test)),
        shape.clone(),
        labels,
    ))
}

impl Loaded {
    /// The same with some of what is learned from held back to score on in
    /// place of what is kept aside, which a first model can then choose by.
    /// None when there is too little to part.
    pub(crate) fn tried(&self) -> Option<Loaded> {
        let (train, held) = self.train.hold_back()?;
        Some(Loaded {
            train,
            test: Some(held),
            spec: self.spec.clone(),
            features: self.features.clone(),
            columns: self.columns.clone(),
            held_out_by: self.held_out_by.clone(),
            ..*self
        })
    }

    /// See [`Examples::last_ticket`]; 0 when none are kept aside.
    pub fn last_ticket(&self) -> u64 {
        self.test.as_ref().map_or(0, Examples::last_ticket)
    }

    /// The memory a run of kind a plans with that learns from these, with this
    /// many answers to pick from, when so many members share them.
    pub(crate) fn plan(&self, a: &Architecture, answers: usize, members: usize) -> Plan {
        let kept = self.test.as_ref().map_or(0, Examples::len);
        let real = self.train.len() - self.made + kept;
        let size = Size {
            aside: kept * 100 / real.max(1),
            members,
            ..Size::of(a, &self.columns, self.features.len(), answers)
        };
        Plan::of(a, size.counting(real, self.made), size)
    }

    /// Examples that aren't from a table.
    pub(crate) fn plain(
        train: Examples,
        test: Option<Examples>,
        shape: Vec<usize>,
        labels: Vec<String>,
    ) -> Loaded {
        Loaded {
            train,
            test,
            spec: Spec {
                input_shape: shape,
                labels,
                ..Spec::default()
            },
            features: Vec::new(),
            columns: Vec::new(),
            skipped: 0,
            held_out_by: String::new(),
            made: 0,
            left: 0,
            piece: 0,
        }
    }
}

/// The average and spread of each of width numbers over rows of them. A
/// constant one gets a spread of 1, so it divides safely.
pub(crate) fn stats<'a>(
    x: impl Iterator<Item = &'a [f32]> + Clone,
    width: usize,
    rows: usize,
) -> (Vec<f32>, Vec<f32>) {
    if rows == 0 || width == 0 {
        return (vec![0.0; width], vec![1.0; width]);
    }
    let mut sum = vec![0.0f64; width];
    for row in x.clone() {
        for (sum, &v) in sum.iter_mut().zip(row) {
            *sum += f64::from(v);
        }
    }
    let mean: Vec<f32> = sum.iter().map(|s| (s / rows as f64) as f32).collect();
    let mut square = vec![0.0f64; width];
    for row in x {
        for ((square, &v), &mean) in square.iter_mut().zip(row).zip(&mean) {
            let d = f64::from(v) - f64::from(mean);
            *square += d * d;
        }
    }
    let spread = |s: &f64| {
        let s = (s / rows as f64).sqrt();
        if s < 1e-6 {
            1.0
        } else {
            s as f32
        }
    };
    (mean, square.iter().map(spread).collect())
}

/// The header and the first n rows of a CSV, as text.
pub fn sample(b: &[u8], n: usize) -> Vec<Vec<String>> {
    let mut r = csv::Reader::new(b);
    r.trim_leading_space = true;
    let mut out = Vec::new();
    while out.len() < n + 1 {
        let csv::Read::Record(rec) = r.read() else {
            break;
        };
        out.push(rec.iter().map(|v| v.trim().to_owned()).collect());
    }
    out
}

/// A CSV table's header, up to limit of its rows from offset (counted from 0,
/// after the header) and how many rows it has in all. A broken line is
/// skipped, as reading the table does.
pub fn page(b: &[u8], offset: usize, limit: usize) -> (Vec<String>, Vec<Vec<String>>, usize) {
    let mut r = csv::Reader::new(b);
    r.trim_leading_space = true;
    let mut header: Option<Vec<String>> = None;
    let (mut rows, mut total) = (Vec::new(), 0);
    loop {
        let rec = match r.read() {
            csv::Read::Record(rec) => rec,
            csv::Read::End => break,
            csv::Read::Broken(_) => continue,
        };
        let trimmed = || rec.iter().map(|v| v.trim().to_owned()).collect();
        if header.is_none() {
            header = Some(trimmed());
            continue;
        }
        if total >= offset && rows.len() < limit {
            rows.push(trimmed());
        }
        total += 1;
    }
    (header.unwrap_or_default(), rows, total)
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use mimir_arch::{lookup, Unwatched};

    use super::*;

    #[test]
    fn a_page_of_a_table() {
        let b = b"name, age\nann, 30\nbob,41\ncid,52\n";
        let (header, rows, total) = page(b, 1, 5);
        assert_eq!((header, total), (vec!["name".into(), "age".into()], 3));
        assert_eq!(rows, [["bob", "41"], ["cid", "52"]]);
        assert_eq!(page(b, 10, 5).1.len(), 0);
        assert_eq!(page(b"", 0, 5), (Vec::new(), Vec::new(), 0));
        assert_eq!(sample(b, 1), [["name", "age"], ["ann", "30"]]);
    }

    #[test]
    fn what_a_table_cant_teach_is_said() {
        let say = |csv: String, kind: &str| {
            let src = Source {
                file: csv.into(),
                ..Source::default()
            };
            let s = Settings::defaults_for(DatasetKind::Table);
            load(&src, lookup(kind).unwrap(), &s, 42, &Unwatched)
                .unwrap_err()
                .to_string()
        };
        let words: String = (0..20).map(|i| format!("{i},a{}\n", i % 3)).collect();
        assert_eq!(
            say(format!("x,y\n{words}"), "number-mlp"),
            "training: bad table: a number model needs a number in every row of \"y\""
        );
        let many: String = (0..1200).map(|i| format!("{i},a{i}\n")).collect();
        assert_eq!(
            say(format!("x,y\n{many}"), "table-mlp"),
            "training: bad table: the \"y\" column has too many different values to pick from; try a number model"
        );
        assert_eq!(
            say("x,y\n1,2\n".into(), "table-mlp"),
            "training: bad table: at least 10 rows with an answer are needed to learn anything"
        );
    }

    /// A photo or sound kept aside once stays aside when others come, also
    /// when it is put in another folder.
    #[test]
    fn photos_and_sounds_stay_on_their_side() {
        type Read = fn(&[i16]) -> Inputs;
        let photos: Read = |of| Inputs::Photos {
            pixels: (of.iter().flat_map(|&v| [v as u8, 7, 9]))
                .collect::<Vec<u8>>()
                .into(),
            size: 3,
            x: Vec::new(),
            width: 0,
        };
        let sounds: Read = |of| Inputs::Sounds {
            samples: (of.iter().flat_map(|&v| [v, -v]))
                .flat_map(i16::to_le_bytes)
                .collect::<Vec<u8>>()
                .into(),
            size: 2,
        };
        let s = Settings {
            hold_out: 0.2,
            batch_size: 8,
            ..Settings::default()
        };
        for read in [photos, sounds] {
            // Which of these are learned from and which kept aside.
            let part = |of: &[i16], folder: fn(i16) -> usize| {
                let classes = of.iter().map(|&v| folder(v)).collect();
                let labels = vec!["cat".into(), "dog".into()];
                let l = from_files(read(of), classes, labels, vec![1], &s, 42).unwrap();
                let named = |e: &Examples| e.rows().iter().map(|&i| of[i]).collect();
                (named(&l.train), named(&l.test.unwrap()))
            };
            let first: Vec<i16> = (0..200).collect();
            let more: Vec<i16> = (0..250).rev().collect();
            let (learned, aside): (Vec<i16>, Vec<i16>) = part(&first, |v| usize::from(v % 2 == 0));
            let (_, later): (Vec<i16>, Vec<i16>) = part(&more, |v| usize::from(v % 3 == 0));
            assert_eq!((learned.len(), aside.len(), later.len()), (160, 40, 50));
            let known = later.iter().filter(|v| learned.contains(v)).count();
            assert!(known <= 2, "{known} of {} were learned from", later.len());
        }
    }

    /// What doesn't fit in memory is read from the disk, and a model learns
    /// the same from it. Without a disk it learns from fewer.
    #[test]
    fn sounds_are_kept_on_the_disk_when_memory_is_short() {
        let wav = |i: u16| {
            let samples = (0..40u16).flat_map(|t| (i * 31 + t * 200).to_le_bytes());
            let mut b = b"RIFF\x74\0\0\0WAVEfmt \x10\0\0\0\x01\0\x01\0".to_vec();
            b.extend([16_000u32, 32_000].map(u32::to_le_bytes).as_flattened());
            b.extend(b"\x02\0\x10\0data\x50\0\0\0");
            b.extend(samples);
            b
        };
        // Together they come to 22 MB.
        let files: Vec<(String, Vec<u8>)> = (0..700)
            .map(|i| {
                (
                    format!("{}/{i}.wav", ["yes", "no"][usize::from(i % 2)]),
                    wav(i),
                )
            })
            .collect();
        let named: Vec<(&str, &[u8])> = files.iter().map(|(n, b)| (&**n, &**b)).collect();
        let dir = std::env::temp_dir().join(format!("mimir-dots-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let mut src = Source {
            kind: DatasetKind::Sounds,
            file: crate::zip::tests::zip(&named).into(),
            ..Source::default()
        };
        let load = |src: &Source, budget| {
            let s = Settings {
                budget,
                ..Settings::defaults_for(DatasetKind::Sounds)
            };
            let l = load(src, lookup("sound").unwrap(), &s, 42, &Unwatched).unwrap();
            let memory = l.train.bytes();
            (l, memory)
        };
        let (roomy, held) = load(&src, 0);
        let (few, _) = load(&src, 1);
        assert_eq!((roomy.left, roomy.skipped), (0, 0));
        assert!(few.left > 100 && held > 700 * SOUND_SAMPLES * SAMPLE);
        src.spare = Some(dir.clone());
        let (all, held) = load(&src, 1);
        assert_eq!((all.left, all.skipped), (0, 0));
        let learned = |e: &Examples| {
            let one = |&i: &usize| {
                let mut x = Vec::new();
                e.write(i, &mut x);
                (
                    i,
                    e.label(i),
                    crate::examples::fnv1a(x.iter().flat_map(|v| v.to_le_bytes())),
                )
            };
            e.rows().iter().map(one).collect::<Vec<_>>()
        };
        assert_eq!(learned(&all.train), learned(&roomy.train));
        assert_eq!(learned(&all.test.unwrap()), learned(&roomy.test.unwrap()));
        assert_eq!(all.spec, roomy.spec);
        if cfg!(unix) {
            assert!(held < 1 << 20, "{held} bytes in memory");
            // Nothing is left behind, even when the server is killed now.
            assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 0);
        }
        drop((all.train, src));
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn averages_and_spreads() {
        let (mean, std) = stats([&[1.0, 5.0][..], &[3.0, 5.0]].into_iter(), 2, 2);
        assert_eq!((mean, std), (vec![2.0, 5.0], vec![1.0, 1.0]));
    }
}
