// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! `AddMedia`: more photos or sounds for a dataset that has a folder of them
//! for each answer. Those in no folder it knows wait to be sorted
//! ([`super::sorting`]).

use std::collections::BTreeMap;

use kakarot::{Ctx, Result};
use mimir_api::mimir::v1 as pb;
use mimir_runtime::Map;
use mimir_training::archive::{folder, Added, Archive};

use super::archives::{bad_table, made};
use super::fixes::describe;
use super::keep::{self, Rows};
use super::media::{bad_move, count, described, invalid, refused, Kind};
use super::service::{caller, Datasets};
use super::store;
use super::table::Described;
use crate::files;

impl Datasets {
    /// Photos or sounds added to a dataset.
    pub(super) async fn add_media(
        &self,
        ctx: Ctx,
        mut req: pb::AddMediaRequest,
    ) -> Result<pb::AddMediaResponse> {
        let p = caller(&ctx)?;
        let db = self.db().await?;
        // They stay as they are read here until the others are added.
        let turn = keep::turn(&req.id).await?;
        let d = self.owned(&db, p, &req.id).await?;
        let kind = Kind::of(&d)?;
        if !d.version_of.is_empty() {
            return Err(refused(
                "These are what a training run learned from, kept as they were. Add to the dataset they are a version of instead.",
            ));
        }
        if !d.driver.is_empty() {
            return Err(refused(
                "These are read from storage. Put the new ones there, then refresh this dataset.",
            ));
        }
        let more = match req.upload.as_str() {
            "" => Map::keep(std::mem::take(&mut req.archive)),
            id => self.sent(p, id).await?.file,
        };
        let file = self.media_of(&d).await?;
        let new_folders = req.new_folders;
        let data = self.data.clone();
        let joined = files::aside(move || {
            let (file, more) = (file.bytes(), more.bytes());
            joined(&data, file, more, kind, new_folders)
        });
        let (added, new) = joined.await?;
        let mut nd = d.clone();
        if let Some((rows, described)) = new {
            describe(&mut nd, &described);
            self.renew(&db, &mut nd, rows, turn).await?;
            let what = format!("{} added", kind.count(added.names.len()));
            self.record.audit(p, "dataset.add", &d.name, &what).await;
        }
        let mut folders: BTreeMap<&str, usize> = BTreeMap::new();
        let mut loose = 0;
        for name in &added.names {
            match folder(name) {
                Some(dir) => *folders.entry(dir).or_default() += 1,
                None => loose += 1,
            }
        }
        let folders = folders.into_iter().map(|(name, n)| pb::MediaFolder {
            name: name.to_owned(),
            count: count(n),
        });
        let customs = store::customs(&db).await?;
        Ok(pb::AddMediaResponse {
            dataset: Some(self.proto(nd, &customs)),
            folders: folders.collect(),
            loose: count(loose),
            same: count(added.same),
            strange: added.strange,
            names: added.names,
        })
    }
}

/// A ZIP and what it teaches.
type Made = (Rows, Described);

/// The ZIP with those of the other one, and what it teaches then; None when
/// they were all there.
fn joined(
    data: &str,
    file: &[u8],
    more: &[u8],
    kind: Kind,
    new_folders: bool,
) -> Result<(Added, Option<Made>)> {
    let zip = Archive::open(file).map_err(bad_table)?;
    let more = Archive::open(more).map_err(bad_move)?;
    let added = zip.with_added(&more, |name| kind.is(name), new_folders);
    let (new, added) = added.map_err(bad_move)?;
    if added.names.is_empty() && added.same == 0 {
        return Err(invalid(match kind {
            Kind::Photos => "There are no photos in that. JPG, PNG and GIF files work.",
            Kind::Sounds => "There are no sounds in that. WAV files work.",
        }));
    }
    let new = new
        .map(|zip| described(kind, made(data, &zip)?))
        .transpose()?;
    Ok((added, new))
}
