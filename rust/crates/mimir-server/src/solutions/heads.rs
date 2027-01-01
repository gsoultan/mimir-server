// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! What lists kept as files hold, in few words: their columns, and how many
//! rows they have. People are shown it with their solutions, every few seconds
//! while one runs, so it is remembered for as long as a file stays the same,
//! and a long list is only gone through where its rows are asked for.
//!
//! What is remembered takes [`MOST`] bytes at most. Then it is forgotten, and
//! found out again when it is asked for.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{LazyLock, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, SystemTime};

use kinetio::time::timeout;

use super::shared::SHARED;
use super::table::{no_header, no_row, Table, Unread, MAX_LIST_ROWS};
use crate::csv::Record;
use crate::files;
use crate::rows::{clean_header, Rows};

const MOST: usize = 8 << 20;
/// About what a column takes besides the letters of its name, and a file
/// besides its path and columns.
const COLUMN: usize = size_of::<String>();
const FILE: usize = 200;
/// How long to wait for the rows of a list to be counted. Once begun, that goes
/// on to its end all the same, so that whoever asks next knows.
const PATIENCE: Duration = Duration::from_secs(10);

/// Which file is at a path: another takes its place when a list changes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Version {
    size: u64,
    changed: Option<SystemTime>,
    #[cfg(unix)]
    inode: u64,
}

impl Version {
    /// The file at `path` now; none when there is none.
    pub async fn of(path: &Path) -> Option<Version> {
        let file = kinetio::fs::metadata(path).await.ok()?;
        file.is_file().then(|| Version {
            size: file.len(),
            changed: file.modified().ok(),
            #[cfg(unix)]
            inode: file.ino(),
        })
    }

    fn is_small(&self) -> bool {
        usize::try_from(self.size).is_ok_and(|size| size <= files::SMALL)
    }
}

/// What a list holds.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Head {
    pub columns: Vec<String>,
    /// None when they weren't counted.
    pub rows: Option<usize>,
}

struct Known {
    file: Version,
    /// None when it can't be read as a list.
    head: Option<Head>,
    bytes: usize,
}

#[derive(Default)]
struct Heads {
    of: HashMap<PathBuf, Known>,
    bytes: usize,
}

static HEADS: LazyLock<Mutex<Heads>> = LazyLock::new(Mutex::default);

fn lock() -> MutexGuard<'static, Heads> {
    // What is left in it is right, whatever happened to who held it.
    HEADS.lock().unwrap_or_else(PoisonError::into_inner)
}

/// What is known of `file` at `path`, if anything, or, when its rows `count`,
/// if they are known too.
fn known(path: &Path, file: Version, count: bool) -> Option<Option<Head>> {
    let heads = lock();
    let known = heads.of.get(path).filter(|known| known.file == file)?;
    let counted = known.head.as_ref().is_none_or(|head| head.rows.is_some());
    (counted || !count).then(|| known.head.clone())
}

fn keep(path: &Path, file: Version, head: Option<Head>) {
    let columns = head.iter().flat_map(|head| &head.columns);
    let columns = columns.map(|name| COLUMN + name.len()).sum::<usize>();
    let bytes = FILE + path.as_os_str().len() + columns;
    if bytes > MOST {
        return;
    }
    let mut heads = lock();
    let full = heads.bytes + bytes > MOST;
    let before = full.then(|| std::mem::take(&mut *heads));
    let known = Known { file, head, bytes };
    let old = heads.of.insert(path.to_owned(), known);
    heads.bytes += bytes;
    heads.bytes -= old.map_or(0, |old| old.bytes);
    drop(heads);
    if before.is_some() {
        files::let_go(before);
    }
}

/// Remembers what `table` was read as from `file` at `path`.
pub(super) fn remember(path: &Path, file: Version, table: &Table) {
    let head = Head {
        columns: table.header().to_vec(),
        rows: Some(table.count()),
    };
    keep(path, file, Some(head));
}

/// Reads what the list at `path` holds. It waits for the disk: not on a core.
fn read(path: &Path, count: bool) -> Result<Head, Unread> {
    let (header, mut rows) = Rows::open(path).map_err(|e| no_header(&e))?;
    let mut head = Head {
        columns: header.iter().map(|name| clean_header(name)).collect(),
        rows: None,
    };
    if count {
        let (mut n, mut row) = (0, Record::default());
        while rows.next(&mut row).map_err(|e| no_row(&e))? {
            n += 1;
            if n > MAX_LIST_ROWS {
                return Err(Unread::TooManyRows);
            }
        }
        head.rows = Some(n);
    }
    Ok(head)
}

