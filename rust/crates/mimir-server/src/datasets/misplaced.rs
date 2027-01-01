// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! `FindMisplaced`: the photos of a dataset that are probably under the wrong
//! answer (see [`mimir_training::misplaced`]), for someone to say which is
//! right.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::path::Path;
use std::sync::{Arc, LazyLock, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use kakarot::{Code, Ctx, Error, Result};
use mimir_api::mimir::v1 as pb;
use mimir_arch::media::{floats, photo_of, MAX_BYTES, PICTURE_SIZE};
use mimir_arch::starting::{self, Starting};
use mimir_arch::Module;
use mimir_cluster::Stop;
use mimir_training::archive::Archive;
use mimir_training::misplaced::{misplaced, Sight};

use super::alike::turn;
use super::archives::bad_table;
use super::fixes::capital;
use super::media::{at_once, count, pages, Kind};
use super::service::{caller, Datasets};
use crate::auth::{failed_precondition, internal};
use crate::files;
use crate::workers::starting as fetched;

/// How many photos a page has, and may have.
const PAGE: usize = 12;
const MOST: usize = 30;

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
type Seen = HashMap<(u64, u32), Option<Sight>>;

static SEEN: LazyLock<Mutex<Seen>> = LazyLock::new(Mutex::default);

fn seen() -> MutexGuard<'static, Seen> {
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

/// A photo of a dataset.
struct Photo<'a> {
    name: &'a str,
    /// Its size and checksum.
    stamp: (u64, u32),
    /// Which of the folders it is in.
    answer: usize,
}

/// How far looking at the photos of a dataset got.
#[derive(Debug, PartialEq, Eq)]
enum Looked {
    All,
    /// This many are left.
    But(usize),
    /// What looks at them is being downloaded.
    Fetching,
}

