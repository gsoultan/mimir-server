// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! `TeachAgain`: a model that reads its examples from a database or from
//! storage fetches them again now, and a run is queued that goes on from
//! it. `TeachCheckedAnswers`: the answers people checked join a table's
//! examples. And both of them when an alert fires, with nobody asking:
//! Go's `retrainOnAlert`.

use kakarot::{Code, Ctx, Error, Result};
use mimir_api::mimir::v1 as pb;
use mimir_store as tables;
use mimir_training::jobs::JobStatus;
use mimir_training::renew::add_rows;

use super::newer::header;
use super::{copy_name, next_pass, Again};

use crate::auth::{Access, Principal, User, DATABASE_QUERY, EDITOR};
use crate::csv::write_record;
use crate::datasets::archives::bad_table;
use crate::datasets::archs::TABLE;
use crate::datasets::reads::refresh_error;
use crate::files;
use crate::models::event::emit_in;
use crate::models::renew::{kind_word, Source};
use crate::models::service::{caller, precondition};
use crate::models::store as models;
use crate::quality::check::{LearnsFrom, Local, Relearn, Relearning};
use crate::quality::service::CHECKED_ROWS;
use crate::quality::store::{checked, fields};
use crate::storage;
use crate::training::done::job_event;
use mimir_data::gofmt::sprint_float;

/// Who asks when an alert has a model taught again: Go's `retrainActor`.
const ALERTS: &str = "mimir";

impl Again {
    pub(super) async fn teach_again(
        &self,
        ctx: Ctx,
        req: pb::TeachAgainRequest,
    ) -> Result<pb::TeachAgainResponse> {
        self.fetch_and_teach(&ctx, caller(&ctx)?, req, "").await
    }

    /// `TeachAgain`; `why`, when set, says what had the model taught again,
    /// for the run's note, in place of a person asking.
    async fn fetch_and_teach(
        &self,
        ctx: &Ctx,
        p: &Principal,
        req: pb::TeachAgainRequest,
        why: &str,
    ) -> Result<pb::TeachAgainResponse> {
        let db = self.models.db().await?;
        let m = self.models.get(&db, p, &req.model_id).await?;
        let reg = models::registry(&db).await?;
        let mut src = match self.models.renewable(&db, &m, &reg).await? {
            (_, None) => {
                return Err(precondition(&format!(
                    "{} learned from a file you uploaded. Upload a newer file to teach it again.",
                    m.name
                )))
            }
            (Some(src), Some(_)) if !src.data.driver.is_empty() => src,
            (_, Some(why)) => return Err(precondition(&why)),
        };
        self.training.check_limit(&db, p).await?;
        let _turn = self.turn(&m).await?;

        let passes = models::passes_of(&db, &m.id).await?;
        let busy = [JobStatus::Queued as i32, JobStatus::Running as i32];
        if passes.iter().any(|j| busy.contains(&j.status)) {
            return Err(precondition(&format!(
                "{} is learning already. Wait for that pass to finish, then teach it again if you need to.",
                m.name
            )));
        }

        let query = req.query.trim();
        let changed = !query.is_empty() && query != src.data.source_query;
        if changed && !p.can(DATABASE_QUERY) {
            return Err(Error::new(
                Code::FORBIDDEN,
                "Only admins can change where a model's rows come from.",
            ));
        }
        if changed {
            // The rows the model learned from stay as they were, for the
            // versions taught from them; the new ones are a dataset of
            // their own, which the runs from now on read.
            let name = copy_name(&m.name);
            let read = self.datasets.requery(&db, &src.data, query, &name).await;
            src.data = read.map_err(|why| refresh_error(ctx, why))?;
        } else {
            let read = self.datasets.refresh(&db, &mut src.data).await;
            read.map_err(|why| refresh_error(ctx, why))?;
        }
        let Source { job, root, data: d } = src;
        // Whichever run learns again on a schedule hands it to this one, so
        // that new rows are counted from here and the next run comes one
        // interval after it.
        let schedule = [&job, &root]
            .into_iter()
            .chain(&passes)
            .find(|j| j.repeat_seconds > 0)
            .map(|j| (j.id.clone(), j.repeat_seconds, j.min_new_rows));
        let mut next = next_pass(&m, job, &d, p);
        next.fresh = req.fresh;
        next.note = note(&d, changed, why);
        let j = match schedule {
            Some((from, every, min_rows)) => {
                (next.repeat_seconds, next.min_new_rows) = (every, min_rows);
                self.training.add_after(&db, &from, next).await?
            }
            None => self.training.add(&db, next, "").await?,
        };
        let mut detail = format!("{} rows", d.rows);
        if changed {
            detail.push_str(", changed where they come from");
        }
        if req.fresh {
            detail.push_str(", from scratch");
        }
        self.models
            .record
            .audit(p, "model.teach_again", &m.name, &detail)
            .await;
        let team = m.team_id.as_deref().unwrap_or_default();
        emit_in(&db, team, "training.queued", job_event(&j, &d.name)).await;
        Ok(pb::TeachAgainResponse {
            job_id: j.id,
            rows: d.rows,
            ..pb::TeachAgainResponse::default()
        })
    }

    pub(super) async fn teach_checked_answers(
        &self,
        ctx: Ctx,
        req: pb::TeachCheckedAnswersRequest,
    ) -> Result<pb::TeachCheckedAnswersResponse> {
        self.teach_checked(caller(&ctx)?, &req.model_id).await
    }

