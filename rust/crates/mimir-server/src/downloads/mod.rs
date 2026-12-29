// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! The plain HTTP calls that read results: a scoring's, a solution's (both
//! of its APIs) and a visit plan's, as internal/api serves them under
//! /api, the calls next to them that run a solution or ask it, and the one
//! that gives a model a newer file.

pub mod examples;
pub mod excel;
pub mod fields;
pub mod pdf;
pub mod reply;
pub mod report;
mod solutions;
pub mod upload;
mod visits;
pub mod zip;

use std::rc::Rc;
use std::sync::Arc;

use kakarot::{Code, Ctx, Error, Result};
use kinetio_http::stream::{BodyReader, ResponseWriter};
use kinetio_http::{Method, Request, Response, Service, StatusCode};

use self::reply::{Body, Reply, Shape};
use self::upload::Uploads;
use crate::again::Again;
use crate::auth::Guard;
use crate::models::service::Models;
use crate::models::standalone;
use crate::scorings::models::caller;
use crate::scorings::service::Scorings;
use crate::scorings::store as scorings;
use crate::solutions::calls::Solved;
use crate::solutions::service::Solutions;
use crate::visits::service::Visits;

/// What a path names.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Page {
    /// /api/scorings/{id}/results
    Scoring,
    /// /api/visit-plans/{id}/visits.csv
    VisitPlan,
    /// /api/solutions/{id}/results
    Results,
    /// /api/solutions/{id}/results/{key}
    Key,
    /// /api/solutions/{id}/runs/{run}
    Run,
    /// /api/solutions/{id}/runs/{run}/results
    RunResults,
    /// /api/v2/solutions/{id}/fields, read or set
    Fields,
    SetFields,
    /// /api/v2/solutions/{id}/results
    Results2,
    /// /api/v2/solutions/{id}/results/{key}
    Key2,
    /// /api/v2/solutions/{id}/runs/{run}/results
    RunResults2,
    /// /api/uploads, sent to
    Upload,
    /// /api/models/{id}/standalone
    Standalone,
    /// /api/solutions/{id}/runs, sent a list
    Runs,
    /// /api/v2/solutions/{id}/answers, sent rows
    Answers,
    /// /api/models/{id}/examples, sent a newer file
    Examples,
}

impl Page {
    /// The procedure that does the same, whose permission the call needs.
    fn procedure(self) -> &'static str {
        match self {
            Page::Scoring => "/mimir.v1.ScoringService/GetScoring",
            Page::VisitPlan => "/mimir.v1.VisitService/GetVisitPlan",
            Page::Results | Page::Run | Page::RunResults | Page::Results2 | Page::RunResults2 => {
                "/mimir.v1.SolutionService/GetSolutionRun"
            }
            Page::Key | Page::Key2 | Page::Fields => "/mimir.v1.SolutionService/LookupSolution",
            Page::SetFields => "/mimir.v1.SolutionService/UpdateSolution",
            Page::Upload => "/mimir.v1.ModelService/CreateModel",
            Page::Standalone => "/mimir.v1.ModelService/UpdateModel",
            Page::Runs => "/mimir.v1.SolutionService/StartSolutionRun",
            Page::Answers => "/mimir.v1.SolutionService/AnswerSolution",
            Page::Examples => "/mimir.v1.DatasetService/RenewExamples",
        }
    }

    /// Whether it is for a server with nothing behind it: it asks models,
    /// queues work for the runner that does, or gives a model's own file.
    fn alone(self) -> bool {
        matches!(
            self,
            Page::Runs | Page::Answers | Page::Examples | Page::Standalone
        )
    }

    fn shape(self) -> Shape {
        match self {
            Page::Fields
            | Page::SetFields
            | Page::Results2
            | Page::Key2
            | Page::RunResults2
            | Page::Answers => Shape::Nested,
            _ => Shape::Plain,
        }
    }
}

