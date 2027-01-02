// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! Reads the photos or sounds of a folder in storage into one ZIP on the disk,
//! a few at a time, so that it takes little memory however many there are. Where
//! they come to more than a dataset may hold, each is made smaller on the way.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::io;
use std::path::Path;
use std::rc::Rc;

use kinetio::JoinSet;
use mimir_arch::media;
use mimir_arch::shrink::{self, SIDES};
use mimir_os::cpus;
use mimir_training::archive::{
    folders_in, good_photo_labels, share, sound_labels, Folders, MAX_PHOTOS, MAX_SOUNDS,
};

use super::there::{is_table, File, Run, There};
use crate::datasets::archs;
use crate::downloads::fetches::{Note, State};
use crate::files;
use crate::predict::places::{Place, Places};
use crate::storage::{Bad, Client};
use crate::templates::zip;

/// How many reads are under way at once.
const PARALLEL: usize = 8;

/// How many photos say how large all of them will be, made smaller.
const TRIED: usize = 32;

/// What a photo takes may be so much more than those tried did.
const SPARE: f64 = 1.05;

/// What is known of a photo's size after so many of them, rather than after a
/// few that may all be alike.
const ENOUGH: f64 = 200.0;

/// What a ZIP takes for each file, without its name, which it says twice, and
/// at its end.
const EACH: usize = 92;
const END: usize = 1 << 10;

/// What a second of sound takes.
const SECOND: usize = 44 + 2 * media::SOUND_SAMPLES;

const MB: usize = 1 << 20;

/// How far it is, for whoever asks.
pub type Told = Rc<RefCell<Note>>;

/// How a file is kept.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Keep {
    AsIs,
    /// A photo, smaller.
    Smaller,
    /// The second of a sound that models hear.
    Second,
}

/// What is to be read.
#[derive(Clone, Copy, Debug)]
pub struct Want<'a> {
    /// The folder, or the ZIP.
    pub path: &'a str,
    /// The kind of dataset it is for.
    pub kind: i32,
    /// Whether it is all there is to that dataset, which then needs folders to
    /// learn from, rather than more for one.
    pub whole: bool,
}

/// Reads what is wanted into a ZIP of at most `most` bytes that it writes to the
/// file `to`. `memory` is what the server has.
///
/// # Errors
/// In words for people.
pub async fn gather(
    from: &Client,
    want: Want<'_>,
    (to, most): (&Path, usize),
    memory: i64,
    told: &Told,
) -> Result<(), Bad> {
    let Want { path, kind, whole } = want;
    let there = There::look(from, path, kind).await?;
    let all = there.files.len();
    let of = there.files.clone();
    let picked = files::aside(move || chosen(&of, kind, whole)).await?;
    {
        let mut note = told.borrow_mut();
        note.state = State::Reading;
        note.skipped = (there.skipped + picked.loose) as u64;
        note.left_out = (all - picked.loose - picked.files.len()) as u64;
    }
    let crew = Rc::new(Crew::new(there, memory, told.clone()));
    crew.expect(&picked.files);
    let (keep, files) = crew.fit(picked.files, kind, most).await?;
    crew.expect(&files);
    let mut packing = Packing::new(to, most).await?;
    let mut runs = crew.there.runs(&files).into_iter();
    let mut left = files.len();
    let mut tasks = JoinSet::new();
    loop {
        while tasks.len() < PARALLEL {
            let Some(run) = runs.next() else { break };
            let crew = crew.clone();
            tasks.spawn(async move { crew.take(&run, keep).await });
        }
        // Whatever still runs stops when the set goes.
        let Some(done) = tasks.join_next().await else {
            break;
        };
        let taken = done.map_err(|e| format!("the download stopped: {e}"))??;
        left -= taken.files.len();
        crew.pace(&taken, packing.room(), left);
        packing.add(taken, told).await?;
    }
    packing.finish().await
}

/// The files that go into a dataset.
struct Picked {
    files: Vec<usize>,
    /// How many are of no use, as they are in no folder.
    loose: usize,
}

