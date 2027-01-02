// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! An uploaded ZIP: photos or sounds sorted into one folder per answer, or a
//! data.csv with the photos it names.

use std::collections::{BTreeMap, HashMap, HashSet};

use mimir_arch::media::{self, Shown};
use mimir_data::schema::{ext, is_photo_name, Column};
use mimir_data::{csv, tidy};

use crate::error::{Error, Result};
use crate::paths;
use crate::refresh::keep_picks;
use crate::zip::{self, Bad, Change, Entry};

pub use crate::zip::NewZip;

/// The most files a ZIP may hold, the most photos and sounds one dataset
/// may, and the largest ZIP. One is read from the disk, so a large one takes
/// no more memory than the list of its files.
pub const MAX_ARCHIVE_FILES: usize = 100_000;
pub const MAX_PHOTOS: usize = 30_000;
pub const MAX_SOUNDS: usize = 20_000;
pub const MAX_ARCHIVE_BYTES: usize = 1 << 30;

/// The most a table in a ZIP may hold, and a photo or a sound.
const MAX_TABLE: usize = 64 << 20;
const MAX_MEDIA: usize = 20 << 20;

/// The files of each folder, by its name.
pub type Folders = BTreeMap<String, Vec<String>>;

/// The folder of what people left out. It is hidden, so nothing learns from
/// it, here or on a worker of an earlier version.
const LEFT_OUT: &str = ".left-out";

/// What the comment of a moved file says before the path it came with.
const CAME_AS: &str = "mimir: came as ";

/// The comment of a file that someone said is where it belongs.
const STAYS: &str = "mimir: stays here";

/// The most letters in the name of a folder.
const MAX_FOLDER: usize = 100;

/// Where files of a ZIP are put.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Place<'a> {
    /// Under this answer.
    Folder(&'a str),
    /// Out of what is learned from, but kept.
    LeftOut,
    /// Where they were when the ZIP came.
    Back,
    /// Where they are, which someone says is right.
    Stay,
    /// In no folder, to be sorted.
    Loose,
}

/// What came of adding photos or sounds to a ZIP.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Added {
    /// The paths of the new ones there.
    pub names: Vec<String>,
    /// How many were there already, which weren't added again.
    pub same: usize,
    /// The folders the new ones came in that the ZIP had none of.
    pub strange: Vec<String>,
}

/// An uploaded ZIP and what is in it.
pub struct Archive<'a> {
    zip: &'a [u8],
    /// The files by path, without a folder every file shares.
    files: BTreeMap<String, Entry>,
    /// The files people left out, by path, the same way.
    left_out: BTreeMap<String, Entry>,
    /// The folder every file shares, with a slash after it, or nothing.
    top: String,
    /// The paths that moved files came with, by the paths they have now.
    came: BTreeMap<String, String>,
}

fn not_zip() -> Error {
    Error::table("that isn't a ZIP file")
}

fn check_size(bytes: usize) -> Result<()> {
    if bytes > MAX_ARCHIVE_BYTES {
        return Err(Error::table("ZIP files up to 1 GB work here"));
    }
    Ok(())
}

impl<'a> Archive<'a> {
    /// Reads a ZIP's list of files.
    pub fn open(b: &'a [u8]) -> Result<Archive<'a>> {
        check_size(b.len())?;
        let list = zip::entries(b, MAX_ARCHIVE_FILES).map_err(|e| match e {
            Bad::TooMany => Error::Table(format!("at most {MAX_ARCHIVE_FILES} files in one ZIP")),
            _ => not_zip(),
        })?;
        Ok(Archive::of(b, list))
    }

    /// The list of files of a ZIP that isn't written yet, so none of them can
    /// be read.
    pub fn to_be(new: &NewZip) -> Result<Archive<'static>> {
        check_size(new.len())?;
        Ok(Archive::of(&[], new.entries().map_err(|_| not_zip())?))
    }