/// The page a call asks for, with the parts of its path that name things:
/// whose it is, and the run or key. Go's patterns in
/// internal/server/server.go; a GET one takes HEAD too.
fn find(method: Method, path: &str) -> Option<(Page, String, String)> {
    let read = matches!(method, Method::Get | Method::Head);
    let mut parts = path.strip_prefix("/api/")?.split('/');
    let mut next = || parts.next();
    let (page, id, more) = match next()? {
        "scorings" => (Page::Scoring, next()?, (next()?, next(), next())),
        "models" => (Page::Examples, next()?, (next()?, next(), next())),
        "visit-plans" => (Page::VisitPlan, next()?, (next()?, next(), next())),
        "solutions" => (Page::Results, next()?, (next()?, next(), next())),
        "v2" if next()? == "solutions" => (Page::Results2, next()?, (next()?, next(), next())),
        _ => return None,
    };
    if next().is_some() || id.is_empty() {
        return None;
    }
    let page = match (page, more) {
        (Page::Scoring, ("results", None, _)) if read => Page::Scoring,
        (Page::VisitPlan, ("visits.csv", None, _)) if read => Page::VisitPlan,
        (Page::Examples, ("examples", None, _)) if method == Method::Post => Page::Examples,
        (Page::Results, ("results", None, _)) if read => Page::Results,
        (Page::Results, ("results", Some(_), None)) if read => Page::Key,
        (Page::Results, ("runs", Some(_), None)) if read => Page::Run,
        (Page::Results, ("runs", Some(_), Some("results"))) if read => Page::RunResults,
        (Page::Examples, ("standalone", None, _)) if read => Page::Standalone,
        (Page::Results, ("runs", None, _)) if method == Method::Post => Page::Runs,
        (Page::Results2, ("answers", None, _)) if method == Method::Post => Page::Answers,
        (Page::Results2, ("fields", None, _)) if read => Page::Fields,
        (Page::Results2, ("fields", None, _)) if method == Method::Put => Page::SetFields,
        (Page::Results2, ("results", None, _)) if read => Page::Results2,
        (Page::Results2, ("results", Some(_), None)) if read => Page::Key2,
        (Page::Results2, ("runs", Some(_), Some("results"))) if read => Page::RunResults2,
        _ => return None,
    };
    let part = |s: &str| crate::gourl::path_unescape(s).ok();
    let of = part(more.1.unwrap_or(""))?;
    if more.1.is_some() && of.is_empty() {
        return None;
    }
    Some((page, part(id)?, of))
}

/// Whether the call is answered here when nothing is behind this server:
/// [`serves`], the uploads models are added from (`CreateModel` takes them
/// from this process's list), models packed to run on their own, and what
/// asks models or queues work for this process's runner.
#[must_use]
pub fn serves_all(req: &Request<'_>) -> bool {
    is_upload(req)
        || find(req.method(), req.path()).is_some_and(|(page, ..)| page.alone())
        || serves(req)
}

fn is_upload(req: &Request<'_>) -> bool {
    req.method() == Method::Post && req.path() == "/api/uploads"
}

/// Whether the call is answered here, whatever this process runs besides.
#[must_use]
pub fn serves(req: &Request<'_>) -> bool {
    find(req.method(), req.path()).is_some_and(|(page, ..)| !page.alone())
}

fn nothing() -> Error {
    Error::new(Code::NOT_FOUND, "No such page.")
}

/// What the downloads read from.
pub struct Downloads {
    guard: Guard,
    scorings: Scorings,
    solutions: Solutions,
    visits: Visits,
    uploads: Option<Arc<Uploads>>,
    models: Option<Models>,
    solved: Option<Rc<Solved>>,
    again: Option<Again>,
}

impl Downloads {
    pub fn new(guard: Guard, scorings: Scorings, solutions: Solutions, visits: Visits) -> Self {
        Downloads {
            guard,
            scorings,
            solutions,
            visits,
            uploads: None,
            models: None,
            solved: None,
            again: None,
        }
    }

    /// Takes newer files of models' examples: see [`serves_all`].
    pub fn again(mut self, again: Again) -> Self {
        self.again = Some(again);
        self
    }

    /// Runs solutions over the lists apps send, and answers their rows:
    /// see [`serves_all`].
    pub fn solved(mut self, solved: Rc<Solved>) -> Self {
        self.solved = Some(solved);
        self
    }