/// Which of the files go into a dataset of `kind`: no more than it holds, of
/// which each folder keeps its share. An error when a `whole` one couldn't be
/// made of them, so that nobody waits for hours to hear it.
fn chosen(there: &[File], kind: i32, whole: bool) -> Result<Picked, Bad> {
    let words = |e: mimir_training::Error| {
        let why = e.to_string();
        why.strip_prefix("training: bad table: ")
            .unwrap_or(&why)
            .replace("the ZIP has", "the folder has")
    };
    let all = there.len();
    let tables = there.iter().filter(|f| f.is_table()).count();
    if all == tables {
        return Err(match kind {
            archs::SOUNDS => "no WAV sounds are there",
            _ => "no photos are there; JPG, PNG and GIF files work",
        }
        .to_owned());
    }
    if matches!(kind, archs::PHOTO_TABLE | archs::BOXES) {
        if tables == 0 {
            return Err("there is no .csv file beside the photos".to_owned());
        }
        // Each photo may have a mask.
        let most = if kind == archs::BOXES { 2 } else { 1 } * MAX_PHOTOS;
        if all - tables > most {
            return Err(format!(
                "{} photos are there; a dataset holds up to {most}",
                all - tables
            ));
        }
        let files = (0..all).collect();
        return Ok(Picked { files, loose: 0 });
    }
    let names: Vec<String> = there.iter().map(|f| f.name.clone()).collect();
    let mut folders = folders_in(&names);
    let most = match kind {
        archs::SOUNDS => MAX_SOUNDS,
        _ => MAX_PHOTOS,
    };
    let few = all <= most || folders.iter().all(Option::is_none);
    if !whole || kind == archs::PHOTOS && few {
        // Those in no folder can be sorted into one here.
        for folder in &mut folders {
            folder.get_or_insert_default();
        }
    }
    let mut known: HashMap<&str, usize> = HashMap::new();
    let (mut inside, mut answers) = (Vec::new(), Vec::new());
    for (i, folder) in folders.iter().enumerate() {
        if let Some(folder) = folder {
            let next = known.len();
            inside.push(i);
            answers.push(*known.entry(folder).or_insert(next));
        }
    }
    let files: Vec<usize> = (share(&answers, most).into_iter())
        .filter_map(|at| inside.get(at).copied())
        .collect();
    if whole {
        let mut full = Folders::new();
        for &i in &files {
            if let Some(Some(folder)) = folders.get(i) {
                full.entry(folder.clone()).or_default().push(String::new());
            }
        }
        if full.len() > 1 {
            full.remove("");
        }
        match kind {
            archs::SOUNDS => sound_labels(&full),
            _ => good_photo_labels(&full),
        }
        .map_err(words)?;
    }
    let loose = all - inside.len();
    Ok(Picked { files, loose })
}

/// How large a photo is on average at each of [`SIDES`].
type Took = [f64; SIDES.len()];

/// The first of the sides at which `n` photos fit into `room`, or the last and how
/// many of them do then.
fn fitting(took: &Took, n: usize, room: f64) -> (usize, usize) {
    let all = |each: f64| each * SPARE * n as f64;
    match took.iter().position(|&each| all(each) <= room) {
        Some(side) => (side, n),
        None => {
            let last = took.last().copied().unwrap_or_default().max(1.0);
            let fit = (room.max(0.0) / (last * SPARE)) as usize;
            (took.len().saturating_sub(1), fit.min(n))
        }
    }
}

/// A file as it goes into the ZIP.
struct Made {
    name: String,
    /// None when it is gone, or can't be read.
    body: Option<Vec<u8>>,
    /// What a photo like it was expected to take.
    expected: f64,
}

/// What came of a run.
struct Taken {
    files: Vec<Made>,
    /// The memory the files are in.
    _room: Place,
}

/// Reads files and makes them smaller, a few at a time.
struct Crew {
    there: There,
    told: Told,
    /// The megabytes there are for files that were read, and for photos that
    /// are unpacked.
    reads: Places,
    drawn: Places,
    /// The CPUs that make photos smaller. One is left for everything else.
    cores: Places,
    took: Cell<Took>,
    /// Which of [`SIDES`] photos get.
    side: Cell<usize>,
    /// What photos took, and what was expected of them.
    came: Cell<(f64, f64)>,
}

