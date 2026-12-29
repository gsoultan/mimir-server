// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! How a version of a model does on the model's test questions
//! (`RunTestQuestions`), as internal/exam has it.

use std::collections::HashMap;
use std::rc::Rc;

use kakarot::grpcx::code_of;
use kakarot::{Code, Ctx, Error, Result};
use kinetio_http::grpc;
use mimir_api::mimir::v1 as pb;
use mimir_arch::ask::{encode, Files};
use mimir_runtime::Cancel;
use mimir_store as tables;
use stormbreaker::driver::postgres::AsyncPgDb;

use super::ask::{late, number, Said};
use super::trials::with_version;
use super::{endpoint, Asks};
use crate::asking::{kind, Engine, Fault, Ready};
use crate::models::service::{caller, fields_of, precondition, ModelService, Models};
use crate::models::store;
use crate::quality::answers::matches_truth;
use crate::text::go_quote;

/// Lets go of a version that was only loaded for its exam, however the
/// exam ends.
struct Visitor<'a>(&'a Engine, String);

impl Drop for Visitor<'_> {
    fn drop(&mut self) {
        self.0.forget(&self.1);
    }
}

/// How Connect calls a code, as Go prints an error of its own.
fn code_name(code: grpc::Code) -> &'static str {
    match code {
        grpc::Code::InvalidArgument => "invalid_argument",
        grpc::Code::FailedPrecondition => "failed_precondition",
        grpc::Code::ResourceExhausted => "resource_exhausted",
        grpc::Code::Unavailable => "unavailable",
        grpc::Code::DeadlineExceeded => "deadline_exceeded",
        grpc::Code::NotFound => "not_found",
        _ => "internal",
    }
}

/// What a model's version answered to one question, judged.
fn marked(
    m: &Ready,
    q: &tables::TestQuestion,
    a: std::result::Result<mimir_runtime::Answer, String>,
) -> pb::TestResult {
    let mut out = pb::TestResult {
        test_question_id: q.id.clone(),
        ..pb::TestResult::default()
    };
    match a {
        Ok(a) => {
            let said = Said::of(m, &a).unwrap_or_default();
            let truth = (q.label.as_str(), q.value);
            out.right = matches_truth(number(m), (&said.label, said.value), truth);
            (out.label, out.value) = (said.label, said.value);
        }
        Err(why) => out.error = format!("It couldn't answer: {why}"),
    }
    out
}

impl Asks {
    /// Why a question of an exam has no answer, as Go prints the error.
    async fn unanswered(&self, db: &AsyncPgDb, m: &Ready, f: Fault) -> String {
        if late(&f) {
            return "context deadline exceeded".to_owned();
        }
        let e = self.refusal(db, m, f).await;
        format!("{}: {}", code_name(code_of(e.code)), e.message)
    }

    /// Has version `m` answer the questions, in their order.
    async fn take(
        &self,
        db: &AsyncPgDb,
        m: &Ready,
        qs: &[tables::TestQuestion],
    ) -> Vec<pb::TestResult> {
        let none = Files::default();
        let mut inputs = Vec::with_capacity(qs.len());
        let mut unread: HashMap<usize, String> = HashMap::new();
        for (i, q) in qs.iter().enumerate() {
            let fields = fields_of(&q.fields);
            match encode(&m.kind, &m.columns, &m.features, &fields, none) {
                Ok(x) => inputs.push(x),
                Err(e) => {
                    unread.insert(i, e.to_string());
                }
            }
        }
        let answers = self.engine().answer_all(m, inputs, &Cancel::new()).await;
        let mut answers = answers.into_iter();
        let mut out = Vec::with_capacity(qs.len());
        for (i, q) in qs.iter().enumerate() {
            let a = match unread.remove(&i) {
                Some(why) => Err(why),
                None => match answers.next() {
                    Some(Ok(a)) => Ok(a),
                    Some(Err(f)) => Err(self.unanswered(db, m, f).await),
                    None => Err(String::new()),
                },
            };
            out.push(marked(m, q, a));
        }
        out
    }
}

/// Go's `RunTestQuestions`: how many of its test questions the live
/// version, or another, gets right.
async fn run(
    asks: &Asks,
    models: &Models,
    ctx: Ctx,
    req: pb::RunTestQuestionsRequest,
) -> Result<pb::RunTestQuestionsResponse> {
    let p = caller(&ctx)?;
    let db = models.db().await?;
    let (m, _) = models.case_model(&db, p, &req.model_id).await?;
    let Some(kind) = kind(&db, &m.architecture).await? else {
        let name = &m.architecture;
        let why = format!("This model's type ({name}) isn't available on this server anymore.");
        return Err(precondition(&why));
    };
    let data = asks.engine().data();
    let live = req.version_id.is_empty() || req.version_id == m.version_id;
    let (ready, number, _visitor) = if live {
        let all = store::versions(&db, &m.id).await.unwrap_or_default();
        let number = all.iter().find(|v| v.id == m.version_id);
        let number = number.map_or(0, |v| v.number);
        (Ready::live(data, &m, &kind), number, None)
    } else {
        let Ok(Some(v)) = store::version(&db, &m.id, &req.version_id).await else {
            let id = go_quote(&req.version_id);
            let why = format!("{} has no version {id}.", m.name);
            return Err(Error::new(Code::NOT_FOUND, why));
        };
        let (key, number) = (format!("version/{}", v.id), v.number);
        let theirs = Ready::version(data, &with_version(&m, v), &kind, &key);
        // The model's cut-off stands, whichever version answers.
        (theirs, number, Some(Visitor(asks.engine(), key)))
    };
    let qs = store::test_questions(&db, &m.id).await?;
    let results = asks.take(&db, &ready, &qs).await;
    let right = results.iter().filter(|r| r.right).count();
    let count = |n: usize| i32::try_from(n).unwrap_or(i32::MAX);
    Ok(pb::RunTestQuestionsResponse {
        version_id: ready.version_id.clone(),
        version_number: number,
        right: count(right),
        total: count(results.len()),
        results,
    })
}

/// Adds `RunTestQuestions` to `ModelService`.
pub(super) fn add_calls(
    asks: &Rc<Asks>,
    svc: &kakarot::grpcx::Service<ModelService>,
    models: &Models,
) {
    let models = models.clone();
    svc.unary(
        "RunTestQuestions",
        endpoint(asks, async move |asks: &Rc<Asks>, ctx, req| {
            run(asks, &models, ctx, req).await
        }),
    );
}
