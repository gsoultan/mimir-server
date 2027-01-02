// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! `SortMedia`: where the photos of a dataset that are in no folder belong (see
//! [`mimir_training::sorting`]), for someone to say so with few taps.

use std::collections::HashSet;
use std::path::Path;

use kakarot::{Code, Ctx, Error, Result};
use mimir_api::mimir::v1 as pb;
use mimir_training::archive::{folder, Archive};
use mimir_training::misplaced::Sight;
use mimir_training::sorting::{guess, varied, Guess};

use super::alike::turn;
use super::archives::bad_table;
use super::media::{count, pages, Kind};
use super::service::{caller, Datasets};
use super::sights::{self, look, seen, Eyes, Looked};
use crate::auth::internal;
use crate::files;
use crate::workers::starting as fetched;

/// How many photos a page has, and may have.
const PAGE: usize = 12;
const MOST: usize = 30;

/// The most photos that the guesses go by, of one answer and of all. More take
/// longer to look at and say little else.
const OF_EACH: usize = 300;
const OF_ALL: usize = 6000;

/// The fewest that are shown together as sure. Fewer are asked about.
const TOGETHER: usize = 3;

/// The photos in no folder with a guess for each: as their places in `loose`
/// those to ask about, in order, and those that surely belong to each answer.
struct Sorted {
    ask: Vec<usize>,
    sure: Vec<Vec<usize>>,
    likes: Vec<Vec<usize>>,
    guessed: bool,
}

/// What photos are sorted by: what was seen in each of `loose` but for those to
/// `skip`, and in those in folders. `limit` is how many will be asked about.
fn sort(
    known: &[(&Sight, usize)],
    answers: usize,
    loose: &[Option<&Sight>],
    skip: impl Fn(usize) -> bool,
    limit: usize,
) -> Result<Sorted> {
    let seen: Vec<(usize, &Sight)> = loose
        .iter()
        .enumerate()
        .filter(|(i, _)| !skip(*i))
        .filter_map(|(i, sight)| Some((i, (*sight)?)))
        .collect();
    let rest: Vec<&Sight> = seen.iter().map(|(_, sight)| *sight).collect();
    let mut out = Sorted {
        ask: Vec::new(),
        sure: vec![Vec::new(); answers],
        likes: vec![Vec::new(); loose.len()],
        guessed: false,
    };
    let guesses = guess(known, answers, &rest).map_err(|e| internal("sort photos", e))?;
    if let Some(guesses) = guesses {
        out.guessed = true;
        let mut ask: Vec<(usize, &Guess)> = Vec::new();
        let mut sure: Vec<Vec<(usize, &Guess)>> = vec![Vec::new(); answers];
        for ((i, _), g) in seen.iter().zip(&guesses) {
            let first = g.likes.first().and_then(|&a| sure.get_mut(a));
            match first.filter(|_| g.sure) {
                Some(sure) => sure.push((*i, g)),
                None => ask.push((*i, g)),
            }
            if let Some(likes) = out.likes.get_mut(*i) {
                likes.clone_from(&g.likes);
            }
        }
        for (to, mut sure) in out.sure.iter_mut().zip(sure) {
            if sure.len() < TOGETHER {
                ask.append(&mut sure);
            }
            sure.sort_by(|a, b| a.1.usual.total_cmp(&b.1.usual));
            to.extend(sure.iter().map(|(i, _)| *i));
        }
        ask.sort_by(|a, b| a.1.apart.total_cmp(&b.1.apart));
        out.ask.extend(ask.iter().map(|(i, _)| *i));
    } else {
        let known: Vec<&Sight> = known.iter().map(|(sight, _)| *sight).collect();
        let picked = varied(&known, &rest, limit);
        let picked = picked.iter().filter_map(|&i| seen.get(i));
        out.ask.extend(picked.map(|(i, _)| *i));
    }
    // Last those that can't be read, which someone leaves out.
    let unread = loose.iter().enumerate();
    let unread = unread.filter(|(i, sight)| sight.is_none() && !skip(*i));
    out.ask.extend(unread.map(|(i, _)| i));
    Ok(out)
}

/// Those of `names` that guesses go by, evenly from all of them.
fn some(names: &[String], most: usize) -> impl Iterator<Item = &String> {
    let n = names.len().min(most);
    (0..n).filter_map(move |i| names.get(i * names.len() / n.max(1)))
}