/// So many megabytes of room, and no fewer than one.
fn megabytes(bytes: usize) -> usize {
    bytes.div_ceil(MB).max(1)
}

impl Crew {
    fn new(there: There, memory: i64, told: Told) -> Crew {
        let memory = usize::try_from(memory).ok().filter(|&m| m > 0);
        // A photo of 50 megapixels takes 150 MB.
        let part = |of: usize, least: usize, most: usize| {
            let part = memory.map_or(most, |m| m / MB / of);
            Places::new(part.clamp(least, most))
        };
        Crew {
            there,
            told,
            reads: part(16, 32, 256),
            drawn: part(6, 160, 1024),
            cores: Places::new(cpus::count().saturating_sub(1).max(1)),
            took: Cell::new([0.0; SIDES.len()]),
            side: Cell::new(0),
            came: Cell::new((0.0, 0.0)),
        }
    }

    /// How the files are to be kept to fit into `most` bytes, and which of them
    /// do.
    async fn fit(
        self: &Rc<Crew>,
        files: Vec<usize>,
        kind: i32,
        most: usize,
    ) -> Result<(Keep, Vec<usize>), Bad> {
        let (mut media, mut beside) = (0u64, END as u64);
        let mut photos = Vec::with_capacity(files.len());
        for &i in &files {
            let Some(f) = self.there.files.get(i) else {
                continue;
            };
            beside += (EACH + 2 * f.name.len()) as u64;
            if f.is_table() {
                beside += f.size;
            } else {
                media += f.size;
                photos.push(i);
            }
        }
        if media + beside <= most as u64 {
            return Ok((Keep::AsIs, files));
        }
        let room = most as f64 - beside as f64;
        match kind {
            archs::PHOTOS | archs::PHOTO_TABLE => {
                let took = self.try_some(&photos).await?;
                let (side, fit) = fitting(&took, photos.len(), room);
                self.took.set(took);
                self.to_side(side);
                Ok((Keep::Smaller, self.without(files, &photos, fit)))
            }
            archs::SOUNDS => {
                let fit = room.max(0.0) as usize / SECOND;
                Ok((Keep::Second, self.without(files, &photos, fit)))
            }
            _ => Err(format!(
                "the photos come to {} MB, and {} MB of photos with boxes or masks work here; make them smaller first, with their boxes",
                media >> 20,
                most >> 20
            )),
        }
    }

    /// The files with only `fit` of these photos or sounds among them, spread
    /// over all of them.
    fn without(&self, files: Vec<usize>, media: &[usize], fit: usize) -> Vec<usize> {
        if fit >= media.len() {
            return files;
        }
        self.told.borrow_mut().left_out += (media.len() - fit) as u64;
        let table = |&i: &usize| self.there.files.get(i).is_some_and(|f| f.is_table());
        let mut kept: Vec<usize> = files.into_iter().filter(table).collect();
        kept.extend(spread(media, fit));
        kept
    }

    fn to_side(&self, side: usize) {
        self.side.set(side);
        self.told.borrow_mut().side = SIDES.get(side).copied().unwrap_or_default();
    }

    /// Says how much there is to read.
    fn expect(&self, files: &[usize]) {
        let sizes = files.iter().filter_map(|&i| self.there.files.get(i));
        let mut note = self.told.borrow_mut();
        note.files = files.len() as u64;
        note.bytes = sizes.map(|f| f.size).sum();
    }

    /// What some of the photos take at each of the sides, on average.
    async fn try_some(self: &Rc<Crew>, photos: &[usize]) -> Result<Took, Bad> {
        let mut tasks = JoinSet::new();
        // One by one, so that a large part of a ZIP isn't read for each.
        for i in spread(photos, TRIED) {
            for run in self.there.runs(&[i]) {
                let crew = self.clone();
                tasks.spawn(async move {
                    let _room = crew.reads.take_many(megabytes(run.bytes as usize)).await;
                    let mut read = crew.there.read(&run).await?;
                    let Some((_, Some(photo))) = read.pop() else {
                        return Ok(None);
                    };
                    let was = photo.len();
                    let small = crew.draw(dots(&photo), move || shrink::photo(&photo, &SIDES));
                    let sizes = small.await.into_iter().map(|b| b.map_or(was, |b| b.len()));
                    Ok::<_, Bad>(Some(sizes.collect()))
                });
            }
        }
        let (mut sum, mut n) = ([0.0; SIDES.len()], 0.0f64);
        while let Some(done) = tasks.join_next().await {
            let sizes: Option<Vec<usize>> =
                done.map_err(|e| format!("the download stopped: {e}"))??;
            let Some(sizes) = sizes else { continue };
            n += 1.0;
            for (sum, size) in sum.iter_mut().zip(sizes) {
                *sum += size as f64;
            }
        }
        Ok(sum.map(|sum| sum / n.max(1.0)))
    }