/// What is known of the list at `path`, or else what is read of it.
fn find(path: &Path, file: Version, count: bool) -> Option<Head> {
    if let Some(head) = known(path, file, count) {
        return head;
    }
    let head = read(path, count);
    // One that the disk didn't give may be there the next time.
    if !matches!(head, Err(Unread::Gone)) {
        keep(path, file, head.clone().ok());
    }
    head.ok()
}

/// What the list kept at `path` holds; none when it can't be read as one. The
/// rows of a long one are only counted when `count` says so, and it says no
/// from then on when that takes too long.
pub(super) async fn of(path: PathBuf, count: &mut bool) -> Option<Head> {
    let file = Version::of(&path).await?;
    if let Some(head) = known(&path, file, *count) {
        return head;
    }
    if *count && !file.is_small() {
        let path = path.clone();
        let counted = SHARED.aside(move || find(&path, file, true));
        if let Ok(head) = timeout(PATIENCE, counted).await {
            return head;
        }
        *count = false;
    }
    files::aside(move || find(&path, file, file.is_small())).await
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
pub(super) mod tests {
    use super::*;
    use crate::solutions::lookup::tests::Folder;

    /// Writes `csv`, as long as what is there, into the file at `path` so that
    /// it looks the same as before: only whoever reads it again finds out.
    pub(in crate::solutions) fn rewrite(path: &Path, csv: &str) {
        let before = std::fs::metadata(path).unwrap();
        assert_eq!(before.len(), csv.len() as u64);
        std::fs::write(path, csv).unwrap();
        let file = std::fs::File::options().write(true).open(path).unwrap();
        file.set_modified(before.modified().unwrap()).unwrap();
    }

    fn head(columns: &[&str], rows: Option<usize>) -> Option<Head> {
        let columns = columns.iter().map(|c| (*c).to_owned()).collect();
        Some(Head { columns, rows })
    }

    #[test]
    fn says_what_a_kept_list_holds() {
        let folder = Folder::new();
        let path = Path::new(folder.data()).join("list.csv");
        let of = |csv: &str| {
            std::fs::write(&path, csv).unwrap();
            kinetio::block_on(of(path.clone(), &mut false))
        };
        let two = of("\u{feff} code , name\n1,a\n\n2,\"b\nc\"\n");
        assert_eq!(two, head(&["code", "name"], Some(2)));
        let quoted = of("\u{feff}\"Item, code\",name\n1,a\n");
        assert_eq!(quoted, head(&["Item, code", "name"], Some(1)));
        assert_eq!(of(""), None);
        assert_eq!(of("code\n"), head(&["code"], Some(0)));
        std::fs::remove_file(&path).unwrap();
        assert_eq!(kinetio::block_on(super::of(path, &mut true)), None);
    }

    #[test]
    fn a_long_list_is_gone_through_once_and_only_to_count_it() {
        let folder = Folder::new();
        let path = Path::new(folder.data()).join("list.csv");
        let long = |name: &str| format!("{name}\n{}", "1\n".repeat(files::SMALL));
        std::fs::write(&path, long("code")).unwrap();
        let of = |mut count: bool| kinetio::block_on(of(path.clone(), &mut count));
        assert_eq!(of(false), head(&["code"], None));
        rewrite(&path, &long("CODE"));
        assert_eq!(of(false), head(&["code"], None));
        assert_eq!(of(true), head(&["CODE"], Some(files::SMALL)));
        rewrite(&path, &long("Code"));
        assert_eq!(of(true), head(&["CODE"], Some(files::SMALL)));
        assert_eq!(of(false), head(&["CODE"], Some(files::SMALL)));
        // Another file is read again.
        let other = path.with_extension("new");
        std::fs::write(&other, "name\nA\n").unwrap();
        std::fs::rename(&other, &path).unwrap();
        assert_eq!(of(false), head(&["name"], Some(1)));
    }

    #[test]
    fn what_is_remembered_is_bounded() {
        let folder = Folder::new();
        let path = |i: usize| Path::new(folder.data()).join(i.to_string());
        std::fs::write(path(0), "").unwrap();
        let file = kinetio::block_on(Version::of(&path(0))).unwrap();
        let wide = |columns: usize| Head {
            columns: vec!["c".repeat(100); columns],
            rows: Some(1),
        };
        for i in 0..100 {
            keep(&path(i), file, Some(wide(1000)));
            assert_eq!(known(&path(i), file, true), Some(Some(wide(1000))));
            assert!(lock().bytes <= MOST);
        }
        keep(&path(200), file, Some(wide(MOST / 100)));
        assert_eq!(known(&path(200), file, true), None);
    }
}
