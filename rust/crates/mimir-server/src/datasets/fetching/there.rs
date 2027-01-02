// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! What there is to read in a folder of storage, or in a ZIP there. Of a ZIP only
//! its list is read at first, and then the parts of it that hold what is wanted,
//! so that one of any size works.

use std::ops::Range;
use std::sync::Arc;

use mimir_data::schema::{ext, is_photo_name, is_sound_name};
use mimir_os::cpus;
use mimir_training::archive::hidden;
use mimir_training::{listed, BadZip, Listed, ZipEntry};

use crate::datasets::archs;
use crate::files;
use crate::storage::{Bad, Client, Files};

/// How many files of a folder, or of a ZIP, are looked at.
const MOST_FILES: usize = 1_000_000;

/// The most of a ZIP that is read for the list of its files.
const MAX_LIST: u64 = 256 << 20;

/// How much of its end is read first: the list of some thousand files.
const FIRST: u64 = 1 << 20;

/// The most a photo or a sound may have, and a table beside them.
const MAX_MEDIA: u64 = 20 << 20;
const MAX_TABLE: u64 = 64 << 20;

/// Files that are close together in a ZIP are read in one go, of so many bytes,
/// with at most this much between them that nobody wants.
const TOGETHER: u64 = 8 << 20;
const BETWEEN: u64 = 256 << 10;

/// A file to read.
#[derive(Debug)]
pub struct File {
    /// Its path below the folder, or in the ZIP.
    pub name: String,
    pub size: u64,
    at: At,
}

#[derive(Debug)]
enum At {
    Key(String),
    In(ZipEntry),
}

impl File {
    pub fn is_table(&self) -> bool {
        is_table(&self.name)
    }
}

/// Whether a file is a table, beside photos.
pub fn is_table(name: &str) -> bool {
    ext(name).eq_ignore_ascii_case(".csv")
}

/// Files that are read in one go.
#[derive(Debug)]
pub struct Run {
    /// Where they are in the ZIP.
    part: Option<Range<u64>>,
    /// Their places in [`There::files`].
    pub files: Vec<usize>,
    /// What they take in memory.
    pub bytes: u64,
}

/// What there is.
pub struct There {
    from: Client,
    /// The ZIP they are all in.
    zip: Option<String>,
    pub files: Arc<[File]>,
    /// Photos or sounds that are too large.
    pub skipped: usize,
}

impl There {
    /// Looks at the folder, or the ZIP, `path` for what a dataset of `kind`
    /// learns from.
    pub async fn look(from: &Client, path: &str, kind: i32) -> Result<There, Bad> {
        let found = from.find_up_to(path, MOST_FILES).await?;
        let zip = match (found.single, found.objects.first()) {
            (true, Some(o)) => {
                if !ext(&o.key).eq_ignore_ascii_case(".zip") {
                    return Err("pick a .zip file or a folder".to_owned());
                }
                let entries = list(from, &o.key, o.size).await?;
                Some((o.key.clone(), entries))
            }
            _ => None,
        };
        // A million names take a moment.
        let (zip, wanted) = cpus::aside(move || match zip {
            Some((key, entries)) => (Some(key), wanted(in_zip(entries), kind)),
            None => (None, wanted(in_folder(&found), kind)),
        })
        .await;
        let (files, skipped) = wanted?;
        Ok(There {
            from: from.clone(),
            zip,
            files: files.into(),
            skipped,
        })
    }

    /// These files in as few goes as they can be read in.
    pub fn runs(&self, picked: &[usize]) -> Vec<Run> {
        let mut here: Vec<(Range<u64>, usize, u64)> = Vec::new();
        let mut out = Vec::new();
        for &i in picked {
            let Some(f) = self.files.get(i) else { continue };
            match &f.at {
                At::Key(_) => out.push(Run {
                    part: None,
                    files: vec![i],
                    bytes: f.size,
                }),
                At::In(e) => here.push((e.place(), i, f.size)),
            }
        }
        here.sort_by_key(|(place, ..)| place.start);
        let mut last: Option<Run> = None;
        for (place, i, size) in here {
            if let Some(run) = &mut last {
                if let Some(part) = &mut run.part {
                    let near = place.start <= part.end.saturating_add(BETWEEN);
                    let end = part.end.max(place.end);
                    let bytes = run.bytes + size;
                    if near && end - part.start <= TOGETHER && bytes <= 2 * TOGETHER {
                        part.end = end;
                        run.bytes = bytes;
                        run.files.push(i);
                        continue;
                    }
                }
            }
            out.extend(last.replace(Run {
                part: Some(place),
                files: vec![i],
                bytes: size,
            }));
        }
        out.extend(last);
        for run in &mut out {
            // What it is unpacked from is there at the same time.
            run.bytes += run.part.as_ref().map_or(0, |part| part.end - part.start);
        }
        out
    }