/// What `req` asks for, once every photo that is needed was looked at.
fn found(
    zip: &Archive,
    req: &pb::SortMediaRequest,
    eyes: Eyes<'_>,
) -> Result<pb::SortMediaResponse> {
    let (folders, _) = zip.folders();
    let answers: Vec<&String> = folders.keys().collect();
    let each = OF_EACH.min(OF_ALL.div_ceil(answers.len().max(1)));
    let stamped = |name: &'_ str| zip.stamp(name);
    let known: Vec<(&str, (u64, u32), usize)> = folders
        .values()
        .enumerate()
        .flat_map(|(answer, names)| some(names, each).map(move |name| (answer, name)))
        .filter_map(|(answer, name)| Some((name.as_str(), stamped(name)?, answer)))
        .collect();
    let loose: Vec<(&str, (u64, u32))> = zip
        .names()
        .filter(|name| folder(name).is_none() && Kind::Photos.is(name))
        .filter_map(|name| Some((name, stamped(name)?)))
        .collect();
    let mut all: Vec<(&str, (u64, u32))> = loose.clone();
    all.extend(known.iter().map(|(name, stamp, _)| (*name, *stamp)));
    let mut res = pb::SortMediaResponse {
        total: count(loose.len()),
        photos: count(all.len()),
        looked: count(all.len()),
        ..pb::SortMediaResponse::default()
    };
    if loose.is_empty() {
        return Ok(res);
    }
    match look(zip, &all, eyes)? {
        Looked::All => {}
        Looked::But(left) => {
            res.looked = count(all.len().saturating_sub(left));
            return Ok(res);
        }
        Looked::Fetching => {
            res.looked = 0;
            res.fetching = true;
            return Ok(res);
        }
    }
    let skip: HashSet<&str> = req.skip.iter().map(String::as_str).collect();
    let skip = |i: usize| loose.get(i).is_some_and(|(name, _)| skip.contains(name));
    let limit = match usize::try_from(req.limit) {
        Ok(n) if n > 0 => n.min(MOST),
        _ => PAGE,
    };
    let sorted = {
        // Nobody else wants it: one dataset is looked through at a time.
        let seen = seen();
        let sight = |stamp: &(u64, u32)| seen.get(stamp).and_then(Option::as_ref);
        let known: Vec<(&Sight, usize)> = known
            .iter()
            .filter_map(|(_, stamp, answer)| Some((sight(stamp)?, *answer)))
            .collect();
        let rest: Vec<Option<&Sight>> = loose.iter().map(|(_, stamp)| sight(stamp)).collect();
        sort(&known, answers.len(), &rest, skip, limit)?
    };
    res.guessed = sorted.guessed;
    for (name, sure) in answers.iter().zip(&sorted.sure) {
        if !sure.is_empty() {
            res.sure.push(pb::MediaFolder {
                name: (*name).clone(),
                count: count(sure.len()),
            });
        }
    }
    let asked = match req.sure.as_str() {
        "" => &sorted.ask,
        answer => {
            let at = answers.iter().position(|name| *name == answer);
            let Some(sure) = at.and_then(|at| sorted.sure.get(at)) else {
                return Ok(res);
            };
            let names = sure.iter().filter_map(|&i| loose.get(i));
            res.names = names.map(|(name, _)| (*name).to_owned()).collect();
            sure
        }
    };
    let page: Vec<usize> = asked.iter().copied().take(limit).collect();
    let names = page.iter().filter_map(|&i| loose.get(i));
    let names: Vec<String> = names.map(|(name, _)| (*name).to_owned()).collect();
    let media = pages(zip, Kind::Photos, &names.iter().collect::<Vec<_>>())?;
    res.media = page
        .iter()
        .zip(media)
        .map(|(&i, media)| pb::UnsortedMedia {
            media: Some(media),
            likes: sorted
                .likes
                .get(i)
                .into_iter()
                .flatten()
                .filter_map(|&a| answers.get(a).map(|name| (*name).clone()))
                .collect(),
        })
        .collect();
    Ok(res)
}