    /// Takes uploads too, into the list `CreateModel` takes them from: see
    /// [`serves_all`].
    pub fn uploads(mut self, uploads: Arc<Uploads>) -> Self {
        self.uploads = Some(uploads);
        self
    }

    /// Hands out models packed to run on their own too.
    pub fn models(mut self, models: Models) -> Self {
        self.models = Some(models);
        self
    }

    /// The page a call asks for here.
    fn page(&self, req: &Request<'_>) -> Option<(Page, String, String)> {
        if self.uploads.is_some() && is_upload(req) {
            return Some((Page::Upload, String::new(), String::new()));
        }
        let made_for = |page: &Page| match page {
            Page::Standalone => self.models.is_some(),
            page => !page.alone() || self.solved.is_some(),
        };
        find(req.method(), req.path()).filter(|(page, ..)| made_for(page))
    }

    /// `rest` with the downloads served in front of it.
    pub fn before<L>(self, rest: L) -> Before<L> {
        Before {
            downloads: Rc::new(self),
            rest,
        }
    }

    async fn answer(
        &self,
        req: &Request<'_>,
        body: BodyReader,
        (page, id, of): (Page, &str, &str),
    ) -> Result<Reply> {
        let ctx = self
            .guard
            .check_as(Ctx::background(), req, page.procedure())
            .await?;
        let p = caller(&ctx)?;
        match page {
            Page::Scoring => self.scoring(req, p, id).await,
            Page::VisitPlan => visits::plan(&self.visits, req, p, id).await,
            Page::Results => solutions::results(&self.solutions, req, p, id).await,
            Page::Key => solutions::key(&self.solutions, p, id, of).await,
            Page::Run => solutions::run(&self.solutions, p, id, of).await,
            Page::RunResults => solutions::run_results(&self.solutions, req, p, id, of).await,
            Page::Fields => solutions::fields(&self.solutions, p, id, None).await,
            Page::SetFields => solutions::fields(&self.solutions, p, id, Some(body)).await,
            Page::Results2 => solutions::results2(&self.solutions, req, p, id).await,
            Page::Key2 => solutions::key2(&self.solutions, p, id, of).await,
            Page::RunResults2 => solutions::run_results2(&self.solutions, req, p, id, of).await,
            Page::Upload => match &self.uploads {
                Some(uploads) => uploads.receive(req, body, p).await,
                None => Err(nothing()),
            },
            Page::Examples => {
                let again = self.again.as_ref().ok_or_else(nothing)?;
                let most = self.uploads.as_ref().map_or(0, |u| u.most());
                examples::take(again, req, body, most, p, id).await
            }
            Page::Standalone => match &self.models {
                Some(models) => standalone::download(models, req, p, id).await,
                None => Err(nothing()),
            },
            Page::Runs | Page::Answers => {
                let solved = self.solved.as_ref().ok_or_else(nothing)?;
                if page == Page::Runs {
                    solutions::runs(solved, &ctx, req, body, p, id).await
                } else {
                    solutions::answers(solved, body, p, id).await
                }
            }
        }
    }

    /// Go's `ScoringResultsHandler`: the latest results, as a CSV file.
    async fn scoring(
        &self,
        req: &Request<'_>,
        p: &crate::auth::Principal,
        id: &str,
    ) -> Result<Reply> {
        let db = self.scorings.db().await?;
        let (sc, _) = self.scorings.owned(&db, p, id).await?;
        let path = scorings::result_path(&self.scorings.data, &sc.row.id);
        let Ok(file) = kinetio::fs::File::open(&path).await else {
            return Err(Error::new(
                Code::NOT_FOUND,
                "This scoring has no results yet.",
            ));
        };
        let meta = file
            .metadata()
            .await
            .map_err(|e| crate::auth::internal("scoring results", e))?;
        let name = format!("{}.csv", reply::file_name(&sc.row.name));
        let reply = Reply::download("text/csv; charset=utf-8", &name, Body::Whole(Vec::new()));
        Ok(reply::serve_content(
            req,
            file,
            meta.len(),
            meta.modified().ok(),
            reply,
        ))
    }
}

