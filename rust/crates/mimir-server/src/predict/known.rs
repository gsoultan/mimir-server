// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! Known answers: what people gave a model to say to some questions
//! without being asked, as internal/api's cases.go has it.

use std::collections::HashMap;
use std::rc::Rc;
use std::time::{Duration, Instant};

use kakarot::{Ctx, Error, Result};
use mimir_api::mimir::v1 as pb;
use mimir_arch::registry::output;
use mimir_store as tables;
use stormbreaker::driver::postgres::AsyncPgDb;

use super::ask::micros;
use super::{endpoint, Asks};
use crate::accounts::service::actor;
use crate::asking::Ready;
use crate::auth::rate_limited;
use crate::log;
use crate::models::service::{
    caller, case_answer, case_fields, case_not_found, clean_note, describe_case, fields_of,
    known_proto, not_found, ModelService, Models,
};
use crate::models::store::{self, CaseWrite, NewCase};

/// How long a model's known answers are used before they are read again,
/// so that a change made on another server takes effect soon; changes made
/// here take effect at once.
pub(super) const KEEP: Duration = Duration::from_secs(30);

/// A known answer as `Predict` uses it.
#[derive(Clone, Debug, Default, PartialEq)]
pub(super) struct Known {
    id: String,
    /// The columns it matches and their values.
    matches: Vec<(String, String)>,
    label: String,
    value: f64,
}

impl From<tables::KnownAnswer> for Known {
    fn from(k: tables::KnownAnswer) -> Known {
        Known {
            matches: fields_of(&k.match_).into_iter().collect(),
            id: k.id,
            label: k.label,
            value: k.value,
        }
    }
}

/// A letter without its case.
fn plain(c: char) -> char {
    let mut upper = c.to_uppercase();
    let u = match (upper.next(), upper.next()) {
        (Some(u), None) => u,
        _ => c,
    };
    let mut lower = u.to_lowercase();
    match (lower.next(), lower.next()) {
        (Some(l), None) => l,
        _ => u,
    }
}

/// Whether two texts are the same but for the case of their letters. Go's
/// `strings.EqualFold`.
fn equal_fold(a: &str, b: &str) -> bool {
    a == b || a.chars().map(plain).eq(b.chars().map(plain))
}

impl Known {
    /// Whether a question's fields hold every one of its values, without
    /// case or the spaces around them. One with nothing to match matches
    /// nothing.
    fn fits(&self, fields: &HashMap<String, String>) -> bool {
        let named = |col: &str| {
            let exact = fields.get(col);
            exact.or_else(|| {
                let mut all = fields.iter();
                all.find(|(name, _)| equal_fold(name, col)).map(|(_, v)| v)
            })
        };
        !self.matches.is_empty()
            && self.matches.iter().all(|(col, want)| {
                named(col).is_some_and(|got| equal_fold(got.trim(), want.trim()))
            })
    }
}

/// The known answer for `fields`: of those that match, the one that names
/// the most columns, then the oldest. Go's `PickKnown`.
fn pick<'a>(all: &'a [Known], fields: &HashMap<String, String>) -> Option<&'a Known> {
    let mut best: Option<&Known> = None;
    for k in all {
        let more = best.is_none_or(|b| k.matches.len() > b.matches.len());
        if more && k.fits(fields) {
            best = Some(k);
        }
    }
    best
}

/// `Predict`'s answer from a known one.
fn reply(k: &Known, number: bool, start: Instant) -> pb::PredictResponse {
    let mut res = pb::PredictResponse {
        known_answer_id: k.id.clone(),
        duration_micros: micros(start),
        ..pb::PredictResponse::default()
    };
    if number {
        (res.number, res.value) = (true, k.value);
        res.output = Some(pb::Tensor {
            shape: vec![1],
            values: vec![k.value as f32],
        });
    } else {
        res.guesses = vec![pb::Guess {
            label: k.label.clone(),
            probability: 1.0,
        }];
    }
    res
}

impl Asks {
    /// The known answer for a question asked by column name, counted;
    /// `None` when none matches.
    pub(super) async fn known_answer(
        &self,
        db: &AsyncPgDb,
        m: &Ready,
        fields: &HashMap<String, String>,
        start: Instant,
    ) -> Option<pb::PredictResponse> {
        let kind = m.kind.answers.as_str();
        let can = matches!(kind, output::CLASS | output::NUMBER) && !m.columns.is_empty();
        if fields.is_empty() || !can {
            return None;
        }
        let all = self.known_of(db, &m.id).await?;
        let k = pick(&all, fields)?;
        self.answers.hit(&k.id);
        Some(reply(k, kind == output::NUMBER, start))
    }

    /// A model's known answers. When they can't be read, those read last
    /// are used, or none: the model answers itself.
    async fn known_of(&self, db: &AsyncPgDb, id: &str) -> Option<Rc<Vec<Known>>> {
        let read = self.known.get(id, async || {
            let rows = store::known_answers(db, id).await?;
            Ok(rows.into_iter().map(Known::from).collect())
        });
        match read.await {
            Ok(all) => Some(all),
            Err(e) => {
                let fields = [
                    ("model_id", id.into()),
                    ("error", e.message.to_string().into()),
                ];
                log::warn("known answers: couldn't read them", &fields);
                self.known.last(id)
            }
        }
    }
}

