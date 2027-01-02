// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! The photos or sounds of a dataset with a folder of them for each answer:
//! `ListMedia` shows them, and `MoveMedia` moves those in the wrong folder,
//! leaves some out and puts them back. They stay in the dataset's one ZIP,
//! with a note of where they came from ([`Archive::with_moved`]).

use std::collections::HashSet;

use kakarot::{Code, Ctx, Error, Result};
use mimir_api::mimir::v1 as pb;
use mimir_runtime::Map;
use mimir_store as tables;
use mimir_training::archive::{folder, folder_name, Archive, Place};
use pb::move_media_request::To;
use pb::MediaView;

use super::alike;
use super::archives::{bad_table, made, Upload};
use super::archs;
use super::check::plural;
use super::fixes::{capital, describe};
use super::keep::{self, Rows};
use super::schema;
use super::service::{caller, Datasets};
use super::store;
use super::table::Described;
use crate::auth::{failed_precondition, internal};
use crate::documents::photos::thumbnail;
use crate::files;
use crate::predict::media::read_photo;

/// How many photos or sounds a page has, and may have.
const PAGE: usize = 24;
const MOST: usize = 60;

/// How many of a page are made small at once. Each takes a few hundredths of
/// a second, and the other calls need the cores too.
const AT_ONCE: usize = 4;

pub(super) fn invalid(why: impl Into<String>) -> Error {
    Error::new(Code::INVALID, why)
}

pub(super) fn refused(why: &str) -> Error {
    Error::new(failed_precondition(), why)
}

/// What is wrong with a move, as a sentence for people.
pub(super) fn bad_move(e: mimir_training::Error) -> Error {
    match e {
        mimir_training::Error::Table(why) => invalid(format!("{}.", capital(&why))),
        e => bad_table(e),
    }
}

/// The photos or the sounds in the folders of a dataset.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Kind {
    Photos,
    Sounds,
}

impl Kind {
    pub(super) fn of(d: &tables::Dataset) -> Result<Kind> {
        match d.kind {
            archs::PHOTOS => Ok(Kind::Photos),
            archs::SOUNDS => Ok(Kind::Sounds),
            _ => Err(invalid(
                "Only photos or sounds with a folder for each answer are shown and moved here.",
            )),
        }
    }

    /// Whether a file's name says it is one.
    pub(super) fn is(self, name: &str) -> bool {
        match self {
            Kind::Photos => schema::is_photo_name(name),
            Kind::Sounds => schema::is_sound_name(name),
        }
    }

    pub(super) fn count(self, n: usize) -> String {
        match self {
            Kind::Photos => plural(count(n), "photo", "photos"),
            Kind::Sounds => plural(count(n), "sound", "sounds"),
        }
    }

    /// The dataset's kind.
    pub(super) fn dataset(self) -> i32 {
        match self {
            Kind::Photos => archs::PHOTOS,
            Kind::Sounds => archs::SOUNDS,
        }
    }

    fn preview(self, zip: &Archive, name: &str) -> Option<Vec<u8>> {
        match self {
            Kind::Photos => {
                let file = zip.read(name, mimir_arch::media::MAX_BYTES).ok()?;
                read_photo(&file).map(|photo| thumbnail(&photo))
            }
            Kind::Sounds => zip.sound(name).ok().map(|heard| wav(&heard)),
        }
    }
}

pub(super) fn count(n: usize) -> i64 {
    i64::try_from(n).unwrap_or(i64::MAX)
}

/// Samples as models hear them, one channel, as a WAV file.
fn wav(samples: &[i16]) -> Vec<u8> {
    let rate = mimir_arch::media::SOUND_RATE;
    let bytes = u32::try_from(samples.len() * 2).unwrap_or(0);
    let mut out = Vec::with_capacity(44 + samples.len() * 2);
    out.extend(b"RIFF");
    out.extend((36 + bytes).to_le_bytes());
    out.extend(b"WAVEfmt ");
    out.extend(16u32.to_le_bytes());
    out.extend([1u16, 1].iter().flat_map(|n| n.to_le_bytes()));
    out.extend([rate, rate * 2].iter().flat_map(|n| n.to_le_bytes()));
    out.extend([2u16, 16].iter().flat_map(|n| n.to_le_bytes()));
    out.extend(b"data");
    out.extend(bytes.to_le_bytes());
    out.extend(samples.iter().flat_map(|v| v.to_le_bytes()));
    out
}

impl Datasets {
    /// A dataset's ZIP.
    pub(super) async fn media_of(&self, d: &tables::Dataset) -> Result<Map> {
        files::examples(self.file_path(d)).await.map_err(|e| {
            if e.kind() == std::io::ErrorKind::NotFound {
                let why = format!("The files of {} are missing from the server.", d.name);
                return Error::new(Code::NOT_FOUND, why);
            }
            internal("read dataset", e)
        })
    }