/// A service with the downloads in front of it: see [`Downloads::before`].
pub struct Before<L> {
    downloads: Rc<Downloads>,
    rest: L,
}

impl<L: Service> Service for Before<L> {
    async fn call(&self, req: Request<'_>) -> Response {
        if self.downloads.page(&req).is_some() {
            // Every download is a stream.
            return Response::new(StatusCode::INTERNAL_SERVER_ERROR);
        }
        self.rest.call(req).await
    }

    fn is_stream(&self, req: &Request<'_>) -> bool {
        self.downloads.page(req).is_some() || self.rest.is_stream(req)
    }

    async fn call_stream(&self, req: Request<'_>, body: BodyReader, response: ResponseWriter) {
        let Some((page, id, of)) = self.downloads.page(&req) else {
            return self.rest.call_stream(req, body, response).await;
        };
        let reply = self
            .downloads
            .answer(&req, body, (page, &id, &of))
            .await
            .unwrap_or_else(|e| reply::refuse(&e, page.shape()));
        reply.send(&req, response, "download").await;
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::panic)]
mod tests {
    use super::*;

    #[test]
    fn finds_what_go_s_patterns_do() {
        let get = |path: &str| find(Method::Get, path).map(|(p, a, b)| (p, a + "|" + &b));
        for (path, page, names) in [
            ("/api/scorings/s1/results", Page::Scoring, "s1|"),
            ("/api/visit-plans/v1/visits.csv", Page::VisitPlan, "v1|"),
            ("/api/solutions/a/results", Page::Results, "a|"),
            ("/api/solutions/a/results/k%2F1%20x", Page::Key, "a|k/1 x"),
            ("/api/solutions/a/runs/r", Page::Run, "a|r"),
            ("/api/solutions/a/runs/r/results", Page::RunResults, "a|r"),
            ("/api/models/m/standalone", Page::Standalone, "m|"),
            ("/api/v2/solutions/a/fields", Page::Fields, "a|"),
            ("/api/v2/solutions/a/results", Page::Results2, "a|"),
            ("/api/v2/solutions/a/results/k", Page::Key2, "a|k"),
            (
                "/api/v2/solutions/a/runs/r/results",
                Page::RunResults2,
                "a|r",
            ),
        ] {
            assert_eq!(get(path), Some((page, names.to_owned())), "{path}");
        }
        for path in [
            "/api/scorings/s1",
            "/api/scorings//results",
            "/api/scorings/s1/results/",
            "/api/solutions/a/runs",
            "/api/solutions/a/runs/r/results/x",
            "/api/v2/solutions/a/answers",
            "/api/v2/solutions/a/runs/r",
            "/api/v2/scorings/a/results",
            "/api/uploads",
            "/scorings/s1/results",
        ] {
            assert_eq!(get(path), None, "{path}");
        }
        let post = |path: &str| find(Method::Post, path);
        assert!(post("/api/solutions/a/results").is_none());
        assert!(find(Method::Head, "/api/scorings/s1/results").is_some());
        assert_eq!(
            find(Method::Put, "/api/v2/solutions/a/fields").unwrap().0,
            Page::SetFields
        );
        assert!(find(Method::Put, "/api/v2/solutions/a/results").is_none());
        let page = |path: &str| post(path).map(|(p, a, _)| (p, a));
        let runs = page("/api/solutions/a/runs");
        assert_eq!(runs, Some((Page::Runs, "a".to_owned())));
        let answers = page("/api/v2/solutions/a/answers");
        assert_eq!(answers, Some((Page::Answers, "a".to_owned())));
        assert!(post("/api/solutions/a/runs/r").is_none());
    }

    #[test]
    fn every_page_s_procedure_has_a_permission() {
        let go = std::fs::read_to_string(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../../internal/auth/interceptor.go"
        ))
        .unwrap();
        for page in [
            Page::Scoring,
            Page::VisitPlan,
            Page::Results,
            Page::Key,
            Page::SetFields,
            Page::Upload,
            Page::Standalone,
            Page::Runs,
            Page::Answers,
        ] {
            assert!(go.contains(&format!("\"{}\"", page.procedure())));
        }
    }
}