/// Go's `SaveKnownAnswer`: a new one, or a change to one, which keeps its
/// hits.
async fn save(
    asks: &Asks,
    models: &Models,
    ctx: Ctx,
    req: pb::SaveKnownAnswerRequest,
) -> Result<pb::SaveKnownAnswerResponse> {
    let p = caller(&ctx)?;
    let db = models.db().await?;
    let (m, a) = models.case_model(&db, p, &req.model_id).await?;
    let k = req.known_answer.unwrap_or_default();
    let fields = case_fields(&m, &k.r#match, "to match")?;
    let (label, value) = case_answer(&m, &a, &k.label, k.value)?;
    let note = clean_note(&k.note)?;
    let who = actor(p);
    let new = NewCase {
        id: &k.id,
        model_id: &m.id,
        fields: &fields,
        label: &label,
        value,
        note: &note,
        created_by: &who,
    };
    let saved = match store::save_known_answer(&db, new).await? {
        CaseWrite::Done(k) => k,
        CaseWrite::NoModel => return Err(not_found(&m.id)),
        CaseWrite::NotFound => return Err(case_not_found("known answer")),
        CaseWrite::TooMany => {
            return Err(Error::new(
                rate_limited(),
                "This model has as many known answers as it can keep. Delete some first.",
            ));
        }
    };
    let what = describe_case(&fields, &label, value, &a);
    let detail = format!("saved a known answer: {what}");
    asks.record.audit(p, "model.update", &m.name, &detail).await;
    Ok(pb::SaveKnownAnswerResponse {
        known_answer: Some(known_proto(&saved)),
    })
}

/// Go's `DeleteKnownAnswer`.
async fn delete(
    asks: &Asks,
    models: &Models,
    ctx: Ctx,
    req: pb::DeleteKnownAnswerRequest,
) -> Result<pb::DeleteKnownAnswerResponse> {
    let p = caller(&ctx)?;
    let db = models.db().await?;
    let m = models.get(&db, p, &req.model_id).await?;
    if !store::delete_known_answer(&db, &m.id, &req.id).await? {
        return Err(case_not_found("known answer"));
    }
    let detail = "deleted a known answer";
    asks.record.audit(p, "model.update", &m.name, detail).await;
    Ok(pb::DeleteKnownAnswerResponse::default())
}

/// Adds the calls that change known answers to `ModelService`: every core
/// of this process reads them again once one ends.
pub(super) fn add_calls(
    asks: &Rc<Asks>,
    svc: &kakarot::grpcx::Service<ModelService>,
    models: &Models,
) {
    let m = models.clone();
    svc.unary(
        "SaveKnownAnswer",
        endpoint(asks, async move |asks: &Rc<Asks>, ctx, req| {
            save(asks, &m, ctx, req).await
        }),
    );
    let m = models.clone();
    svc.unary(
        "DeleteKnownAnswer",
        endpoint(asks, async move |asks: &Rc<Asks>, ctx, req| {
            delete(asks, &m, ctx, req).await
        }),
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fields(of: &[(&str, &str)]) -> HashMap<String, String> {
        let owned = of.iter().map(|(k, v)| ((*k).into(), (*v).into()));
        owned.collect()
    }

    fn known(id: &str, of: &[(&str, &str)]) -> Known {
        Known {
            id: id.into(),
            matches: fields(of).into_iter().collect(),
            ..Known::default()
        }
    }

    #[test]
    fn case_and_spaces_dont_matter() {
        let k = known("a", &[("City", " Bandung"), ("Kind", "Straße")]);
        assert!(k.fits(&fields(&[("city", "BANDUNG "), ("Kind", "straße")])));
        assert!(!k.fits(&fields(&[("city", "Bandung"), ("Kind", "strasse")])));
        assert!(!k.fits(&fields(&[("city", "Bandung")])));
        assert!(!known("b", &[]).fits(&fields(&[("city", "Bandung")])));
    }

    #[test]
    fn letters_fold_as_go_folds_them() {
        for (a, b, same) in [
            ("K", "\u{212a}", true), // the Kelvin sign
            ("s", "\u{17f}", true),  // the long s
            ("ß", "ẞ", true),
            ("ß", "ss", false),
            ("Σ", "ς", true),
            ("é", "e", false),
        ] {
            assert_eq!(equal_fold(a, b), same, "{a} {b}");
        }
    }

    #[test]
    fn the_one_naming_most_columns_wins_then_the_oldest() {
        let all = [
            known("first", &[("a", "1")]),
            known("second", &[("a", "1")]),
            known("more", &[("a", "1"), ("b", "2")]),
        ];
        let id = |q: &[(&str, &str)]| pick(&all, &fields(q)).map(|k| k.id.clone());
        assert_eq!(id(&[("a", "1")]).as_deref(), Some("first"));
        assert_eq!(id(&[("a", "1"), ("b", "2")]).as_deref(), Some("more"));
        assert_eq!(id(&[("b", "2")]), None);
    }
}