    /// The folders of a dataset's photos or sounds, and a page of those asked
    /// for.
    pub(super) async fn list_media(
        &self,
        ctx: Ctx,
        req: pb::ListMediaRequest,
    ) -> Result<pb::ListMediaResponse> {
        let p = caller(&ctx)?;
        let d = self.owned(&self.db().await?, p, &req.id).await?;
        let kind = Kind::of(&d)?;
        let file = self.media_of(&d).await?;
        files::aside(move || shown(file.bytes(), kind, &req)).await
    }

    /// Photos or sounds moved to the answer they belong to, left out, or put
    /// back where they came.
    pub(super) async fn move_media(
        &self,
        ctx: Ctx,
        req: pb::MoveMediaRequest,
    ) -> Result<pb::MoveMediaResponse> {
        let p = caller(&ctx)?;
        let db = self.db().await?;
        // They stay as they are read here until they are moved.
        let turn = keep::turn(&req.id).await?;
        let d = self.owned(&db, p, &req.id).await?;
        let kind = Kind::of(&d)?;
        if !d.version_of.is_empty() {
            return Err(refused(
                "These are what a training run learned from, kept as they were. Move the ones in the dataset they are a version of instead.",
            ));
        }
        let looking = match req.copies {
            true if kind != Kind::Photos => return Err(alike::not_photos()),
            true => Some(alike::turn().await),
            false => None,
        };
        let file = self.media_of(&d).await?;
        let data = self.data.clone();
        let done = files::aside(move || {
            let _looking = looking;
            moved(&data, file.bytes(), kind, req)
        });
        let done = done.await?;
        let mut nd = d.clone();
        if let Some((rows, described)) = done.new {
            describe(&mut nd, &described);
            self.renew(&db, &mut nd, rows, turn).await?;
            self.record
                .audit(p, "dataset.fix", &d.name, &done.what)
                .await;
        }
        let customs = store::customs(&db).await?;
        Ok(pb::MoveMediaResponse {
            dataset: Some(self.proto(nd, &customs)),
            names: done.names,
            folders: done.folders,
        })
    }
}

/// The answers of a ZIP and the page of it that `req` asks for. Reads the
/// whole page, so call it where that holds nothing up.
fn shown(file: &[u8], kind: Kind, req: &pb::ListMediaRequest) -> Result<pb::ListMediaResponse> {
    let zip = Archive::open(file).map_err(bad_table)?;
    let (folders, loose) = zip.folders_of(|name| kind.is(name));
    let of = |names: &mut dyn Iterator<Item = &str>| -> Vec<String> {
        names.filter(|n| kind.is(n)).map(str::to_owned).collect()
    };
    // Those someone took out of their folder are to be sorted.
    let moved = of(&mut zip.moved().filter(|n| folder(n).is_some()));
    let left_out = of(&mut zip.left_out());
    let mut res = pb::ListMediaResponse {
        moved: count(moved.len()),
        left_out: count(left_out.len()),
        loose: count(loose),
        ..pb::ListMediaResponse::default()
    };
    for (name, files) in &folders {
        res.folders.push(pb::MediaFolder {
            name: name.clone(),
            count: count(files.len()),
        });
    }
    let names = match req.view {
        MediaView::Moved => moved,
        MediaView::LeftOut => left_out,
        MediaView::Loose => of(&mut zip.names().filter(|n| folder(n).is_none())),
        _ => {
            // One whose last photo was moved away is gone, and another is
            // shown.
            let asked = folders.get_key_value(&req.folder);
            let Some((name, files)) = asked.or_else(|| folders.first_key_value()) else {
                return Ok(res);
            };
            res.folder.clone_from(name);
            files.clone()
        }
    };
    res.total = count(names.len());
    let offset = usize::try_from(req.offset).unwrap_or(0);
    let limit = match usize::try_from(req.limit) {
        Ok(n) if n > 0 => n.min(MOST),
        _ => PAGE,
    };
    let page: Vec<&String> = names.iter().skip(offset).take(limit).collect();
    res.media = pages(&zip, kind, &page)?;
    Ok(res)
}

/// These photos or sounds of a ZIP as they are shown.
pub(super) fn pages(zip: &Archive, kind: Kind, names: &[&String]) -> Result<Vec<pb::Media>> {
    at_once(names, |name| one_of(zip, kind, name))
}

/// What `make` makes of each, in order, a few of them at once.
pub(super) fn at_once<T: Sync, R: Send>(
    all: &[T],
    make: impl Fn(&T) -> R + Sync,
) -> Result<Vec<R>> {
    let each = all.len().div_ceil(AT_ONCE).max(1);
    let make = &make;
    std::thread::scope(|s| {
        let parts = all.chunks(each);
        let parts: Vec<_> = parts
            .map(|part| s.spawn(move || part.iter().map(make).collect::<Vec<R>>()))
            .collect();
        let mut made = Vec::with_capacity(all.len());
        for part in parts {
            made.extend(
                part.join()
                    .map_err(|_| internal("read photos", "it broke"))?,
            );
        }
        Ok(made)
    })
}

