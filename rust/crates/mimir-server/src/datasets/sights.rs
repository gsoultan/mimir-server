// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! What a ready-made network sees in the photos of a dataset. It is fetched
//! when it is first wanted, looks at some photos more with every call, and what
//! it saw is kept in memory.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::Path;
use std::sync::{Arc, LazyLock, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use kakarot::{Error, Result};
use mimir_arch::media::{floats, photo_of, MAX_BYTES, PICTURE_SIZE};
use mimir_arch::starting::{self, Starting};
use mimir_arch::Module;
use mimir_cluster::Stop;
use mimir_training::archive::Archive;
use mimir_training::misplaced::Sight;

use super::fixes::capital;
use super::media::at_once;
use crate::auth::{failed_precondition, internal};
use crate::workers::starting as fetched;

/// How long one call looks at photos that weren't looked at before, and how
/// many at a time in that.
const LOOKS: Duration = Duration::from_secs(2);
const TOGETHER: usize = 32;

/// How many photos what was seen in is kept of, half a kilobyte each. They are
/// asked for again after every move.
const KEPT: usize = 40_000;

/// The network that looks at them.
const EYES: &Starting = &starting::ALL[0];

/// What was seen in photos, by their size and checksum; None for one that
/// can't be read.
pub(super) type Seen = HashMap<(u64, u32), Option<Sight>>;

static SEEN: LazyLock<Mutex<Seen>> = LazyLock::new(Mutex::default);

pub(super) fn seen() -> MutexGuard<'static, Seen> {
    // Every change under the lock is complete in itself.
    SEEN.lock().unwrap_or_else(PoisonError::into_inner)
}

/// How the download of the network goes.
enum Fetch {
    /// Nobody has asked for it, or it is there.
    Idle,
    Running,
    /// Why it isn't there, until someone is told.
    Failed(String),
}

static FETCH: Mutex<Fetch> = Mutex::new(Fetch::Idle);

fn fetch() -> MutexGuard<'static, Fetch> {
    FETCH.lock().unwrap_or_else(PoisonError::into_inner)
}

/// The file of the network in `folder`. None while it is downloaded, which
/// this starts.
fn file_of(folder: &Path) -> Result<Option<Vec<u8>>> {
    if let Some(file) = fetched::file(folder, EYES) {
        return Ok(Some(file));
    }
    let mut now = fetch();
    match &*now {
        Fetch::Running => return Ok(None),
        Fetch::Failed(why) => {
            let why = why.clone();
            *now = Fetch::Idle;
            return Err(Error::new(failed_precondition(), why));
        }
        Fetch::Idle => *now = Fetch::Running,
    }
    drop(now);
    let folder = folder.to_owned();
    // It may take minutes, and nothing waits for it.
    let started = std::thread::Builder::new()
        .name("fetch a network".into())
        .spawn(move || {
            let done = fetched::fetch(&folder, EYES, &Stop::new());
            *fetch() = match done {
                Ok(_) => Fetch::Idle,
                Err(why) => Fetch::Failed(capital(&format!("{why}."))),
            };
        });
    if let Err(e) = started {
        *fetch() = Fetch::Idle;
        return Err(internal("download a network", e));
    }
    Ok(None)
}

/// Opens the network that looks at photos, when there are any to look at. None
/// while it is fetched.
pub(super) type Eyes<'a> = &'a dyn Fn() -> Result<Option<Arc<dyn Module>>>;

/// The [`Eyes`] whose file is in `folder`.
pub(super) fn open(folder: &Path) -> Result<Option<Arc<dyn Module>>> {
    let Some(file) = file_of(folder)? else {
        return Ok(None);
    };
    let eyes = starting::eyes(EYES, &file);
    eyes.map(Some).map_err(|e| internal("open a network", e))
}

/// How far looking at the photos of a dataset got.
#[derive(Debug, PartialEq, Eq)]
pub(super) enum Looked {
    All,
    /// This many are left.
    But(usize),
    /// What looks at them is being downloaded.
    Fetching,
}

/// Looks at the photos that weren't looked at yet, for as long as one call may.
///
/// A photo is its name and its stamp.
pub(super) fn look(zip: &Archive, photos: &[(&str, (u64, u32))], eyes: Eyes<'_>) -> Result<Looked> {
    let until = Instant::now() + LOOKS;
    let unknown: BTreeMap<(u64, u32), &str> = {
        let seen = seen();
        let unknown = photos.iter().filter(|(_, stamp)| !seen.contains_key(stamp));
        unknown.map(|(name, stamp)| (*stamp, *name)).collect()
    };
    if unknown.is_empty() {
        return Ok(Looked::All);
    }
    let Some(eyes) = eyes()? else {
        return Ok(Looked::Fetching);
    };
    let unknown: Vec<((u64, u32), &str)> = unknown.into_iter().collect();
    let mut left = unknown.len();
    for some in unknown.chunks(TOGETHER) {
        let new = at_once(some, |(stamp, name)| {
            let file = zip.read(name, MAX_BYTES).ok();
            let photo = file.and_then(|b| photo_of(&b, PICTURE_SIZE).ok());
            let sees = photo.and_then(|photo| eyes.ask(&floats(&photo)).ok());
            (*stamp, sees.and_then(|sees| Sight::of(&sees)))
        })?;
        let mut seen = seen();
        if seen.len() + new.len() > KEPT {
            let these: HashSet<(u64, u32)> = photos.iter().map(|(_, stamp)| *stamp).collect();
            seen.retain(|stamp, _| these.contains(stamp));
        }
        seen.extend(new);
        left -= some.len();
        if Instant::now() >= until {
            break;
        }
    }
    Ok(match left {
        0 => Looked::All,
        left => Looked::But(left),
    })
}