    /// Adds the answers people checked to the table a model learned from,
    /// and has it learn them.
    async fn teach_checked(
        &self,
        p: &Principal,
        id: &str,
    ) -> Result<pb::TeachCheckedAnswersResponse> {
        let db = self.models.db().await?;
        let m = self.models.get(&db, p, id).await?;
        let reg = models::registry(&db).await?;
        let src = match self.models.renewable(&db, &m, &reg).await? {
            (Some(src), None) => src,
            (Some(src), Some(_)) if !src.data.driver.is_empty() => {
                return Err(precondition(
                    "This model reads its examples from a database, so checked answers can't be added to them here. Add the right answers to that database and it learns them on its next pass.",
                ))
            }
            (_, why) => return Err(precondition(&why.unwrap_or_default())),
        };
        if src.data.kind != TABLE {
            return Err(precondition(&format!(
                "{} learned from {}, not from rows of a table, so checked answers can't be added to its examples.",
                m.name,
                kind_word(src.data.kind)
            )));
        }
        let unreadable = || precondition("The examples this model learned from can't be read.");
        let old = self.datasets.read(&src.data.id).await;
        let old = old.ok_or_else(unreadable)?;
        let (cols, _) = header(&old);
        if cols.is_empty() {
            return Err(unreadable());
        }
        let answers = checked(&db, &m.id, CHECKED_ROWS).await?;
        if answers.is_empty() {
            return Err(precondition(&format!(
                "None of {}'s answers from the last 30 days has been checked yet. Confirm or correct some in its review queue, or have your app send the right answers.",
                m.name
            )));
        }
        let count = i64::try_from(answers.len()).unwrap_or(i64::MAX);
        let target = src.data.target;
        // The examples with the checked answers after them: a few rows
        // alone are too few to read as a table, and the rows already in the
        // examples are added once.
        let joined = files::aside(move || add_rows(&old, &rows_of(&cols, &target, &answers)));
        let joined = joined.await.map_err(bad_table)?;
        if joined.added == 0 {
            return Err(precondition(
                "Every checked answer is already in its examples, so there's nothing new to learn yet.",
            ));
        }
        let renewed = self
            .renew(
                p,
                pb::RenewExamplesRequest {
                    model_id: m.id,
                    file: joined.table,
                    file_name: "checked answers.csv".to_owned(),
                    r#use: pb::FileUse::Add,
                    ..pb::RenewExamplesRequest::default()
                },
            )
            .await?;
        let file = renewed.job.as_ref().and_then(|j| j.file.as_ref());
        Ok(pb::TeachCheckedAnswersResponse {
            answers: count,
            added_rows: file.map_or(0, |f| f.added_rows),
            after_running: renewed.after_running,
            own_copy: renewed.own_copy,
            job: renewed.job,
            ..pb::TeachCheckedAnswersResponse::default()
        })
    }

    async fn on_alert(&self, m: &tables::MlModel, why: &str) -> Result<Relearning> {
        // It acts for the model's team, as an editor would.
        let user = User {
            email: ALERTS.to_owned(),
            team_id: m.team_id.clone().unwrap_or_default(),
            ..User::default()
        };
        let access = Access {
            role: EDITOR,
            all_models: true,
            ..Access::default()
        };
        let p = Principal::new(user, None, None, access);
        let db = self.models.db().await?;
        let reg = models::registry(&db).await?;
        match self.models.renewable(&db, m, &reg).await? {
            (Some(src), None) if src.data.kind == TABLE => {
                let taught = self.teach_checked(&p, &m.id).await?;
                Ok(Relearning {
                    job: taught
                        .job
                        .as_ref()
                        .map(|j| j.id.clone())
                        .unwrap_or_default(),
                    from: LearnsFrom::Checked(taught.added_rows),
                })
            }
            (Some(src), None) => Err(precondition(&format!(
                "It learned from {}, so only a newer file can teach it again.",
                kind_word(src.data.kind)
            ))),
            (Some(src), Some(_)) if !src.data.driver.is_empty() => {
                let req = pb::TeachAgainRequest {
                    model_id: m.id.clone(),
                    ..pb::TeachAgainRequest::default()
                };
                let ctx = Ctx::background();
                let taught = self.fetch_and_teach(&ctx, &p, req, why).await?;
                Ok(Relearning {
                    job: taught.job_id,
                    from: LearnsFrom::Fetched(taught.rows),
                })
            }
            (_, no) => Err(precondition(&no.unwrap_or_default())),
        }
    }
}

impl Relearn for Again {
    fn relearn<'a>(
        &'a self,
        m: &'a tables::MlModel,
        why: &'a str,
    ) -> Local<'a, Result<Relearning>> {
        Box::pin(self.on_alert(m, why))
    }
}

/// What the run says of itself.
fn note(d: &tables::Dataset, changed: bool, why: &str) -> String {
    let said = match (changed, d.driver == storage::DRIVER) {
        (true, true) => "Taught again by hand, from a changed path in storage.",
        (true, false) => "Taught again by hand, from a changed query.",
        _ if why.is_empty() => "Taught again by hand, from the rows fetched just now.",
        _ => return format!("Taught again on its own, from the rows fetched just now: {why}"),
    };
    said.to_owned()
}

/// Checked answers as rows with the examples' columns: each question's
/// cells, and the right answer in `target`. Go's `checkedRowsCSV`.
fn rows_of(cols: &[String], target: &str, answers: &[tables::Answer]) -> Vec<u8> {
    let mut out = String::new();
    write_record(&mut out, cols);
    for a in answers {
        let mut asked = fields(&a.fields).unwrap_or_default();
        let cell = |c: &String| match c == target {
            false => asked.remove(c).unwrap_or_default(),
            // A model that gives a number names no label.
            true if a.label.is_empty() => sprint_float(a.truth_value),
            true => a.truth_label.clone(),
        };
        let row: Vec<String> = cols.iter().map(cell).collect();
        write_record(&mut out, &row);
    }
    out.into_bytes()
}