    /// Does `work` on photos, the largest of which has so many dots, once there
    /// are a CPU and the memory for it.
    async fn draw<T: Send + 'static>(
        &self,
        dots: usize,
        work: impl FnOnce() -> T + Send + 'static,
    ) -> T {
        let _core = self.cores.take().await;
        // As it is unpacked, and a copy of it where it isn't red, green and blue.
        let _drawn = self
            .drawn
            .take_many(megabytes(dots.saturating_mul(7)))
            .await;
        files::aside(work).await
    }

    /// Reads a run's files and makes them as they are to be kept.
    async fn take(&self, run: &Run, keep: Keep) -> Result<Taken, Bad> {
        let room = self.reads.take_many(megabytes(run.bytes as usize)).await;
        let read = self.there.read(run).await?;
        let side = self.side.get();
        let expected = match keep {
            Keep::Smaller => self.took.get().get(side).copied().unwrap_or_default(),
            _ => 0.0,
        };
        let (mut files, mut bodies) = (Vec::new(), Vec::new());
        for (i, body) in read {
            let Some(f) = self.there.files.get(i) else {
                continue;
            };
            let mut made = Made {
                name: f.name.clone(),
                body,
                expected: 0.0,
            };
            if keep != Keep::AsIs && !f.is_table() {
                made.expected = expected;
                if let Some(body) = made.body.take() {
                    bodies.push((files.len(), body));
                }
            }
            files.push(made);
        }
        for (at, body) in self.made(bodies, keep, side).await {
            if let Some(made) = files.get_mut(at) {
                made.body = Some(body);
            }
        }
        let sizes = run.files.iter().filter_map(|&i| self.there.files.get(i));
        let mut note = self.told.borrow_mut();
        note.files_read += run.files.len() as u64;
        note.bytes_read += sizes.map(|f| f.size).sum::<u64>();
        drop(note);
        Ok(Taken { files, _room: room })
    }

    /// These files made smaller, by their places; one that can't be stays as it
    /// is.
    async fn made(
        &self,
        bodies: Vec<(usize, Vec<u8>)>,
        keep: Keep,
        side: usize,
    ) -> Vec<(usize, Vec<u8>)> {
        if bodies.is_empty() {
            return bodies;
        }
        let largest = bodies.iter().map(|(_, b)| dots(b)).max().unwrap_or(0);
        let sides = SIDES.get(side).copied();
        self.draw(largest, move || {
            let small = |b: &[u8]| match keep {
                Keep::Smaller => shrink::photo(b, sides.as_slice()).pop().flatten(),
                Keep::Second => shrink::second(b),
                Keep::AsIs => None,
            };
            (bodies.into_iter())
                .map(|(at, b)| (at, small(&b).unwrap_or(b)))
                .collect()
        })
        .await
    }

    /// Makes the photos that follow smaller still when those before took more
    /// than the ones tried did, so that `left` more have room in `room`.
    fn pace(&self, taken: &Taken, room: usize, left: usize) {
        let (mut took, mut expected) = self.came.get();
        for f in taken.files.iter().filter(|f| f.expected > 0.0) {
            took += f.body.as_ref().map_or(0, Vec::len) as f64;
            expected += f.expected;
        }
        self.came.set((took, expected));
        let (all, side) = (self.took.get(), self.side.get());
        let Some(&each) = all.get(side).filter(|&&each| each > 0.0) else {
            return;
        };
        if expected < ENOUGH * each {
            return;
        }
        if left as f64 * each * (took / expected) > room as f64 && side + 1 < SIDES.len() {
            self.to_side(side + 1);
        }
    }
}

