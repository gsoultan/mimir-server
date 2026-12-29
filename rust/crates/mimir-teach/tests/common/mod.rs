// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! The files of a ZIP in memory, as the crate that reads uploads gives
//! them, and the fixtures of the Go server.

#![allow(dead_code, clippy::unwrap_used, clippy::panic)]

use std::collections::BTreeMap;
use std::io::Read;

use mimir_data::schema::{ext, is_photo_name};
use mimir_teach::{Error, Files, Folders, Result};

/// The files of a ZIP by name.
#[derive(Default)]
pub struct Upload(pub BTreeMap<String, Vec<u8>>);

impl Upload {
    pub fn new(files: impl IntoIterator<Item = (String, Vec<u8>)>) -> Upload {
        Upload(files.into_iter().collect())
    }

    /// Reads a ZIP by the list at its end.
    pub fn unzip(b: &[u8]) -> Upload {
        let two = |at: usize| usize::from(u16::from_le_bytes([b[at], b[at + 1]]));
        let four = |at: usize| two(at) | two(at + 2) << 16;
        let end = (0..=b.len() - 22)
            .rev()
            .find(|&i| b[i..].starts_with(b"PK\x05\x06"))
            .unwrap();
        let mut at = four(end + 16);
        let mut files = BTreeMap::new();
        for _ in 0..two(end + 10) {
            let (method, size) = (two(at + 10), four(at + 20));
            let (name, extra, comment) = (two(at + 28), two(at + 30), two(at + 32));
            let local = four(at + 42);
            let path = String::from_utf8(b[at + 46..at + 46 + name].to_vec()).unwrap();
            let from = local + 30 + two(local + 26) + two(local + 28);
            let data = &b[from..from + size];
            let mut out = Vec::new();
            match method {
                0 => out.extend_from_slice(data),
                _ => {
                    let mut r = flate2::read::DeflateDecoder::new(data);
                    r.read_to_end(&mut out).unwrap();
                }
            }
            if !path.ends_with('/') {
                files.insert(path, out);
            }
            at += 46 + name + extra + comment;
        }
        Upload(without_shared_folder(files))
    }

    /// The files of a kind in each folder.
    pub fn folders(&self, is: impl Fn(&str) -> bool) -> Folders {
        let mut folders = Folders::new();
        for name in self.0.keys().filter(|n| is(n)) {
            if let Some((folder, _)) = name.split_once('/') {
                folders.entry(folder.into()).or_default().push(name.clone());
            }
        }
        folders
    }
}

/// Zipping a folder puts everything under that folder's name; this drops
/// it, as the Go server does, while there are folders or a table under it.
fn without_shared_folder(mut files: BTreeMap<String, Vec<u8>>) -> BTreeMap<String, Vec<u8>> {
    loop {
        let top = files.keys().next().and_then(|n| n.split_once('/'));
        let Some(top) = top.map(|(top, _)| format!("{top}/")) else {
            return files;
        };
        let inside = |n: &String| n.strip_prefix(&top).map(str::to_owned);
        let nested = |n: &String| inside(n).is_some_and(|n| n.contains('/') || ext(&n) == ".csv");
        if !files.keys().all(|n| n.starts_with(&top)) || !files.keys().any(nested) {
            return files;
        }
        files = files
            .into_iter()
            .map(|(n, b)| (inside(&n).unwrap(), b))
            .collect();
    }
}

/// Go's `path.Join`, for the paths here.
fn join(parts: &[&str]) -> String {
    let mut out: Vec<&str> = Vec::new();
    for part in parts.iter().flat_map(|p| p.split('/')) {
        match part {
            "" | "." => {}
            ".." => {
                out.pop();
            }
            part => out.push(part),
        }
    }
    out.join("/")
}

impl Files for Upload {
    fn names(&self) -> Vec<String> {
        self.0.keys().cloned().collect()
    }

    fn table(&self) -> Option<(String, Vec<u8>)> {
        let mut tables = self.0.iter().filter(|(n, _)| ext(n) == ".csv");
        let (name, b) = tables.next()?;
        tables.next().is_none().then(|| (name.clone(), b.clone()))
    }

    fn find(&self, table: &str, cell: &str) -> Option<String> {
        let cell = cell.trim().replace('\\', "/");
        if cell.is_empty() {
            return None;
        }
        let folder = table.rsplit_once('/').map_or("", |(f, _)| f);
        let near = [
            join(&[folder, &cell]),
            join(&[folder, "photos", &cell]),
            join(&[&cell]),
        ];
        let named = near
            .into_iter()
            .find(|p| self.0.contains_key(p) && is_photo_name(p));
        named.or_else(|| {
            let base = |p: &str| p.rsplit('/').next().map(str::to_owned);
            let same = |n: &&String| base(n) == base(&cell) && is_photo_name(n);
            self.0.keys().find(same).cloned()
        })
    }

    fn read(&self, name: &str, limit: usize) -> Result<Vec<u8>> {
        match self.0.get(name) {
            None => Err(Error::Table(format!("{name} is missing from the ZIP"))),
            Some(b) if b.len() > limit => Err(Error::Table(format!("{name} is too big"))),
            Some(b) => Ok(b.clone()),
        }
    }
}

/// The data a fixture of the Go server was taught on, unpacked; None when
/// the fixtures aren't here.
pub fn data(name: &str) -> Option<Vec<u8>> {
    let folder = std::env::var("MIMIR_FIXTURES").unwrap_or_else(|_| "/tmp/claude-0/fx".into());
    let b = std::fs::read(format!("{folder}/{name}.data.gz")).ok()?;
    let mut out = Vec::new();
    flate2::read::GzDecoder::new(&b[..])
        .read_to_end(&mut out)
        .unwrap();
    Some(out)
}