/// A photo or sound of a ZIP as it is shown.
fn one_of(zip: &Archive, kind: Kind, name: &str) -> pb::Media {
    let came = zip.came_as(name);
    // Those left out are in a folder of their own, which is no answer.
    let out = zip.is_left_out(name);
    pb::Media {
        name: name.to_owned(),
        folder: folder(name).filter(|_| !out).unwrap_or_default().to_owned(),
        came_from: came.and_then(folder).unwrap_or_default().to_owned(),
        moved: came.is_some() && folder(name).is_some() && !out,
        preview: kind.preview(zip, name).unwrap_or_default(),
    }
}

/// What a move comes to.
struct Moved {
    /// The ZIP after it, and what it teaches; None when nothing changes.
    new: Option<(Rows, Described)>,
    /// The names of those asked for after it, in order.
    names: Vec<String>,
    /// The answers they were under before, in the same order.
    folders: Vec<String>,
    /// What was done, for the audit log.
    what: String,
}

/// The ZIP with what `req` names moved.
fn moved(data: &str, file: &[u8], kind: Kind, req: pb::MoveMediaRequest) -> Result<Moved> {
    let zip = Archive::open(file).map_err(bad_table)?;
    let (folders, _) = zip.folders_of(|name| kind.is(name));
    let mut names = req.names;
    let there: HashSet<&str> = zip
        .names()
        .chain(zip.left_out())
        .filter(|n| kind.is(n))
        .collect();
    if names.iter().any(|n| !there.contains(n.as_str())) {
        return Err(refused(
            "Some of those were moved meanwhile. Look at the folder again.",
        ));
    }
    let mut asked: HashSet<String> = HashSet::with_capacity(names.len());
    names.retain(|name| asked.insert(name.clone()));
    if !req.from.is_empty() {
        let all = folders.get(&req.from).map(Vec::as_slice);
        let all = all.unwrap_or_default().iter();
        names.extend(all.filter(|name| !asked.contains(*name)).cloned());
        asked.extend(names.iter().cloned());
    }
    if req.copies {
        let copies = alike::alike(&zip)?.copies;
        names.extend(copies.into_iter().filter(|name| !asked.contains(name)));
    }
    let to = match &req.to {
        Some(To::Folder(name)) => Place::Folder(folder_name(name).map_err(bad_move)?),
        Some(To::LeaveOut(true)) => Place::LeftOut,
        Some(To::PutBack(true)) => Place::Back,
        Some(To::Stay(true)) => Place::Stay,
        Some(To::NoFolder(true)) => Place::Loose,
        _ => return Err(invalid("Pick where they belong.")),
    };
    let named = !req.from.is_empty() || req.copies;
    if names.is_empty() && !named && to == Place::Back {
        let all = zip.moved().chain(zip.left_out()).filter(|n| kind.is(n));
        names.extend(all.map(str::to_owned));
    }
    if names.is_empty() {
        return Err(invalid(match kind {
            Kind::Photos => "Pick at least one photo.",
            Kind::Sounds => "Pick at least one sound.",
        }));
    }
    let before = names.iter().map(|name| {
        let under = folder(name).filter(|_| !zip.is_left_out(name));
        under.unwrap_or_default().to_owned()
    });
    let before: Vec<String> = before.collect();
    let (new, now) = zip.with_moved(&names, to).map_err(bad_move)?;
    let Some(new) = new else {
        return Ok(Moved {
            new: None,
            names,
            folders: before,
            what: String::new(),
        });
    };
    let n = kind.count(names.len());
    let what = match to {
        Place::Folder(f) => format!("{n} moved to {f}"),
        Place::LeftOut => format!("{n} left out"),
        Place::Back => format!("{n} put back"),
        Place::Stay => format!("{n} said to be in the right folder"),
        Place::Loose => format!("{n} taken out of their folder"),
    };
    let (left, loose) = Archive::to_be(&new)
        .map_err(bad_table)?
        .folders_of(|name| kind.is(name));
    if left.len() < least(kind, folders.len()) && !(kind == Kind::Photos && loose > 0) {
        return Err(refused(match kind {
            Kind::Photos => "At least one photo has to stay.",
            Kind::Sounds => {
                "That would leave sounds of one answer only, with nothing to tell apart."
            }
        }));
    }
    let new = described(kind, made(data, &new)?)?;
    Ok(Moved {
        new: Some(new),
        names: now,
        folders: before,
        what,
    })
}

/// A ZIP with what it teaches.
pub(super) fn described(kind: Kind, rows: Rows) -> Result<(Rows, Described)> {
    let upload = Upload::of(kind.dataset(), rows);
    let (described, _) = upload
        .describe()
        .map_err(|e| Error::new(e.code, format!("{}.", capital(&e.message))))?;
    Ok((upload.rows, described))
}

/// How many answers have to stay, of `now`. Photos of one answer teach a
/// model that spots odd ones.
fn least(kind: Kind, now: usize) -> usize {
    match kind {
        Kind::Photos => 1,
        Kind::Sounds => now.min(2),
    }
}
