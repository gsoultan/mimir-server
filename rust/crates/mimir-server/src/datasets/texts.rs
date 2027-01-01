// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! What is in a text dataset, what is wrong with it, and the fixes for that
//! ([`mimir_teach::proofread`]).

use kakarot::Result;
use mimir_api::mimir::v1 as pb;
use mimir_data::text::go_quote;
use mimir_data::texts::Private;
use mimir_store as tables;
use mimir_teach::proofread::{Found, Kind, Proof};

use super::archives::bad_table;
use super::cleanup::{fixes_of, Fix};
use super::fixes::bad_fix;
use super::profile::{finding, MANY_COPIES};
use super::scenes;
use super::service::Datasets;
use super::table::Described;
use crate::auth::internal;

fn count(n: usize) -> i64 {
    i64::try_from(n).unwrap_or(i64::MAX)
}

fn open(file: &[u8]) -> Result<Proof<'_>> {
    Proof::read(file).map_err(|e| bad_table(e.into()))
}

/// The writing of a dataset.
pub struct Writing {
    pub file: Vec<u8>,
    /// As it came and the fixes made on it, where there are any.
    pub before: Option<(Vec<u8>, Vec<Fix>)>,
}

impl Writing {
    pub fn bytes(&self) -> usize {
        self.file.len() + self.before.as_ref().map_or(0, |(raw, _)| raw.len())
    }

    fn open(&self) -> Result<Proof<'_>> {
        let proof = open(&self.file)?;
        let Some((raw, fixes)) = &self.before else {
            return Ok(proof);
        };
        proof.made_of(raw, fixes).map_err(|e| bad_table(e.into()))
    }
}

impl Datasets {
    /// The writing of `d` in this file, to be looked through.
    pub(super) async fn writing(&self, d: &tables::Dataset, file: Vec<u8>) -> Result<Writing> {
        let fixes = fixes_of(&d.fixes);
        if fixes.is_empty() {
            return Ok(Writing { file, before: None });
        }
        let raw = self.read_raw(d).await;
        let raw = raw.map_err(|e| internal("read dataset", e))?;
        Ok(Writing {
            file,
            before: Some((raw, fixes)),
        })
    }
}

/// What is in the writing of a dataset, and what is worth a look.
pub fn profile(w: &Writing) -> Result<pb::DataProfile> {
    let proof = w.open()?;
    let f = proof.found();
    Ok(pb::DataProfile {
        rows: count(f.pieces),
        read: count(f.pieces),
        findings: findings(&f),
        text: Some(pb::TextProfile {
            plain: proof.plain,
            chats: count(f.chats),
            prompts: count(f.prompts),
            passages: count(f.passages),
            words: count(f.words),
            usual_words: count(f.usual_words),
            longest_words: count(f.longest_words),
        }),
        ..pb::DataProfile::default()
    })
}

/// What's worth a look, most important first.
fn findings(f: &Found) -> Vec<pb::ProfileFinding> {
    let many = |n: usize| match count(n) * 100 >= MANY_COPIES * count(f.pieces) {
        true => "bad",
        false => "warn",
    };
    let of = |kind: Kind, n: usize, level: &str| pb::ProfileFinding {
        count: count(n),
        total: count(f.pieces),
        ..finding(kind.name(), level)
    };
    let mut out = vec![
        pb::ProfileFinding {
            values: names(&f.kinds),
            ..of(Kind::Private, f.private, "bad")
        },
        pb::ProfileFinding {
            a: f.clashing as f64,
            ..of(Kind::Clashes, f.clashes, "warn")
        },
        of(Kind::Repeats, f.repeats, many(f.repeats)),
        of(Kind::Blank, f.blank, "warn"),
        of(Kind::Cut, f.cut, "warn"),
    ];
    out.retain(|f| f.count > 0);
    if out.is_empty() {
        out.push(finding("ok", "ok"));
    }
    if f.with_own > 0 {
        out.push(pb::ProfileFinding {
            values: f.own.clone(),
            ..of(Kind::Own, f.with_own, "info")
        });
    }
    out
}

fn names(kinds: &[Private]) -> Vec<String> {
    kinds.iter().map(|k| k.name().to_owned()).collect()
}

/// A file with its fixes made, those with what each changed, and what the
/// file has then.
pub fn fixed(file: &[u8], fixes: &[Fix]) -> Result<(Vec<u8>, Vec<Fix>, Described)> {
    let (file, done) = match fixes.is_empty() {
        true => (file.to_vec(), Vec::new()),
        false => open(file)?.fixed(fixes).map_err(|e| match e {
            mimir_teach::Error::Table(why) => bad_fix(&why),
            e => bad_table(e.into()),
        })?,
    };
    let described = scenes::text(&file)?;
    Ok((file, done, described))
}

/// A page of a dataset's examples, or of those behind something its profile
/// found, and how many there are.
pub fn examples(
    w: &Writing,
    picked: Option<&pb::RowMatch>,
    offset: usize,
    limit: usize,
) -> Result<(Vec<pb::TextExample>, i64)> {
    let kind = match picked.map(|m| m.finding.as_str()) {
        None | Some("") => None,
        Some(name) => Some(Kind::named(name).ok_or_else(|| {
            bad_fix(&format!(
                "mimir can't pick the examples for {}",
                go_quote(name)
            ))
        })?),
    };
    let (shown, total) = w.open()?.shown(kind, offset, limit);
    let examples = shown.into_iter().map(|s| pb::TextExample {
        place: count(s.place),
        question: s.question,
        before: count(s.before),
        answer: s.answer,
        times: count(s.times),
        goes: !s.stays,
        details: s.details,
    });
    Ok((examples.collect(), count(total)))
}
