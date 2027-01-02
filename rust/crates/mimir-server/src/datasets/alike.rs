// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! `FindAlike`: the photos of a dataset that look almost the same as another
//! (see [`mimir_training::alike`]), and which of them are copies to leave out.

use std::cmp::Reverse;
use std::collections::{BTreeMap, HashMap};
use std::sync::{LazyLock, Mutex, MutexGuard, PoisonError};

use kakarot::{Ctx, Error, Result};
use mimir_api::mimir::v1 as pb;
use mimir_arch::media::{MAX_BYTES, PHOTO_SIZE};
use mimir_training::alike::{groups, Look};
use mimir_training::archive::{folder, Archive};

use super::archives::bad_table;
use super::media::{at_once, count, pages, Kind};
use super::service::{caller, Datasets};
use crate::files;
use crate::predict::media::shrink_photo;
use crate::predict::places::{Place, Places};

/// How many groups a page has, and may have.
const PAGE: usize = 12;
const MOST: usize = 30;

/// How many photos of a group are shown.
const SHOWN: usize = 12;

/// How many photos' looks are kept, a third of a kilobyte each. They are asked
/// for again after every move, and reading thousands of photos takes seconds.
const KEPT: usize = 40_000;

/// What photos look like, by their size and checksum; None for one that can't
/// be read.
type Looks = HashMap<(u64, u32), Option<Look>>;

static KNOWN: LazyLock<Mutex<Looks>> = LazyLock::new(Mutex::default);

/// One dataset is looked through at a time, since each takes all the cores.
static LOOKING: LazyLock<Places> = LazyLock::new(|| Places::new(1));

fn known() -> MutexGuard<'static, Looks> {
    // Every change under the lock is complete in itself.
    KNOWN.lock().unwrap_or_else(PoisonError::into_inner)
}

/// The turn to look through a dataset's photos.
pub(super) async fn turn() -> Place {
    LOOKING.take().await
}

/// Photos that look almost the same.
pub(super) struct Alike {
    /// The names of each group, the largest file first.
    groups: Vec<Vec<String>>,
    /// How many of the groups, which come first, are under several answers.
    apart: usize,
    /// Those that look like a better one under the same answer.
    pub copies: Vec<String>,
    /// How many photos were looked at.
    photos: usize,
}

/// The photos of a ZIP that look like another. Reads all of them that it
/// doesn't know yet, so call it where that holds nothing up, in
/// [turn](turn()).
pub(super) fn alike(zip: &Archive) -> Result<Alike> {
    let (folders, _) = zip.folders();
    let mut photos: Vec<(&str, (u64, u32))> = folders
        .values()
        .flatten()
        .filter_map(|name| Some((name.as_str(), zip.stamp(name)?)))
        .collect();
    // The largest is mostly the best of them, and the one that is kept.
    photos.sort_by_key(|(name, (size, _))| (Reverse(*size), *name));
    let looks = looks_of(zip, &photos)?;
    let mut found = Alike {
        groups: Vec::new(),
        apart: 0,
        copies: Vec::new(),
        photos: photos.len(),
    };
    let (names, looks): (Vec<&str>, Vec<&Look>) = photos
        .iter()
        .filter_map(|(name, stamp)| Some((*name, looks.get(stamp)?.as_ref()?)))
        .unzip();
    let (mut apart, mut together) = (Vec::new(), Vec::new());
    for group in groups(&looks) {
        let group = group.iter().filter_map(|&i| names.get(i).copied());
        let group: Vec<String> = group.map(str::to_owned).collect();
        // The first of each answer stays.
        let mut best: BTreeMap<&str, &str> = BTreeMap::new();
        for name in &group {
            let answer = folder(name).unwrap_or_default();
            if *best.entry(answer).or_insert(name) != name {
                found.copies.push(name.clone());
            }
        }
        match best.len() {
            0 | 1 => together.push(group),
            _ => apart.push(group),
        }
    }
    // By folder, as people look for them.
    apart.sort_unstable();
    together.sort_unstable();
    found.copies.sort_unstable();
    found.apart = apart.len();
    found.groups = apart;
    found.groups.append(&mut together);
    Ok(found)
}

/// What each of these photos looks like, from those known or from the ZIP.
fn looks_of(zip: &Archive, photos: &[(&str, (u64, u32))]) -> Result<Looks> {
    let mut looks = Looks::with_capacity(photos.len());
    let mut unknown: BTreeMap<(u64, u32), &str> = BTreeMap::new();
    {
        let known = known();
        for (name, stamp) in photos {
            match known.get(stamp) {
                Some(look) => drop(looks.insert(*stamp, look.clone())),
                None => drop(unknown.insert(*stamp, name)),
            }
        }
    }
    if unknown.is_empty() {
        return Ok(looks);
    }
    let unknown: Vec<((u64, u32), &str)> = unknown.into_iter().collect();
    let read = at_once(&unknown, |(stamp, name)| {
        let file = zip.read(name, MAX_BYTES).ok();
        let photo = file.and_then(|b| shrink_photo(&b, PHOTO_SIZE));
        (*stamp, photo.and_then(|photo| Look::of(&photo)))
    })?;
    let mut known = known();
    if known.len() + read.len() > KEPT {
        known.clear();
    }
    known.extend(read.iter().take(KEPT).cloned());
    looks.extend(read);
    Ok(looks)
}

/// The page of those that `req` asks for.
fn page(zip: &Archive, found: &Alike, req: &pb::FindAlikeRequest) -> Result<pb::FindAlikeResponse> {
    let offset = usize::try_from(req.offset).unwrap_or(0);
    let limit = match usize::try_from(req.limit) {
        Ok(n) if n > 0 => n.min(MOST),
        _ => PAGE,
    };
    let groups = found.groups.iter().enumerate().skip(offset).take(limit);
    let groups: Vec<(usize, &Vec<String>)> = groups.collect();
    let names = groups
        .iter()
        .flat_map(|(_, names)| names.iter().take(SHOWN));
    let mut media = pages(zip, Kind::Photos, &names.collect::<Vec<_>>())?.into_iter();
    let groups = groups.iter().map(|(i, names)| pb::AlikeMedia {
        media: media.by_ref().take(names.len().min(SHOWN)).collect(),
        count: count(names.len()),
        apart: *i < found.apart,
    });
    Ok(pb::FindAlikeResponse {
        groups: groups.collect(),
        total: count(found.groups.len()),
        apart: count(found.apart),
        copies: count(found.copies.len()),
        photos: count(found.photos),
    })
}

impl Datasets {
    /// The photos of a dataset that look almost the same as another.
    pub(super) async fn find_alike(
        &self,
        ctx: Ctx,
        req: pb::FindAlikeRequest,
    ) -> Result<pb::FindAlikeResponse> {
        let p = caller(&ctx)?;
        let d = self.owned(&self.db().await?, p, &req.id).await?;
        if Kind::of(&d)? != Kind::Photos {
            return Err(not_photos());
        }
        let turn = turn().await;
        let file = self.media_of(&d).await?;
        files::aside(move || {
            let _turn = turn;
            let zip = Archive::open(file.bytes()).map_err(bad_table)?;
            page(&zip, &alike(&zip)?, &req)
        })
        .await
    }
}

/// Why sounds aren't compared.
pub(super) fn not_photos() -> Error {
    Error::new(
        kakarot::Code::INVALID,
        "Only photos can be looked through for ones that are almost the same.",
    )
}