    fn of(zip: &'a [u8], list: Vec<Entry>) -> Archive<'a> {
        let (mut files, mut aside) = (BTreeMap::new(), Vec::new());
        for e in list.into_iter().filter(|e| !e.folder) {
            let name = paths::clean(&e.name.replace('\\', "/"));
            if !hidden(&name) {
                files.insert(name, e);
            } else if !e.comment.is_empty() {
                aside.push((name, e));
            }
        }
        // Zipping a folder puts everything under that folder's name; drop
        // it.
        let mut top = String::new();
        while let Some(shared) = shared_folder(&files) {
            files = files
                .into_iter()
                .map(|(name, e)| {
                    let rest = name.get(shared.len() + 1..).unwrap_or_default();
                    (rest.to_owned(), e)
                })
                .collect();
            top.push_str(&shared);
            top.push('/');
        }
        let left_out = aside
            .into_iter()
            .filter_map(|(name, e)| {
                let name = name.strip_prefix(&top)?;
                let inside = name.strip_prefix(LEFT_OUT)?.starts_with('/');
                (inside && noted(&e).is_some()).then(|| (name.to_owned(), e))
            })
            .collect();
        let mut a = Archive {
            zip,
            files,
            left_out,
            top,
            came: BTreeMap::new(),
        };
        a.came = a.moves();
        a
    }

    /// Where moved files came from, as their comments say, of those that can
    /// go back there.
    fn moves(&self) -> BTreeMap<String, String> {
        let mut taken: HashSet<&str> = self.names().collect();
        self.files
            .iter()
            .chain(&self.left_out)
            .filter_map(|(name, e)| {
                let came = noted(e).filter(|came| *came != name && taken.insert(came))?;
                Some((name.clone(), came.to_owned()))
            })
            .collect()
    }

    /// The path that file `name` came with, when it was moved since.
    pub fn came_as(&self, name: &str) -> Option<&str> {
        self.came.get(name).map(String::as_str)
    }

    /// Whether someone said where the file at this path belongs: they moved it
    /// there, or said that it stays.
    pub fn is_settled(&self, name: &str) -> bool {
        self.came.contains_key(name) || self.files.get(name).is_some_and(stays)
    }

    /// The paths of the files that were moved since the ZIP came, without
    /// those that were left out.
    pub fn moved(&self) -> impl Iterator<Item = &str> {
        let moved = self.came.keys();
        moved
            .filter(|name| !self.left_out.contains_key(*name))
            .map(String::as_str)
    }

    /// Whether the file at this path was left out.
    pub fn is_left_out(&self, name: &str) -> bool {
        self.left_out.contains_key(name)
    }

    /// The size and the checksum of a file, which two that hold the same share.
    pub fn stamp(&self, name: &str) -> Option<(u64, u32)> {
        self.entry(name).ok().map(Entry::stamp)
    }

    /// The paths of the files that were left out.
    pub fn left_out(&self) -> impl Iterator<Item = &str> {
        self.left_out.keys().map(String::as_str)
    }

    /// The ZIP with files `names` put at `to`, and the paths they have there,
    /// in the same order. They keep a note of where they came from, so they
    /// can go back. None for the ZIP when they are all there already.
    pub fn with_moved(
        &self,
        names: &[String],
        to: Place<'_>,
    ) -> Result<(Option<NewZip<'a>>, Vec<String>)> {
        let all: Vec<(&str, Place)> = names.iter().map(|name| (name.as_str(), to)).collect();
        self.with_places(&all)
    }

    /// This ZIP with the files that people moved or left out in `old`, an
    /// older one, moved as they were there, and how many those are. Those they
    /// said stay do so here too. Only a file that is the same in both is moved,
    /// and that came by the same path.
    pub fn moved_as_in(&self, old: &Archive) -> Result<Option<(NewZip<'a>, usize)>> {
        let same = |name: &str, was: &str| {
            let (now, was) = (self.files.get(name)?, old.entry(was).ok()?);
            (now.is_like(was) && self.came_as(name).is_none()).then_some(())
        };
        let stay = old
            .files
            .iter()
            .filter(|(name, e)| stays(e) && same(name, name).is_some())
            .map(|(name, _)| (name.as_str(), Place::Stay));
        let mut all: Vec<(&str, Place)> = stay.collect();
        let settled = all.len();
        let moves = old.came.iter().filter_map(|(was, came)| {
            same(came, was)?;
            let to = match folder(was) {
                Some(LEFT_OUT) => Place::LeftOut,
                Some(dir) => Place::Folder(dir),
                None => Place::Loose,
            };
            Some((came.as_str(), to))
        });
        all.extend(moves);
        if all.is_empty() {
            return Ok(None);
        }
        let (new, _) = self.with_places(&all)?;
        Ok(new.map(|new| (new, all.len() - settled)))
    }

    fn with_places(
        &self,
        moves: &[(&str, Place<'_>)],
    ) -> Result<(Option<NewZip<'a>>, Vec<String>)> {
        // Nobody takes the path a file may want to go back to.
        let mut taken: HashSet<String> = self.names().map(str::to_owned).collect();
        taken.extend(self.left_out().map(str::to_owned));
        taken.extend(self.came.values().cloned());
        let mut now = Vec::with_capacity(moves.len());
        // By the names in the ZIP: the new name, and the note.
        let mut new: HashMap<&str, (String, String)> = HashMap::with_capacity(moves.len());
        for &(name, to) in moves {
            let e = self.entry(name)?;
            let came = self.came_as(name).unwrap_or(name);
            let path = match to {
                Place::Back => came.to_owned(),
                Place::LeftOut if self.left_out.contains_key(name) => name.to_owned(),
                Place::LeftOut => {
                    let dir = folder(came).map_or(LEFT_OUT.into(), |f| format!("{LEFT_OUT}/{f}"));
                    free(&taken, &dir, paths::base(came))
                }
                Place::Folder(f) if folder(came) == Some(f) => came.to_owned(),
                Place::Folder(f) if folder(name) == Some(f) => name.to_owned(),
                Place::Folder(f) => free(&taken, f, paths::base(came)),
                Place::Loose if folder(came).is_none() => came.to_owned(),
                Place::Loose if folder(name).is_none() => name.to_owned(),
                Place::Loose => free(&taken, "", paths::base(came)),
                Place::Stay => name.to_owned(),
            };
            now.push(path.clone());
            // One that was moved says so by where it came from already.
            let stay = to == Place::Stay && path == came && !self.left_out.contains_key(name);
            let asks = matches!(to, Place::Stay | Place::Back);
            if path == name && !(asks && stay != stays(e)) {
                continue;
            }
            let note = match path == came {
                true if stay => STAYS.to_owned(),
                true => String::new(),
                false => format!("{CAME_AS}{came}"),
            };
            taken.insert(path.clone());
            new.insert(&e.name, (format!("{}{path}", self.top), note));
        }
        if new.is_empty() {
            return Ok((None, now));
        }
        let zip = zip::rewrite(self.zip, |e| match new.get(e.name.as_str()) {
            Some((name, note)) => Change {
                name: Some(name),
                comment: Some(note),
            },
            None => Change::default(),
        });
        let zip = zip.map_err(|e| match e {
            Bad::TooBig => Error::table("the ZIP has too many files to move some"),
            _ => not_zip(),
        })?;
        // What is in the last folder left may look like a folder of folders.
        let a = Archive::to_be(&zip)?;
        if a.top != self.top || now.iter().any(|name| a.entry(name).is_err()) {
            return Err(Error::table(
                "that would leave everything in one folder, with nothing to tell apart",
            ));
        }
        Ok((Some(zip), now))
    }

    /// The ZIP with the files `is` picks of `more` added, each in the folder it
    /// is in there when there is one of that name here. Those of other folders
    /// are in none here, or in a new one where `new_folders` says so. None for
    /// the ZIP when all of them are there already.
    pub fn with_added(
        &self,
        more: &Archive<'a>,
        is: impl Fn(&str) -> bool,
        new_folders: bool,
    ) -> Result<(Option<NewZip<'a>>, Added)> {
        let small = |name: &str| name.to_lowercase();
        let ours = self.names().filter_map(folder);
        let ours: HashMap<String, &str> = ours.map(|dir| (small(dir), dir)).collect();
        let mut there: HashSet<(u64, u32)> = self
            .files
            .values()
            .chain(self.left_out.values())
            .map(Entry::stamp)
            .collect();
        let mut taken: HashSet<String> = self.names().map(str::to_owned).collect();
        taken.extend(self.left_out().map(str::to_owned));
        taken.extend(self.came.values().cloned());
        let (mut names, mut entries) = (Vec::new(), Vec::new());
        let (mut same, mut strange) = (0, BTreeMap::new());
        for (name, e) in more.files.iter().filter(|(name, _)| is(name)) {
            if !there.insert(e.stamp()) {
                same += 1;
                continue;
            }
            let dir = match folder(name) {
                None => "",
                Some(dir) => match (ours.get(&small(dir)), folder_name(dir)) {
                    (Some(ours), _) => ours,
                    (None, Ok(dir)) => {
                        // Two that differ in their capitals are one folder.
                        let one = *strange.entry(small(dir)).or_insert(dir);
                        if new_folders {
                            one
                        } else {
                            ""
                        }
                    }
                    (None, Err(_)) => "",
                },
            };
            let path = free(&taken, dir, paths::base(name));
            taken.insert(path.clone());
            entries.push((e, format!("{}{path}", self.top)));
            names.push(path);
        }
        let added = Added {
            names,
            same,
            strange: strange.into_values().map(str::to_owned).collect(),
        };
        if entries.is_empty() {
            return Ok((None, added));
        }
        let room = entries.iter().map(|(e, _)| e.packed_len());
        let size = room.fold(self.zip.len(), usize::saturating_add);
        if size > MAX_ARCHIVE_BYTES {
            return Err(Error::Table(format!(
                "with these there would be {} MB, and up to 1,024 MB work here. Add fewer, or make them smaller first",
                size.div_ceil(1 << 20)
            )));
        }
        let zip = zip::join(self.zip, more.zip, &entries).map_err(|e| match e {
            Bad::TooBig => Error::table("that is too many files for one dataset"),
            _ => not_zip(),
        })?;
        let a = Archive::to_be(&zip)?;
        if a.top != self.top || added.names.iter().any(|name| a.entry(name).is_err()) {
            return Err(not_zip());
        }
        Ok((Some(zip), added))
    }

    /// A file, one that was left out too.
    fn entry(&self, name: &str) -> Result<&Entry> {
        self.files
            .get(name)
            .or_else(|| self.left_out.get(name))
            .ok_or_else(|| Error::Table(format!("{name} is missing from the ZIP")))
    }

    /// The photos in each top folder, and how many photos sit outside any
    /// folder.
    pub fn folders(&self) -> (Folders, usize) {
        self.folders_of(is_photo_name)
    }

    /// The files `is` picks in each top folder, and how many it picks
    /// outside any folder.
    pub fn folders_of(&self, is: impl Fn(&str) -> bool) -> (Folders, usize) {
        let mut folders = Folders::new();
        let mut loose = 0;
        for name in self.files.keys().filter(|n| is(n)) {
            match name.split_once('/') {
                Some((dir, _)) => folders.entry(dir.into()).or_default().push(name.clone()),
                None => loose += 1,
            }
        }
        (folders, loose)
    }

    /// The path of every file, in order.
    pub fn names(&self) -> impl Iterator<Item = &str> {
        self.files.keys().map(String::as_str)
    }

    /// The CSV in the ZIP, and its path: data.csv, or else the only CSV.
    pub fn table(&self) -> Result<(String, Vec<u8>)> {
        let mut tables: Vec<&String> = self.files.keys().filter(|n| is_csv(n)).collect();
        tables.sort_by_key(|n| n.matches('/').count());
        let data = tables
            .iter()
            .find(|n| paths::base(n).eq_ignore_ascii_case("data.csv"));
        let name = match (data, tables.as_slice()) {
            (Some(name), _) | (None, [name]) => *name,
            (None, []) => {
                return Err(Error::table(
                    "the ZIP needs a data.csv next to the photos folder",
                ))
            }
            _ => {
                return Err(Error::table(
                    "the ZIP has several tables; name the one to learn from data.csv",
                ))
            }
        };
        Ok((name.clone(), self.read(name, MAX_TABLE)?))
    }

    /// The path of the photo a table cell names, looked up next to the
    /// table, in a photos folder, then by file name alone.
    pub fn find(&self, table: &str, cell: &str) -> Option<&str> {
        let cell = cell.replace('\\', "/");
        let cell = cell.trim();
        if cell.is_empty() {
            return None;
        }
        let dir = paths::dir(table);
        let beside = [
            paths::join(&[&dir, cell]),
            paths::join(&[&dir, "photos", cell]),
            paths::clean(cell),
        ];
        let found = beside.iter().find_map(|p| {
            self.files
                .get_key_value(p)
                .filter(|(p, _)| is_photo_name(p))
        });
        if let Some((name, _)) = found {
            return Some(name);
        }
        let base = paths::base(cell);
        self.names()
            .find(|n| paths::base(n) == base && is_photo_name(n))
    }

    /// Reads one photo and shrinks it to `side` dots each way.
    pub fn photo(&self, name: &str, side: usize) -> Result<Vec<u8>> {
        self.photo_as(Shown::Upright, name, side)
    }

    /// The same as a model is shown it that was taught before photos were turned
    /// upright.
    pub fn photo_as(&self, shown: Shown, name: &str, side: usize) -> Result<Vec<u8>> {
        let photo = self.read(name, MAX_MEDIA)?;
        shown.photo(&photo, side).map_err(|e| Error::Other(e.0))
    }

    /// A sound's samples.
    pub fn sound(&self, name: &str) -> Result<Vec<i16>> {
        media::sound(&self.read(name, MAX_MEDIA)?).map_err(|e| Error::Other(e.0))
    }

    /// A file's bytes, refusing more than limit.
    pub fn read(&self, name: &str, limit: usize) -> Result<Vec<u8>> {
        zip::read(self.zip, self.entry(name)?, limit).map_err(|e| match e {
            Bad::TooBig => Error::Table(format!("{name} is too big")),
            e => Error::Table(format!("{name} can't be read: {e}")),
        })
    }
}

fn is_csv(name: &str) -> bool {
    ext(name).eq_ignore_ascii_case(".csv")
}

/// The one folder every file is in, when dropping it still leaves
/// something useful: a data.csv, or photos inside folders.
fn shared_folder<T>(files: &BTreeMap<String, T>) -> Option<String> {
    let (top, _) = files.keys().next()?.split_once('/')?;
    let mut useful = false;
    for name in files.keys() {
        let (dir, rest) = name.split_once('/')?;
        if dir != top {
            return None;
        }
        useful |= rest.contains('/') || is_csv(rest);
    }
    useful.then(|| top.to_owned())
}

/// The top folder a path is in: the answer of a photo or a sound.
pub fn folder(path: &str) -> Option<&str> {
    path.split_once('/').map(|(dir, _)| dir)
}

/// The folder each of these files is in, when a ZIP of them is read: without one
/// that every file shares. None for a file outside any.
pub fn folders_in(names: &[String]) -> Vec<Option<String>> {
    let clean = |name: &String| paths::clean(&name.replace('\\', "/"));
    let mut files: BTreeMap<String, usize> = (names.iter().enumerate())
        .map(|(i, name)| (clean(name), i))
        .collect();
    while let Some(shared) = shared_folder(&files) {
        let rest = |name: String| name.get(shared.len() + 1..).unwrap_or_default().to_owned();
        files = files.into_iter().map(|(name, i)| (rest(name), i)).collect();
    }
    let mut out = vec![None; names.len()];
    for (name, i) in &files {
        if let Some(out) = out.get_mut(*i) {
            *out = folder(name).map(str::to_owned);
        }
    }
    out
}

/// Which of these files to keep when there is room for so many: each answer
/// keeps its share of them.
pub fn share(answers: &[usize], most: usize) -> Vec<usize> {
    crate::room::picked(answers, most)
}

/// A folder's name as a person wrote it, trimmed; or why it can't be one.
pub fn folder_name(name: &str) -> Result<&str> {
    let name = name.trim();
    let why = if name.is_empty() {
        "give the folder a name"
    } else if name.chars().count() > MAX_FOLDER {
        "that name is too long for a folder"
    } else if name.contains(['/', '\\']) || name.chars().any(char::is_control) || hidden(name) {
        "a folder's name can't start with a dot or have a slash in it"
    } else {
        return Ok(name);
    };
    Err(Error::table(why))
}

/// The path a moved file came with, as its comment says, when it is one that a
/// file can have.
fn noted(e: &Entry) -> Option<&str> {
    let came = e.comment.strip_prefix(CAME_AS)?;
    let fits = !came.starts_with('/') && !hidden(came) && paths::clean(came) == came;
    fits.then_some(came)
}

/// Whether someone said that a file is where it belongs.
fn stays(e: &Entry) -> bool {
    e.comment == STAYS
}

/// A path in folder `dir`, or in none when that is empty, for a file called
/// `base` that nothing has yet.
fn free(taken: &HashSet<String>, dir: &str, base: &str) -> String {
    let slash = if dir.is_empty() { "" } else { "/" };
    let first = format!("{dir}{slash}{base}");
    if !taken.contains(&first) {
        return first;
    }
    let (stem, end) = base.split_at(base.len() - ext(base).len());
    (2..)
        .map(|n: u64| format!("{dir}{slash}{stem} ({n}){end}"))
        .find(|path| !taken.contains(path))
        .unwrap_or(first)
}

/// Files a computer adds to a ZIP by itself.
pub fn hidden(name: &str) -> bool {
    name.split('/').any(|part| {
        part.starts_with('.') || part == "__MACOSX" || part.eq_ignore_ascii_case("Thumbs.db")
    })
}

/// Puts the table of a ZIP in plain form (see `mimir_data::tidy`): the
/// new ZIP, and its columns with how they are written. None for the ZIP
/// when its table is plain already.
pub fn tidy_archive<'a>(
    b: &'a [u8],
    known: &[Column],
) -> Result<(Option<NewZip<'a>>, Vec<Column>)> {
    let a = Archive::open(b)?;
    let (name, table) = a.table()?;
    let t = tidy::read(&table, false, known);
    let columns = keep_picks(t.known(), known);
    // Workers of an earlier version take the mark for a part of the first
    // name.
    let plain = t.csv.strip_prefix(csv::BYTE_ORDER_MARK).unwrap_or(&t.csv);
    if plain.is_empty() || plain == table.as_slice() {
        return Ok((None, columns));
    }
    let entry = a.files.get(&name).ok_or_else(not_zip)?;
    let zip = zip::replace(b, entry, plain.to_vec()).map_err(|_| not_zip())?;
    Ok((Some(zip), columns))
}

/// The answers a ZIP of sound folders teaches: every folder with a sound
/// in it, sorted.
pub fn sound_labels(folders: &Folders) -> Result<Vec<String>> {
    labels(folders, "sounds", MAX_SOUNDS)
}

/// The answers a ZIP of photo folders teaches: every folder with a photo
/// in it, sorted.
pub fn photo_labels(folders: &Folders) -> Result<Vec<String>> {
    labels(folders, "photos", MAX_PHOTOS)
}

/// The folders holding photos, sorted, for a model that learns from good
/// photos: one folder of them will do.
pub fn good_photo_labels(folders: &Folders) -> Result<Vec<String>> {
    let full: Vec<(&String, usize)> = folders
        .iter()
        .filter(|(_, files)| !files.is_empty())
        .map(|(name, files)| (name, files.len()))
        .collect();
    match full.as_slice() {
        [(_, n)] if *n > MAX_PHOTOS => Err(Error::Table(format!("at most {MAX_PHOTOS} photos"))),
        [(name, _)] => Ok(vec![(*name).clone()]),
        _ => photo_labels(folders),
    }
}

/// The folders holding any of what, sorted.
fn labels(folders: &Folders, what: &str, most: usize) -> Result<Vec<String>> {
    use mimir_data::table::MAX_CLASSES;
    let full = || folders.iter().filter(|(_, files)| !files.is_empty());
    let labels: Vec<String> = full().map(|(name, _)| name.clone()).collect();
    let total: usize = full().map(|(_, files)| files.len()).sum();
    let bad = match labels.as_slice() {
        [] => format!(
            "the ZIP has no {what} in folders. Put the {what} of each answer in a folder named after it"
        ),
        [one] => format!(
            "all {what} are in one folder, {}, so there is nothing to tell apart. Add a folder for each other answer",
            mimir_data::text::go_quote(one)
        ),
        l if l.len() > MAX_CLASSES => format!("at most {MAX_CLASSES} folders"),
        _ if total > most => format!("at most {most} {what}"),
        _ => return Ok(labels),
    };
    Err(Error::Table(bad))
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;
    use crate::zip::tests::{written, zip};

    /// The ZIP with these at `to` once it is written, and their paths there.
    fn put(a: &Archive, names: &[String], to: Place) -> (Vec<u8>, Vec<String>) {
        let (new, now) = a.with_moved(names, to).unwrap();
        (written(&new.unwrap()), now)
    }

    /// Whether these are at `to` already.
    fn there(a: &Archive, names: &[String], to: Place) -> bool {
        let (new, now) = a.with_moved(names, to).unwrap();
        new.is_none() && now == names
    }

    /// The same for a newer ZIP, moved as an older one was.
    fn moved_as(a: &Archive, old: &Archive) -> (Vec<u8>, usize) {
        let (new, n) = a.moved_as_in(old).unwrap().unwrap();
        (written(&new), n)
    }

    #[test]
    fn a_zipped_folder_reads_like_its_content() {
        let z = zip(&[
            ("shop/cat/1.png", b"x"),
            ("shop/cat/2.jpg", b"x"),
            ("shop/dog/1.png", b"x"),
            ("shop/dog/note.txt", b"x"),
            ("shop/loose.png", b"x"),
            ("__MACOSX/shop/cat/1.png", b"x"),
            ("shop/.DS_Store", b"x"),
        ]);
        let a = Archive::open(&z).unwrap();
        let (folders, loose) = a.folders();
        assert_eq!(photo_labels(&folders).unwrap(), ["cat", "dog"]);
        assert_eq!(folders["cat"], ["cat/1.png", "cat/2.jpg"]);
        assert_eq!(loose, 1);
        assert_eq!(a.read("dog/1.png", 10).unwrap(), b"x");
        assert_eq!(
            a.read("dog/2.png", 10).unwrap_err().to_string(),
            "training: bad table: dog/2.png is missing from the ZIP"
        );
    }

    #[test]
    fn a_photo_is_found_by_what_a_cell_says() {
        let z = zip(&[
            ("data.csv", b"photo,answer\n"),
            ("photos/a.png", b"x"),
            ("more/b.png", b"x"),
            ("c.txt", b"x"),
        ]);
        let a = Archive::open(&z).unwrap();
        for (cell, want) in [
            ("a.png", Some("photos/a.png")),
            ("photos/a.png", Some("photos/a.png")),
            (r"C:\pictures\b.png", Some("more/b.png")),
            ("c.txt", None),
            ("", None),
        ] {
            assert_eq!(a.find("data.csv", cell), want, "{cell}");
        }
    }

    #[test]
    fn what_a_zip_lacks_is_said() {
        let say = |files: &[(&str, &[u8])]| {
            let z = zip(files);
            let a = Archive::open(&z).unwrap();
            (
                a.table().map(|(n, _)| n).map_err(|e| e.to_string()),
                photo_labels(&a.folders().0).map_err(|e| e.to_string()),
            )
        };
        let (table, labels) = say(&[("a/1.png", b"x")]);
        assert_eq!(
            table.unwrap_err(),
            "training: bad table: the ZIP needs a data.csv next to the photos folder"
        );
        assert_eq!(labels.unwrap_err(), "training: bad table: all photos are in one folder, \"a\", so there is nothing to tell apart. Add a folder for each other answer");
        let (table, labels) = say(&[("a.csv", b"x"), ("b.csv", b"x")]);
        assert_eq!(
            table.unwrap_err(),
            "training: bad table: the ZIP has several tables; name the one to learn from data.csv"
        );
        assert_eq!(labels.unwrap_err(), "training: bad table: the ZIP has no photos in folders. Put the photos of each answer in a folder named after it");
        assert_eq!(
            say(&[("x/b.csv", b"x"), ("Data.csv", b"x")]).0.unwrap(),
            "Data.csv"
        );
        assert_eq!(
            Archive::open(b"id,answer").err().unwrap().to_string(),
            "training: bad table: that isn't a ZIP file"
        );
    }

    fn paths(a: &Archive) -> Vec<String> {
        a.names().map(str::to_owned).collect()
    }

    fn list(names: &[&str]) -> Vec<String> {
        names.iter().map(|n| (*n).to_owned()).collect()
    }

    #[test]
    fn a_photo_is_moved_and_goes_back() {
        let z = zip(&[
            ("shop/cat/1.png", b"cat 1"),
            ("shop/cat/old/2.png", b"cat 2"),
            ("shop/dog/1.png", b"dog 1"),
            ("shop/.DS_Store", b"x"),
        ]);
        let a = Archive::open(&z).unwrap();
        let before = paths(&a);
        let both = list(&["cat/1.png", "cat/old/2.png"]);
        // A name that is there already gets a number.
        let (moved, now) = put(&a, &both, Place::Folder("dog"));
        assert_eq!(now, ["dog/1 (2).png", "dog/2.png"]);
        let b = Archive::open(&moved).unwrap();
        assert_eq!(paths(&b), ["dog/1 (2).png", "dog/1.png", "dog/2.png"]);
        assert_eq!(b.read("dog/1 (2).png", 10).unwrap(), b"cat 1");
        assert_eq!(b.came_as("dog/1 (2).png"), Some("cat/1.png"));
        assert_eq!(b.came_as("dog/1.png"), None);
        assert_eq!(b.moved().count(), 2);

        // Moved on, it still knows where it came from, and takes the name it
        // had there again.
        let (third, now) = put(&b, &now[..1], Place::Folder("bird"));
        assert_eq!(now, ["bird/1.png"]);
        let c = Archive::open(&third).unwrap();
        let (fourth, now) = put(&c, &now, Place::Folder("cat"));
        assert_eq!(now, ["cat/1.png"]);
        let d = Archive::open(&fourth).unwrap();
        assert_eq!(d.moved().collect::<Vec<_>>(), ["dog/2.png"]);

        let all: Vec<String> = d.moved().map(str::to_owned).collect();
        let (last, _) = put(&d, &all, Place::Back);
        let e = Archive::open(&last).unwrap();
        assert_eq!((paths(&e), e.moved().count()), (before, 0));
        assert_eq!(e.read("cat/old/2.png", 10).unwrap(), b"cat 2");

        let gone = a.with_moved(&list(&["cat/9.png"]), Place::Back);
        assert_eq!(
            gone.unwrap_err().to_string(),
            "training: bad table: cat/9.png is missing from the ZIP"
        );
    }

    #[test]
    fn a_photo_is_left_out_and_kept() {
        let z = zip(&[
            ("cat/1.png", b"cat"),
            ("dog/1.png", b"dog"),
            ("loose.png", b"?"),
        ]);
        let a = Archive::open(&z).unwrap();
        let two = list(&["cat/1.png", "loose.png"]);
        let (out, now) = put(&a, &two, Place::LeftOut);
        assert_eq!(now, [".left-out/cat/1.png", ".left-out/loose.png"]);
        let b = Archive::open(&out).unwrap();
        assert_eq!(paths(&b), ["dog/1.png"]);
        assert_eq!(b.left_out().collect::<Vec<_>>(), now);
        assert_eq!(b.read(&now[0], 10).unwrap(), b"cat");
        // Left out again, it stays as it is.
        assert!(there(&b, &now, Place::LeftOut));
        // One in no folder can be given one.
        let (given, now) = put(&b, &now[1..], Place::Folder("cat"));
        assert_eq!(now, ["cat/loose.png"]);
        let c = Archive::open(&given).unwrap();
        assert_eq!(c.came_as("cat/loose.png"), Some("loose.png"));
        assert_eq!(c.moved().collect::<Vec<_>>(), now);
        let all: Vec<String> = c.moved().chain(c.left_out()).map(str::to_owned).collect();
        let (back, _) = put(&c, &all, Place::Back);
        let d = Archive::open(&back).unwrap();
        assert_eq!(paths(&d), ["cat/1.png", "dog/1.png", "loose.png"]);
    }

    #[test]
    fn a_photo_that_belongs_where_it_is_stays_there() {
        let z = zip(&[("cat/1.png", b"cat"), ("dog/1.png", b"dog")]);
        let a = Archive::open(&z).unwrap();
        let settled = |a: &Archive| -> Vec<String> {
            let all = a.names().filter(|name| a.is_settled(name));
            all.map(str::to_owned).collect()
        };
        assert!(settled(&a).is_empty());
        let one = list(&["cat/1.png"]);
        let (stays, now) = put(&a, &one, Place::Stay);
        let b = Archive::open(&stays).unwrap();
        assert_eq!((&now, settled(&b)), (&one, one.clone()));
        assert_eq!(
            (b.moved().count(), b.read(&one[0], 10).unwrap()),
            (0, b"cat".to_vec())
        );
        // Said twice it is the same, and it can be taken back.
        assert!(there(&b, &one, Place::Stay));
        assert!(there(&b, &one, Place::Folder("cat")));
        let (back, now) = put(&b, &one, Place::Back);
        let back = Archive::open(&back).unwrap();
        assert_eq!((now, settled(&back)), (one.clone(), Vec::new()));
        // A newer ZIP knows it, and so does one it is moved in.
        let (newer, moved) = moved_as(&a, &b);
        assert_eq!((newer == stays, moved), (true, 0));
        let (away, now) = put(&b, &one, Place::Folder("dog"));
        let c = Archive::open(&away).unwrap();
        assert_eq!(
            (c.came_as(&now[0]), settled(&c)),
            (Some("cat/1.png"), now.clone())
        );
        // Where it was moved to is where it stays already.
        assert!(there(&c, &now, Place::Stay));
        let (out, now) = put(&b, &one, Place::LeftOut);
        let d = Archive::open(&out).unwrap();
        assert!(there(&d, &now, Place::Stay));
    }

    #[test]
    fn a_newer_zip_is_moved_as_the_one_before() {
        let old = [
            ("cat/1.png", b"cat".as_slice()),
            ("cat/2.png", b"dog"),
            ("cat/3.png", b"blur"),
            ("dog/1.png", b"dogs"),
        ];
        let z = zip(&old);
        let a = Archive::open(&z).unwrap();
        let (z, _) = put(&a, &list(&["cat/2.png"]), Place::Folder("dog"));
        let a = Archive::open(&z).unwrap();
        let (z, _) = put(&a, &list(&["cat/3.png"]), Place::LeftOut);
        let old = Archive::open(&z).unwrap();

        // A new photo, and another photo under a name there was.
        let z = zip(&[
            ("all/cat/1.png", b"cat"),
            ("all/cat/2.png", b"dog"),
            ("all/cat/3.png", b"good"),
            ("all/cat/4.png", b"new"),
            ("all/dog/1.png", b"dogs"),
        ]);
        let new = Archive::open(&z).unwrap();
        let (moved, n) = moved_as(&new, &old);
        let b = Archive::open(&moved).unwrap();
        assert_eq!(n, 1);
        assert_eq!(
            paths(&b),
            [
                "cat/1.png",
                "cat/3.png",
                "cat/4.png",
                "dog/1.png",
                "dog/2.png"
            ]
        );
        assert!(new.moved_as_in(&new).unwrap().is_none());
    }

    /// The comments of a ZIP are whoever made it's to write, so one that
    /// names a path another file has is not gone by.
    #[test]
    fn a_note_that_cant_be_true_is_passed_over() {
        let z = zip(&[("a/1.png", b"1"), ("b/1.png", b"2"), ("b/2.png", b"3")]);
        for (note, want) in [
            ("a/1.png", None),
            ("../1.png", None),
            ("/a/3.png", None),
            (".left-out/1.png", None),
            ("", None),
            ("a/3.png", Some("a/3.png")),
        ] {
            let note = format!("{CAME_AS}{note}");
            let noted = zip::rewrite(&z, |e| Change {
                comment: (e.name == "b/1.png").then_some(&note),
                ..Change::default()
            });
            let noted = written(&noted.unwrap());
            let a = Archive::open(&noted).unwrap();
            assert_eq!(a.came_as("b/1.png"), want, "{note}");
            // Without a note that can be, there is nowhere to go back to.
            let (back, now) = a.with_moved(&list(&["b/1.png"]), Place::Back).unwrap();
            assert_eq!(now, [want.unwrap_or("b/1.png")], "{note}");
            let back = back.map(|new| Archive::to_be(&new).unwrap().names().count());
            assert_eq!(back, want.map(|_| 3), "{note}");
        }
    }

    #[test]
    fn a_move_that_hides_the_folders_is_refused() {
        let z = zip(&[("a/x/1.png", b"1"), ("a/x/2.png", b"2"), ("b/1.png", b"3")]);
        let a = Archive::open(&z).unwrap();
        let e = a.with_moved(&list(&["b/1.png"]), Place::LeftOut);
        assert!(e.unwrap_err().to_string().contains("nothing to tell apart"));
    }

    #[test]
    fn a_photo_goes_to_no_folder_and_back() {
        let z = zip(&[("heap/a.jpg", b"1"), ("heap/b.jpg", b"2"), ("b.jpg", b"3")]);
        let a = Archive::open(&z).unwrap();
        let (z, now) = put(&a, &list(&["heap/a.jpg", "heap/b.jpg"]), Place::Loose);
        assert_eq!(now, ["a.jpg", "b (2).jpg"]);
        let a = Archive::open(&z).unwrap();
        assert_eq!(a.folders(), (Folders::new(), 3));
        assert_eq!(a.came_as("b (2).jpg"), Some("heap/b.jpg"));
        // Sorted from there, and taken back to there.
        let (z, now) = put(&a, &list(&["a.jpg"]), Place::Folder("cat"));
        assert_eq!(now, ["cat/a.jpg"]);
        let a = Archive::open(&z).unwrap();
        let (z, now) = put(&a, &now, Place::Loose);
        assert_eq!(now, ["a.jpg"]);
        let a = Archive::open(&z).unwrap();
        // A newer ZIP of the same has them in none too.
        let newer = zip(&[("heap/a.jpg", b"1"), ("heap/c.jpg", b"4"), ("b.jpg", b"3")]);
        let newer = Archive::open(&newer).unwrap();
        let (z, n) = moved_as(&newer, &a);
        assert_eq!(
            (paths(&Archive::open(&z).unwrap()), n),
            (list(&["a.jpg", "b.jpg", "heap/c.jpg"]), 1)
        );
        let (z, now) = put(&a, &now, Place::Back);
        assert_eq!(now, ["heap/a.jpg"]);
        assert_eq!(Archive::open(&z).unwrap().came_as("heap/a.jpg"), None);
    }

    #[test]
    fn photos_are_added_to_their_folders() {
        let z = zip(&[("pets/Cat/1.jpg", b"1"), ("pets/dog/2.jpg", b"2")]);
        let a = Archive::open(&z).unwrap();
        let more = zip(&[
            ("new/cat/1.jpg", b"5"),     // another with a name that is taken
            ("new/cat/again.jpg", b"2"), // there already, under dog
            ("new/bird/3.jpg", b"3"),    // in a folder there is none of
            ("new/Bird/4.jpg", b"4"),
            ("new/7.jpg", b"7"),
            ("new/copy of 7.jpg", b"7"),
            ("new/notes.txt", b"8"),
        ]);
        let more = Archive::open(&more).unwrap();
        let (new, added) = a.with_added(&more, is_photo_name, false).unwrap();
        assert_eq!(added.names, ["7.jpg", "4.jpg", "3.jpg", "Cat/1 (2).jpg"]);
        assert_eq!(
            (added.same, added.strange.as_slice()),
            (2, &["Bird".to_owned()][..])
        );
        let zip = written(&new.unwrap());
        let now = Archive::open(&zip).unwrap();
        assert_eq!(now.folders().1, 3);
        assert_eq!(now.read("Cat/1 (2).jpg", 10).unwrap(), b"5");
        assert_eq!(now.read("Cat/1.jpg", 10).unwrap(), b"1");
        // They came this way, and were not moved.
        assert_eq!(now.moved().count(), 0);

        let (new, added) = a.with_added(&more, is_photo_name, true).unwrap();
        assert_eq!(
            added.names,
            ["7.jpg", "Bird/4.jpg", "Bird/3.jpg", "Cat/1 (2).jpg"]
        );
        // What is there already comes to nothing.
        let zip = written(&new.unwrap());
        let now = Archive::open(&zip).unwrap();
        let (new, again) = now.with_added(&more, is_photo_name, true).unwrap();
        assert_eq!((again.names.len(), again.same), (0, 6));
        assert!(new.is_none());
    }

    #[test]
    fn a_folder_has_a_plain_name() {
        assert_eq!(folder_name("  Golden cat ").unwrap(), "Golden cat");
        assert_eq!(folder_name("kucing \u{1f408}").unwrap(), "kucing \u{1f408}");
        for bad in ["", "  ", "a/b", r"a\b", "..", ".cat", "__MACOSX", "a\nb"] {
            assert!(folder_name(bad).is_err(), "{bad:?}");
        }
        assert!(folder_name(&"x".repeat(101)).is_err());
    }

    #[test]
    fn the_table_of_a_zip_is_put_in_plain_form() {
        let rows: String = (0..20).map(|i| format!("p{i}.png;{i},5\n")).collect();
        let csv = format!("photo;price\n{rows}");
        let z = zip(&[("photos/p1.png", b"x"), ("data.csv", csv.as_bytes())]);
        let (new, columns) = tidy_archive(&z, &[]).unwrap();
        let new = written(&new.unwrap());
        let a = Archive::open(&new).unwrap();
        let table = String::from_utf8(a.table().unwrap().1).unwrap();
        assert!(table.starts_with("photo,price\np0.png,0.5\n"), "{table}");
        assert_eq!(a.read("photos/p1.png", 10).unwrap(), b"x");
        assert_eq!(columns.len(), 2);
        assert!(tidy_archive(&new, &[]).unwrap().0.is_none());

        // The mark a spreadsheet begins it with goes too, and nothing else.
        let csv = "\"photo\",price\np1.png,5\n";
        let marked = format!("\u{feff}{csv}");
        let z = zip(&[("photos/p1.png", b"x"), ("data.csv", marked.as_bytes())]);
        let new = written(&tidy_archive(&z, &[]).unwrap().0.unwrap());
        let a = Archive::open(&new).unwrap();
        assert_eq!(a.table().unwrap().1, csv.as_bytes());
        assert!(tidy_archive(&new, &[]).unwrap().0.is_none());
    }
}