impl Datasets {
    /// The photos of a dataset that are in no folder, and where they belong.
    pub(super) async fn sort_media(
        &self,
        ctx: Ctx,
        req: pb::SortMediaRequest,
    ) -> Result<pb::SortMediaResponse> {
        let p = caller(&ctx)?;
        let d = self.owned(&self.db().await?, p, &req.id).await?;
        if Kind::of(&d)? != Kind::Photos {
            return Err(Error::new(
                Code::INVALID,
                "Only photos can be sorted with mimir's help.",
            ));
        }
        let turn = turn().await;
        let file = self.media_of(&d).await?;
        let folder = fetched::folder(Path::new(&self.data));
        files::aside(move || {
            let _turn = turn;
            let zip = Archive::open(file.bytes()).map_err(bad_table)?;
            found(&zip, &req, &|| sights::open(&folder))
        })
        .await
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use std::sync::Arc;

    use mimir_arch::media::PICTURE_SIZE;
    use mimir_arch::Module;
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

    /// A photo of a colour with stripes of another, `i` of them alike.
    fn photo(of: [u8; 3], i: u32) -> Vec<u8> {
        let mut out = std::io::Cursor::new(Vec::new());
        let dot = |x: u32, y: u32| {
            let more = if (x + i) % 7 < 2 || y.is_multiple_of(5 + i % 4) {
                30
            } else {
                0
            };
            image::Rgb(of.map(|v| v.saturating_add(more + (i % 11) as u8)))
        };
        image::RgbImage::from_fn(24, 24, dot)
            .write_to(&mut out, image::ImageFormat::Png)
            .unwrap();
        out.into_inner()
    }

    const RED: [u8; 3] = [200, 20, 20];
    const BLUE: [u8; 3] = [20, 20, 200];
    const GREEN: [u8; 3] = [20, 200, 20];

    fn names(res: &pb::SortMediaResponse) -> Vec<&str> {
        let all = res.media.iter();
        all.map(|m| m.media.as_ref().unwrap().name.as_str())
            .collect()
    }

    #[test]
    fn photos_in_no_folder_are_sorted() {
        let mut zip = Writer::new();
        let mut add = |name: &str, body: &[u8]| zip.add(name, 0, body, body);
        for i in 0..45 {
            add(&format!("rose/{i}.png"), &photo(RED, i));
            add(&format!("lake/{i}.png"), &photo(BLUE, i));
        }
        for i in 50..62 {
            add(&format!("r{i}.png"), &photo(RED, i));
        }
        add("b50.png", &photo(BLUE, 50));
        add("leaf.png", &photo(GREEN, 3));
        add("broken.png", b"not a photo");
        let zip = zip.finish();
        let zip = Archive::open(&zip).unwrap();
        let eyes = || -> Result<Option<Arc<dyn Module>>> { Ok(Some(Arc::new(Bright))) };
        let none = || -> Result<Option<Arc<dyn Module>>> { Err(internal("look", "again")) };
        let all = pb::SortMediaRequest::default();

        let res = found(&zip, &all, &|| Ok(None)).unwrap();
        assert_eq!((res.fetching, res.total, res.media.len()), (true, 15, 0));

        // The one that looks like neither is asked about, and the one that
        // can't be read comes last.
        let res = found(&zip, &all, &eyes).unwrap();
        assert!(res.guessed && res.looked == res.photos);
        let asked = names(&res);
        assert!(asked.contains(&"leaf.png") && asked.last() == Some(&"broken.png"));
        // There is one of these, too few to look through together.
        assert!(asked.contains(&"b50.png"), "{asked:?}");
        let blue = res
            .media
            .iter()
            .find(|m| m.likes.first().is_some_and(|l| l == "lake"));
        assert!(blue.is_some());
        let sure: Vec<(&str, i64)> = res
            .sure
            .iter()
            .map(|f| (f.name.as_str(), f.count))
            .collect();
        assert!(
            matches!(sure.as_slice(), [("rose", n)] if *n >= 9),
            "{sure:?}"
        );

        // Those that are sure, with the names of all of them.
        let roses = pb::SortMediaRequest {
            sure: "rose".into(),
            limit: 4,
            ..pb::SortMediaRequest::default()
        };
        let res = found(&zip, &roses, &none).unwrap();
        assert_eq!(res.names.len() as i64, res.sure[0].count);
        assert_eq!(names(&res), &res.names[..4]);
        assert!(res.names.iter().all(|name| name.starts_with('r')));
        let nothing = pb::SortMediaRequest {
            sure: "tree".into(),
            ..pb::SortMediaRequest::default()
        };
        assert!(found(&zip, &nothing, &none).unwrap().media.is_empty());

        // One that someone skips isn't given again.
        let skip = pb::SortMediaRequest {
            skip: vec!["leaf.png".into()],
            ..pb::SortMediaRequest::default()
        };
        let res = found(&zip, &skip, &none).unwrap();
        assert!(!names(&res).contains(&"leaf.png") && res.total == 15);
        let but = pb::SortMediaRequest {
            skip: vec!["r55.png".into()],
            ..roses
        };
        let res = found(&zip, &but, &none).unwrap();
        assert!(!res.names.iter().any(|name| name == "r55.png"));
        assert_eq!(res.names.len() as i64, res.sure[0].count);

        // Without folders to go by they come in another order, each kind soon.
        let folders = zip.folders().0;
        let out: Vec<String> = folders.into_values().flatten().collect();
        let (zip, _) = zip.with_moved(&out, Place::LeftOut).unwrap();
        let zip = zip.unwrap().to_vec();
        let zip = Archive::open(&zip).unwrap();
        let three = pb::SortMediaRequest {
            limit: 3,
            ..pb::SortMediaRequest::default()
        };
        let res = found(&zip, &three, &none).unwrap();
        assert!(!res.guessed && res.sure.is_empty());
        let mut first: Vec<char> = names(&res)
            .iter()
            .filter_map(|n| n.chars().next())
            .collect();
        first.sort_unstable();
        assert_eq!(first, ['b', 'l', 'r']);
        assert!(res.media.iter().all(|m| m.likes.is_empty()));
    }
}
