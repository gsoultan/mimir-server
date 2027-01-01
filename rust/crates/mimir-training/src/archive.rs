// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! An uploaded ZIP: photos or sounds sorted into one folder per answer, or a
//! data.csv with the photos it names.

use std::collections::BTreeMap;

use mimir_arch::media;
use mimir_data::schema::{ext, is_photo_name, Column};
use mimir_data::{csv, tidy};

use crate::error::{Error, Result};
use crate::paths;
use crate::refresh::keep_picks;
use crate::zip::{self, Bad, Entry};

/// The most files a ZIP may hold, the most photos and sounds one dataset
/// may, and the largest ZIP.
pub const MAX_ARCHIVE_FILES: usize = 100_000;
pub const MAX_PHOTOS: usize = 30_000;
pub const MAX_SOUNDS: usize = 20_000;
pub const MAX_ARCHIVE_BYTES: usize = 200 << 20;

/// The most a table in a ZIP may hold, and a photo or a sound.
const MAX_TABLE: usize = 64 << 20;
const MAX_MEDIA: usize = 20 << 20;

/// The files of each folder, by its name.
pub type Folders = BTreeMap<String, Vec<String>>;

/// An uploaded ZIP and what is in it.
pub struct Archive<'a> {
    zip: &'a [u8],
    /// The files by path, without a folder every file shares.
    files: BTreeMap<String, Entry>,
}

fn not_zip() -> Error {
    Error::table("that isn't a ZIP file")
}

impl<'a> Archive<'a> {
    /// Reads a ZIP's list of files.
    pub fn open(b: &'a [u8]) -> Result<Archive<'a>> {
        if b.len() > MAX_ARCHIVE_BYTES {
            return Err(Error::Table(format!(
                "ZIP files up to {} MB work here",
                MAX_ARCHIVE_BYTES >> 20
            )));
        }
        let list = zip::entries(b, MAX_ARCHIVE_FILES).map_err(|e| match e {
            Bad::TooMany => Error::Table(format!("at most {MAX_ARCHIVE_FILES} files in one ZIP")),
            _ => not_zip(),
        })?;
        let mut files: BTreeMap<String, Entry> = list
            .into_iter()
            .filter(|e| !e.folder)
            .map(|e| (paths::clean(&e.name.replace('\\', "/")), e))
            .filter(|(name, _)| !hidden(name))
            .collect();
        // Zipping a folder puts everything under that folder's name; drop
        // it.
        while let Some(top) = shared_folder(&files) {
            files = files
                .into_iter()
                .map(|(name, e)| (name.get(top.len() + 1..).unwrap_or_default().to_owned(), e))
                .collect();
        }
        Ok(Archive { zip: b, files })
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
        media::photo_of(&self.read(name, MAX_MEDIA)?, side).map_err(|e| Error::Other(e.0))
    }

    /// A sound's samples.
    pub fn sound(&self, name: &str) -> Result<Vec<i16>> {
        media::sound(&self.read(name, MAX_MEDIA)?).map_err(|e| Error::Other(e.0))
    }

    /// A file's bytes, refusing more than limit.
    pub fn read(&self, name: &str, limit: usize) -> Result<Vec<u8>> {
        let e = self
            .files
            .get(name)
            .ok_or_else(|| Error::Table(format!("{name} is missing from the ZIP")))?;
        zip::read(self.zip, e, limit).map_err(|e| match e {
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
fn shared_folder(files: &BTreeMap<String, Entry>) -> Option<String> {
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

/// Files a computer adds to a ZIP by itself.
fn hidden(name: &str) -> bool {
    name.split('/').any(|part| {
        part.starts_with('.') || part == "__MACOSX" || part.eq_ignore_ascii_case("Thumbs.db")
    })
}

/// Puts the table of a ZIP in plain form (see `mimir_data::tidy`): the
/// new ZIP, and its columns with how they are written. None for the ZIP
/// when its table is plain already.
pub fn tidy_archive(b: &[u8], known: &[Column]) -> Result<(Option<Vec<u8>>, Vec<Column>)> {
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
    let zip = zip::replace(b, &entry.name, plain).map_err(|_| not_zip())?;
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
    use crate::zip::tests::zip;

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

    #[test]
    fn the_table_of_a_zip_is_put_in_plain_form() {
        let rows: String = (0..20).map(|i| format!("p{i}.png;{i},5\n")).collect();
        let csv = format!("photo;price\n{rows}");
        let z = zip(&[("photos/p1.png", b"x"), ("data.csv", csv.as_bytes())]);
        let (new, columns) = tidy_archive(&z, &[]).unwrap();
        let new = new.unwrap();
        let a = Archive::open(&new).unwrap();
        let table = String::from_utf8(a.table().unwrap().1).unwrap();
        assert!(table.starts_with("photo,price\np0.png,0.5\n"), "{table}");
        assert_eq!(a.read("photos/p1.png", 10).unwrap(), b"x");
        assert_eq!(columns.len(), 2);
        assert_eq!(tidy_archive(&new, &[]).unwrap().0, None);

        // The mark a spreadsheet begins it with goes too, and nothing else.
        let csv = "\"photo\",price\np1.png,5\n";
        let marked = format!("\u{feff}{csv}");
        let z = zip(&[("photos/p1.png", b"x"), ("data.csv", marked.as_bytes())]);
        let new = tidy_archive(&z, &[]).unwrap().0.unwrap();
        let a = Archive::open(&new).unwrap();
        assert_eq!(a.table().unwrap().1, csv.as_bytes());
        assert_eq!(tidy_archive(&new, &[]).unwrap().0, None);
    }
}
