// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! `PredictService`'s `SendFeedback` and `ModelService`'s `ListReviews`. They
//! read the answers waiting in this process, so they are for the server that
//! gives the answers.

use std::sync::Arc;

use kakarot::grpcx::{self, Named};
use kakarot::{Code, Ctx, Endpoint, Error, Result};
use mimir_api::mimir::v1 as pb;
use mimir_store as tables;
use stormbreaker::driver::postgres::AsyncPgDb;

use super::answers::{kept_label, Answers};
use super::store;
use crate::accounts::service::{timestamp, valid_id};
use crate::models::archs::resolve;
use crate::models::service::{caller, invalid, ModelService, Models};
use crate::models::store as models;
use crate::text::go_quote;

/// The most waiting answers listed at once.
const REVIEW_LIST: usize = 50;

/// The most checked answers added to the examples at once, newest first.
pub const CHECKED_ROWS: usize = 5000;

struct Calls {
    models: Models,
    answers: Arc<Answers>,
}

/// Adds `SendFeedback` to `svc`, `PredictService`.
pub fn add_feedback<N: Named + 'static>(
    svc: &grpcx::Service<N>,
    models: Models,
    answers: Arc<Answers>,
) {
    let c = Calls { models, answers };
    svc.unary(
        "SendFeedback",
        Endpoint::new(async move |ctx: Ctx, req: pb::SendFeedbackRequest| {
            c.send_feedback(ctx, req).await
        }),
    );
}

/// Adds `ListReviews` to `svc`.
pub fn add_reviews(svc: &grpcx::Service<ModelService>, models: Models, answers: Arc<Answers>) {
    let c = Calls { models, answers };
    svc.unary(
        "ListReviews",
        Endpoint::new(async move |ctx: Ctx, req: pb::ListReviewsRequest| {
            c.list_reviews(ctx, req).await
        }),
    );
}

fn no_prediction(id: &str) -> Error {
    Error::new(
        Code::NOT_FOUND,
        format!(
            "No prediction with id {} is kept: predictions are kept for feedback for 30 days.",
            go_quote(id)
        ),
    )
}

/// The first ten labels, for a sentence.
fn join_labels(labels: &[String]) -> String {
    const MOST: usize = 10;
    match labels.get(..MOST) {
        Some(first) if labels.len() > MOST => {
            format!("{} and {} more", first.join(", "), labels.len() - MOST)
        }
        _ => labels.join(", "),
    }
}

impl Calls {
    /// An answer, written first when it still waits: feedback sent right
    /// after the prediction.
    async fn answer(&self, db: &AsyncPgDb, id: &str) -> Result<Option<tables::Answer>> {
        let a = store::get(db, id).await?;
        if a.is_some() {
            return Ok(a);
        }
        if self.answers.waits(id) {
            self.answers.flush(db).await?;
        }
        // Looked for once more even when it doesn't wait: it may have been
        // stored since the first look.
        store::get(db, id).await
    }

    async fn send_feedback(
        &self,
        ctx: Ctx,
        req: pb::SendFeedbackRequest,
    ) -> Result<pb::SendFeedbackResponse> {
        let p = caller(&ctx)?;
        let id = req.prediction_id.as_str();
        if !valid_id(id) {
            return Err(no_prediction(id));
        }
        let db = self.models.db().await?;
        // A shadow answer's id is never handed out; its feedback comes
        // with the live answer's. Another team's answer reads as missing.
        let a = self.answer(&db, id).await?;
        let Some(a) = a.filter(|a| a.shadow_of.is_empty()) else {
            return Err(no_prediction(id));
        };
        let Ok(m) = self.models.get(&db, p, &a.model_id).await else {
            return Err(no_prediction(id));
        };
        let number = a.label.is_empty();
        if number && !req.label.is_empty() {
            return Err(invalid(&format!(
                "{} answers with a number: send the right one as value.",
                m.name
            )));
        }
        if !number {
            let reg = models::registry(&db).await?;
            let arch = reg.lookup(&m.architecture);
            let (_, labels) = resolve(arch, &m.input_shape, &m.labels);
            if req.label.is_empty() {
                return Err(invalid(&format!(
                    "Send the right answer as label, one of: {}.",
                    join_labels(labels)
                )));
            }
            // A long label may come back as it was kept, from the review page.
            let known = |l: &String| *l == req.label || kept_label(l) == req.label;
            if !labels.is_empty() && !labels.iter().any(known) {
                return Err(invalid(&format!(
                    "{} isn't one of {}'s answers: {}.",
                    go_quote(&req.label),
                    m.name,
                    join_labels(labels)
                )));
            }
        }
        match store::set_feedback(&db, id, &req.label, req.value).await? {
            Some(a) => Ok(pb::SendFeedbackResponse { correct: a.correct }),
            None => Err(no_prediction(id)),
        }
    }

    async fn list_reviews(
        &self,
        ctx: Ctx,
        req: pb::ListReviewsRequest,
    ) -> Result<pb::ListReviewsResponse> {
        let p = caller(&ctx)?;
        let db = self.models.db().await?;
        let m = self.models.get(&db, p, &req.model_id).await?;
        // Answers still on their way to the database would be missed.
        self.answers.flush(&db).await?;
        let mut res = pb::ListReviewsResponse::default();
        if m.review_below > 0 {
            let below = f64::from(m.review_below) / 100.0;
            let (rows, waiting) = store::review_queue(&db, &m.id, below, REVIEW_LIST).await?;
            res.waiting = waiting;
            res.answers = rows.into_iter().map(review_proto).collect();
        }
        let checked = store::checked(&db, &m.id, CHECKED_ROWS).await?;
        res.checked = i64::try_from(checked.len()).unwrap_or(i64::MAX);
        Ok(res)
    }
}

fn review_proto(a: tables::Answer) -> pb::ReviewAnswer {
    pb::ReviewAnswer {
        id: a.id,
        time: Some(timestamp(a.create_time)),
        label: a.label,
        confidence: a.confidence,
        fields: store::fields(&a.fields)
            .unwrap_or_default()
            .into_iter()
            .collect(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn long_lists_of_labels_are_cut() {
        let of = |n: usize| (0..n).map(|i| i.to_string()).collect::<Vec<_>>();
        assert_eq!(join_labels(&of(2)), "0, 1");
        assert_eq!(join_labels(&of(10)), "0, 1, 2, 3, 4, 5, 6, 7, 8, 9");
        assert_eq!(
            join_labels(&of(12)),
            "0, 1, 2, 3, 4, 5, 6, 7, 8, 9 and 2 more"
        );
    }
}