/// How many dots a photo has; 0 for what isn't one.
fn dots(b: &[u8]) -> usize {
    media::size(b).map_or(0, |(w, h)| w.saturating_mul(h))
}

/// `n` of these, evenly from the first to the last.
fn spread(all: &[usize], n: usize) -> Vec<usize> {
    if all.len() <= n {
        return all.to_vec();
    }
    let at = |i: usize| all.get(i * all.len() / n).copied();
    (0..n).filter_map(at).collect()
}

/// The ZIP as it is written.
struct Packing {
    zip: Option<zip::Writer>,
    file: kinetio::fs::File,
    /// How much of it is in the file.
    at: u64,
    /// What it takes once it is finished.
    takes: usize,
    most: usize,
    photos: usize,
}

fn disk(e: io::Error) -> Bad {
    match e.kind() {
        io::ErrorKind::StorageFull => "the server's disk is full".to_owned(),
        _ => format!("the server couldn't write the files: {e}"),
    }
}

impl Packing {
    async fn new(to: &Path, most: usize) -> Result<Packing, Bad> {
        let to = to.to_owned();
        let file = files::aside(move || mimir_os::files::new_private(&to)).await;
        Ok(Packing {
            zip: Some(zip::Writer::new()),
            file: file.map_err(disk)?.into(),
            at: 0,
            takes: END,
            most,
            photos: 0,
        })
    }

    /// How much more goes into it.
    fn room(&self) -> usize {
        self.most.saturating_sub(self.takes)
    }

    /// Adds the files there is room for.
    async fn add(&mut self, taken: Taken, told: &Told) -> Result<(), Bad> {
        let mut put = Vec::with_capacity(taken.files.len());
        {
            let mut note = told.borrow_mut();
            for f in taken.files {
                let Some(body) = f.body else {
                    note.skipped += 1;
                    continue;
                };
                let takes = EACH + 2 * f.name.len() + body.len();
                if takes > self.room() {
                    note.left_out += 1;
                    continue;
                }
                self.takes += takes;
                put.push((f.name, body));
            }
        }
        self.photos += put.iter().filter(|(name, _)| !is_table(name)).count();
        let bytes = put.iter().map(|(_, b)| b.len()).sum();
        let mut zip = self.zip.take().unwrap_or_default();
        let (zip, more) = files::work(bytes, move || {
            for (name, body) in &put {
                zip.add(name, zip::STORE, body, body);
            }
            let more = zip.take();
            (zip, more)
        })
        .await;
        self.zip = Some(zip);
        self.write(more).await
    }

    async fn write(&mut self, more: Vec<u8>) -> Result<(), Bad> {
        let len = more.len() as u64;
        let (wrote, _) = self.file.write_all_at(more, self.at).await;
        wrote.map_err(disk)?;
        self.at += len;
        Ok(())
    }

    async fn finish(mut self) -> Result<(), Bad> {
        if self.photos == 0 {
            return Err("none of the files could be read".to_owned());
        }
        let zip = self.zip.take().unwrap_or_default();
        let end = files::aside(move || zip.finish()).await;
        self.write(end).await?;
        self.file.sync_data().await.map_err(disk)
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    #[test]
    fn photos_are_as_large_as_there_is_room_for() {
        let took = [400_000.0, 200_000.0, 100_000.0];
        assert_eq!(fitting(&took, 1000, 500e6), (0, 1000));
        assert_eq!(fitting(&took, 1000, 410e6), (1, 1000));
        assert_eq!(fitting(&took, 1000, 110e6), (2, 1000));
        assert_eq!(fitting(&took, 1000, 52.5e6), (2, 500));
        assert_eq!(fitting(&took, 1000, -1.0), (2, 0));
        // None of those tried could be read.
        assert_eq!(fitting(&[0.0; 3], 1000, 10.0), (0, 1000));
    }

    #[test]
    fn some_are_picked_from_everywhere() {
        let all: Vec<usize> = (0..10).collect();
        assert_eq!(spread(&all, 4), [0, 2, 5, 7]);
        assert_eq!(spread(&all, 20), all);
        assert!(spread(&all, 0).is_empty());
    }
}