    /// The files of a run, by their places; None for one that went away or that
    /// can't be read.
    pub async fn read(&self, run: &Run) -> Result<Vec<(usize, Option<Vec<u8>>)>, Bad> {
        let (Some(zip), Some(part)) = (&self.zip, &run.part) else {
            let mut out = Vec::with_capacity(run.files.len());
            for &i in &run.files {
                let Some(f) = self.files.get(i) else { continue };
                let At::Key(key) = &f.at else { continue };
                let most = if f.is_table() { MAX_TABLE } else { MAX_MEDIA };
                out.push((i, self.from.patiently(key, None, most as usize).await?));
            }
            return Ok(out);
        };
        let most = usize::try_from(part.end - part.start).unwrap_or(usize::MAX);
        let read = self.from.patiently(zip, Some(part.clone()), most).await?;
        let body = read.ok_or_else(|| format!("{zip} went away while it was read"))?;
        let entries: Vec<(usize, ZipEntry)> = (run.files.iter())
            .filter_map(|&i| match &self.files.get(i)?.at {
                At::In(e) => Some((i, e.clone())),
                At::Key(_) => None,
            })
            .collect();
        let from = part.start;
        Ok(files::work(body.len(), move || {
            let read = |e: &ZipEntry| {
                let size = usize::try_from(e.size).unwrap_or(usize::MAX);
                e.read_from(&body, from, size).ok()
            };
            entries.iter().map(|(i, e)| (*i, read(e))).collect()
        })
        .await)
    }
}

/// The list of the files in the ZIP `key` of `size` bytes.
async fn list(from: &Client, key: &str, size: u64) -> Result<Vec<ZipEntry>, Bad> {
    let mut end = FIRST.min(size);
    loop {
        if end == 0 {
            return Err("the file is empty".to_owned());
        }
        if end > MAX_LIST {
            return Err(format!("more than {MOST_FILES} files are in the ZIP"));
        }
        let part = size - end..size;
        let tail = from.patiently(key, Some(part), end as usize).await?;
        let tail = tail.ok_or("that file isn't in the bucket")?;
        let told = cpus::aside(move || listed(&tail, size, MOST_FILES)).await;
        match told {
            Ok(Listed::Files(entries)) => return Ok(entries),
            // More of the end than was asked for last time.
            Ok(Listed::Needs(n)) if n > end => end = n.min(size),
            Err(BadZip::TooMany) => {
                return Err(format!("more than {MOST_FILES} files are in the ZIP"))
            }
            _ => return Err("that isn't a ZIP file".to_owned()),
        }
    }
}

fn in_zip(entries: Vec<ZipEntry>) -> impl Iterator<Item = File> {
    let files = entries.into_iter().filter(|e| !e.folder);
    files.map(|e| File {
        name: e.name.replace('\\', "/"),
        size: e.size,
        at: At::In(e),
    })
}

fn in_folder(found: &Files) -> impl Iterator<Item = File> + '_ {
    found.objects.iter().map(|o| File {
        name: found.name(o).to_owned(),
        size: o.size,
        at: At::Key(o.key.clone()),
    })
}

/// Those of the files that a dataset of `kind` has a use for, and how many more
/// there are that are too large.
fn wanted(all: impl Iterator<Item = File>, kind: i32) -> Result<(Vec<File>, usize), Bad> {
    let (mut files, mut skipped) = (Vec::new(), 0);
    for f in all {
        let media = match kind {
            archs::SOUNDS => is_sound_name(&f.name),
            _ => is_photo_name(&f.name),
        };
        let table = matches!(kind, archs::PHOTO_TABLE | archs::BOXES) && f.is_table();
        if hidden(&f.name) || !(media || table) {
            continue;
        }
        if table && f.size > MAX_TABLE {
            return Err(format!(
                "{} is bigger than the {} MB a table may have",
                f.name,
                MAX_TABLE >> 20
            ));
        }
        if media && f.size > MAX_MEDIA {
            skipped += 1;
            continue;
        }
        files.push(f);
    }
    Ok((files, skipped))
}