/// Looks at the photos that weren't looked at yet, for as long as one call may.
fn look(
    zip: &Archive,
    photos: &[Photo<'_>],
    eyes: impl FnOnce() -> Result<Option<Arc<dyn Module>>>,
) -> Result<Looked> {
    let until = Instant::now() + LOOKS;
    let unknown: BTreeMap<(u64, u32), &str> = {
        let seen = seen();
        let unknown = photos.iter().filter(|p| !seen.contains_key(&p.stamp));
        unknown.map(|p| (p.stamp, p.name)).collect()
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
            let these: HashSet<(u64, u32)> = photos.iter().map(|p| p.stamp).collect();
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

/// The page of misplaced photos that `req` asks for, once all were looked at.
fn found(
    zip: &Archive,
    req: &pb::FindMisplacedRequest,
    eyes: impl FnOnce() -> Result<Option<Arc<dyn Module>>>,
) -> Result<pb::FindMisplacedResponse> {
    let (folders, _) = zip.folders();
    let answers: Vec<&String> = folders.keys().collect();
    let photos: Vec<Photo> = folders
        .values()
        .enumerate()
        .flat_map(|(answer, names)| names.iter().map(move |name| (answer, name)))
        .filter_map(|(answer, name)| {
            let stamp = zip.stamp(name)?;
            Some(Photo {
                name,
                stamp,
                answer,
            })
        })
        .collect();
    let mut res = pb::FindMisplacedResponse {
        photos: count(photos.len()),
        looked: count(photos.len()),
        ..pb::FindMisplacedResponse::default()
    };
    match look(zip, &photos, eyes)? {
        Looked::All => {}
        Looked::But(left) => {
            res.looked = count(photos.len().saturating_sub(left));
            return Ok(res);
        }
        Looked::Fetching => {
            res.looked = 0;
            res.fetching = true;
            return Ok(res);
        }
    }
    let (photos, told) = {
        // Nobody else wants it: one dataset is looked through at a time.
        let seen = seen();
        let (photos, sights): (Vec<&Photo>, Vec<(&Sight, usize)>) = photos
            .iter()
            .filter_map(|p| Some((p, (seen.get(&p.stamp)?.as_ref()?, p.answer))))
            .unzip();
        let told = misplaced(&sights, answers.len());
        (photos, told.map_err(|e| internal("look at photos", e))?)
    };
    res.unclear = !told.clear;
    // Nobody is asked twice about the same photo.
    let doubts = told.doubts.iter().filter_map(|d| {
        let (photo, like) = (photos.get(d.photo)?, answers.get(d.like)?);
        (!zip.is_settled(photo.name)).then_some((*photo, d.like, *like))
    });
    let doubts: Vec<(&Photo, usize, &String)> = doubts.collect();
    res.total = count(doubts.len());
    let offset = usize::try_from(req.offset).unwrap_or(0);
    let limit = match usize::try_from(req.limit) {
        Ok(n) if n > 0 => n.min(MOST),
        _ => PAGE,
    };
    let page = doubts.get(offset..).unwrap_or_default();
    let page = page.get(..limit.min(page.len())).unwrap_or_default();
    let named: BTreeSet<usize> = page
        .iter()
        .flat_map(|(photo, like, _)| [photo.answer, *like])
        .collect();
    let typical = named.iter().filter_map(|&answer| {
        let photo = (*told.typical.get(answer)?)?;
        photos.get(photo).map(|p| p.name.to_owned())
    });
    let mut names: Vec<String> = page.iter().map(|(p, _, _)| p.name.to_owned()).collect();
    names.extend(typical);
    let mut media = pages(zip, Kind::Photos, &names.iter().collect::<Vec<_>>())?.into_iter();
    res.misplaced = page
        .iter()
        .map(|(_, _, like)| pb::MisplacedMedia {
            media: media.next(),
            like: (*like).clone(),
        })
        .collect();
    res.typical = media.collect();
    Ok(res)
}

impl Datasets {
    /// The photos of a dataset that are probably under the wrong answer.
    pub(super) async fn find_misplaced(
        &self,
        ctx: Ctx,
        req: pb::FindMisplacedRequest,
    ) -> Result<pb::FindMisplacedResponse> {
        let p = caller(&ctx)?;
        let d = self.owned(&self.db().await?, p, &req.id).await?;
        if Kind::of(&d)? != Kind::Photos {
            return Err(Error::new(
                Code::INVALID,
                "Only photos can be looked through for ones in the wrong folder.",
            ));
        }
        let turn = turn().await;
        let file = self.media_of(&d).await?;
        let folder = fetched::folder(Path::new(&self.data));
        files::aside(move || {
            let _turn = turn;
            let zip = Archive::open(&file).map_err(bad_table)?;
            found(&zip, &req, || {
                let Some(file) = file_of(&folder)? else {
                    return Ok(None);
                };
                let eyes = starting::eyes(EYES, &file);
                eyes.map(Some).map_err(|e| internal("open a network", e))
            })
        })
        .await
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use mimir_training::archive::Place;

    use super::*;
    use crate::templates::zip::Writer;

    /// Sees how bright each of 64 parts of what it is given is.
    struct Bright;

    impl Module for Bright {
        fn width(&self) -> usize {
            3 * PICTURE_SIZE * PICTURE_SIZE
        }

        fn answers(&self) -> usize {
            64
        }

        fn run(&self, rows: &[f32], out: &mut [f32]) -> mimir_arch::Result<()> {
            let part = self.width() / self.answers();
            for (out, part) in out.iter_mut().zip(rows.chunks(part)) {
                *out = part.iter().sum::<f32>() / part.len() as f32;
            }
            Ok(())
        }
    }

    /// A photo of a colour from top to bottom of another, `i` of them alike.
    fn photo(top: [u8; 3], bottom: [u8; 3], i: u32) -> Vec<u8> {
        let mut out = std::io::Cursor::new(Vec::new());
        let dot = |x: u32, y: u32| {
            let of = if y < 8 + i % 5 { top } else { bottom };
            image::Rgb(of.map(|v| v.saturating_add(((x * 7 + y * 3) % (i + 3)) as u8)))
        };
        image::RgbImage::from_fn(24, 24, dot)
            .write_to(&mut out, image::ImageFormat::Png)
            .unwrap();
        out.into_inner()
    }

    #[test]
    fn misplaced_photos_are_asked_about_once() {
        let (red, blue, green) = ([200, 20, 20], [20, 20, 200], [20, 200, 20]);
        let mut zip = Writer::new();
        let mut add = |name: &str, body: &[u8]| zip.add(name, 0, body, body);
        for i in 0..9 {
            add(&format!("rose/{i}.png"), &photo(red, green, i));
            add(&format!("lake/{i}.png"), &photo(green, blue, i));
        }
        add("lake/wrong.png", &photo(red, green, 20));
        add("rose/wrong.png", &photo(green, blue, 21));
        add("rose/broken.png", b"not a photo");
        let zip = zip.finish();
        let zip = Archive::open(&zip).unwrap();
        let all = pb::FindMisplacedRequest::default();

        // While what looks at them is on its way, and when that fails.
        let res = found(&zip, &all, || Ok(None)).unwrap();
        assert_eq!((res.fetching, res.looked, res.photos), (true, 0, 21));
        let why = found(&zip, &all, || Err(internal("x", "y"))).unwrap_err();
        assert_eq!(why.code, Code::INTERNAL);

        let res = found(&zip, &all, || Ok(Some(Arc::new(Bright)))).unwrap();
        assert_eq!((res.looked, res.photos, res.total), (21, 21, 2));
        assert!(!res.fetching && !res.unclear);
        let told = |res: &pb::FindMisplacedResponse| -> Vec<(String, String)> {
            let told = res.misplaced.iter();
            let mut told: Vec<_> = told
                .map(|m| (m.media.as_ref().unwrap().name.clone(), m.like.clone()))
                .collect();
            told.sort();
            told
        };
        let wrong = |name: &str, like: &str| (format!("{name}/wrong.png"), like.to_owned());
        assert_eq!(told(&res), [wrong("lake", "rose"), wrong("rose", "lake")]);
        // One of each folder to hold them against.
        let typical: Vec<&str> = res.typical.iter().map(|m| m.folder.as_str()).collect();
        assert_eq!(typical, ["lake", "rose"]);
        assert!(res.typical.iter().all(|m| !m.preview.is_empty()));

        // A page of them, for which nothing is looked at again.
        let none = || -> Result<Option<Arc<dyn Module>>> { Err(internal("look", "again")) };
        let second = pb::FindMisplacedRequest {
            offset: 1,
            limit: 1,
            ..pb::FindMisplacedRequest::default()
        };
        let res = found(&zip, &second, none).unwrap();
        assert_eq!((res.misplaced.len(), res.total), (1, 2));
        let past = pb::FindMisplacedRequest {
            offset: 7,
            ..pb::FindMisplacedRequest::default()
        };
        assert!(found(&zip, &past, none).unwrap().misplaced.is_empty());

        // One that is said to stay isn't asked about again, nor is one moved.
        let (zip, _) = zip
            .with_moved(&["lake/wrong.png".to_owned()], Place::Stay)
            .unwrap();
        let zip = Archive::open(&zip).unwrap();
        let res = found(&zip, &all, none).unwrap();
        assert_eq!(told(&res), [wrong("rose", "lake")]);
        let (zip, _) = zip
            .with_moved(&["rose/wrong.png".to_owned()], Place::Folder("lake"))
            .unwrap();
        let zip = Archive::open(&zip).unwrap();
        assert_eq!(found(&zip, &all, none).unwrap().total, 0);
    }
}
