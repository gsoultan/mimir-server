// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! `RenewExamples`: a newer file of what a model learned from, checked against
//! its examples, stored as them, and a run queued that learns from it.

use kakarot::{Ctx, Result};
use mimir_api::mimir::v1 as pb;
use mimir_store as tables;
use mimir_training::jobs::JobStatus;
use stormbreaker::driver::postgres::AsyncPgDb;

use super::newer::{Checked, Newer};
use super::{copy_name, next_pass, store, Again};
use crate::accounts::service::actor;
use crate::accounts::store::new_id;
use crate::auth::{internal, Principal};
use crate::benchmarks::learned::would_be_honest;
use crate::datasets::archives::is_archive;
use crate::datasets::archs::TABLE;
use crate::datasets::keep::{turn, Rows};
use crate::models::event::emit_in;
use crate::models::proto::{file_proto, job_proto};
use crate::models::renew::Source;
use crate::models::service::{caller, precondition};
use crate::models::store as models;
use crate::training::done::job_event;
use crate::{files, log};

/// Said of a run that never started.
const REPLACED: &str =
    "A newer file came before this pass started, so the pass for that file learns instead.";

/// The most bytes of a file's name that are kept.
const MAX_FILE_NAME: usize = 255;

/// The runs that still go on from a model, once a newer file came.
#[derive(Default)]
struct Waiting {
    replaced: bool,
    running: bool,
}

impl Again {
    pub(super) async fn renew_examples(
        &self,
        ctx: Ctx,
        req: pb::RenewExamplesRequest,
    ) -> Result<pb::RenewExamplesResponse> {
        self.renew(caller(&ctx)?, req).await
    }

    /// `RenewExamples`, for the call and for apps that send the file.
    pub async fn renew(
        &self,
        p: &Principal,
        req: pb::RenewExamplesRequest,
    ) -> Result<pb::RenewExamplesResponse> {
        let db = self.models.db().await?;
        let m = self.models.get(&db, p, &req.model_id).await?;
        let _turn = match req.check_only {
            true => None,
            false => Some(self.turn(&m).await?),
        };
        let reg = models::registry(&db).await?;
        let src = match self.models.renewable(&db, &m, &reg).await? {
            (Some(src), None) => src,
            (_, why) => return Err(precondition(&why.unwrap_or_default())),
        };
        self.renew_from(&db, p, &m, src, req, false).await
    }

    /// Renews `src`, what model `m` learned from, for a caller that has the
    /// model's turn unless it only checks. `plain` says that the file is
    /// written as the examples are, and not as a person wrote it.
    pub(super) async fn renew_from(
        &self,
        db: &AsyncPgDb,
        p: &Principal,
        m: &tables::MlModel,
        src: Source,
        req: pb::RenewExamplesRequest,
        plain: bool,
    ) -> Result<pb::RenewExamplesResponse> {
        let how = how_of(&req, m);
        let rows = match (req.upload.as_str(), req.check_only) {
            ("", _) => Rows::from(req.file),
            // It is used by the call that comes once this was looked at.
            (id, true) => self.datasets.sent_to_look(p, id).await?,
            (id, false) => self.datasets.sent(p, id).await?,
        };
        let checked = self.compare(db, m, &src, rows, how, plain).await?;
        if req.check_only {
            return Ok(pb::RenewExamplesResponse {
                check: Some(checked.check),
                ..pb::RenewExamplesResponse::default()
            });
        }
        self.training.check_limit(db, p).await?;

        let check = checked.check.clone();
        let (added, how, sum) = (checked.added.max(0), checked.how, checked.sum.clone());
        let (d, own_copy) = self.keep(db, m, &src, checked).await?;
        let waiting = self.give_way(db, m).await?;
        let name = file_name(&req.file_name, is_archive(d.kind));
        let joined = match how {
            pb::FileUse::Add => "added to the examples",
            _ => "replaced the examples",
        };
        let mut next = next_pass(m, src.job, &d, p);
        next.fresh = req.fresh;
        next.note = format!("Learned from {name} ({joined}).");
        let j = self.training.add(db, next, "").await?;
        let mut f = tables::ExampleFile {
            id: new_id(),
            create_time: models::now(),
            model_id: m.id.clone(),
            dataset_id: d.id.clone(),
            job_id: j.id.clone(),
            file_name: name,
            sha256: sum,
            use_: how as i32,
            rows: d.rows,
            added_rows: added,
            duplicates: check.duplicates,
            created_by: actor(p),
        };
        store::add_file(db, &mut f)
            .await
            .map_err(|e| internal("add example file", e))?;
        let detail = format!("{}, {joined}, {} rows", f.file_name, d.rows);
        self.models
            .record
            .audit(p, "model.renew", &m.name, &detail)
            .await;
        let team = m.team_id.as_deref().unwrap_or_default();
        emit_in(db, team, "training.queued", job_event(&j, &d.name)).await;
        let mut job = job_proto(&j, &d.name);
        job.file = Some(file_proto(&f, None, &m.version_id));
        Ok(pb::RenewExamplesResponse {
            check: Some(check),
            job: Some(job),
            after_running: waiting.running,
            replaced_waiting: waiting.replaced,
            own_copy,
        })
    }

    /// Checks `rows`, a newer file, against what model `m` learned from, on another
    /// thread.
    async fn compare(
        &self,
        db: &AsyncPgDb,
        m: &tables::MlModel,
        src: &Source,
        rows: Rows,
        how: pb::FileUse,
        plain: bool,
    ) -> Result<Checked> {
        let d = &src.data;
        let old = match self.datasets.examples_of(d).await {
            Ok(old) => Some(old),
            Err(e) => {
                let of = [
                    ("dataset_id", d.id.as_str().into()),
                    ("error", e.to_string().into()),
                ];
                log::warn("renew: the examples' file is missing", &of);
                None
            }
        };
        // Go goes on without the last file's name when it can't be read.
        let last = models::example_files(db, &m.id, 1).await;
        let last = last.unwrap_or_default().into_iter().next();
        let again = d.kind == TABLE && would_be_honest(db, &self.data, m, &d.id).await?;
        let newer = Newer {
            data: d.clone(),
            old,
            rows,
            home: self.data.clone(),
            plain,
            how,
            last: last.map(|f| (f.sha256, f.file_name)),
            first: src.root.dataset_id == d.id,
            again,
        };
        files::aside(move || newer.check()).await
    }

    /// Stores what the model learns from now: its own examples, or a copy
    /// of its own when another model or run learned from them too, so that
    /// one is untouched. Returns whether it is a copy.
    async fn keep(
        &self,
        db: &AsyncPgDb,
        m: &tables::MlModel,
        src: &Source,
        checked: Checked,
    ) -> Result<(tables::Dataset, bool)> {
        let mut d = checked.data;
        let rows = checked.rows;
        let shared = !d.made_from.is_empty()
            || store::others_use(db, &d.id, m, &src.root.id)
                .await
                .map_err(|e| internal("jobs using dataset", e))?;
        if shared {
            for of in [
                &mut d.driver,
                &mut d.source_query,
                &mut d.made_from,
                &mut d.connection_id,
            ] {
                of.clear();
            }
            d.team_id.clone_from(&m.team_id);
            d.name = copy_name(&m.name);
            self.datasets.insert(db, &mut d, "", Some(rows)).await?;
        } else {
            let turn = turn(&d.id).await?;
            self.datasets.renew(db, &mut d, rows, turn).await?;
        }
        Ok((d, shared))
    }

    /// Only the newest file waits: a run still waiting for an earlier one
    /// gives way. One that has started carries on, and this follows it.
    async fn give_way(&self, db: &AsyncPgDb, m: &tables::MlModel) -> Result<Waiting> {
        let mut out = Waiting::default();
        for j in models::passes_of(db, &m.id).await? {
            if j.status == JobStatus::Queued as i32 {
                let gone = store::cancel_queued(db, &j.id, REPLACED).await;
                if gone.map_err(|e| internal("cancel queued job", e))? {
                    out.replaced = true;
                } else {
                    out.running = true;
                }
            } else if j.status == JobStatus::Running as i32 {
                out.running = true;
            }
        }
        Ok(out)
    }
}

/// How the file's rows join the examples. One sent without saying follows
/// the model's setting, and else replaces them, as a file sent on a
/// schedule usually has every row; a check picks for itself. A number that
/// is no way to join them never gets here: reading the request leaves it
/// out, where Go refuses it.
fn how_of(req: &pb::RenewExamplesRequest, m: &tables::MlModel) -> pb::FileUse {
    if req.r#use != pb::FileUse::Unspecified || req.check_only {
        return req.r#use;
    }
    match pb::FileUse::from_number(m.renew_use) {
        None | Some(pb::FileUse::Unspecified) => pb::FileUse::Replace,
        Some(set) => set,
    }
}

/// A file's base name for the list of files.
fn file_name(name: &str, zip: bool) -> String {
    let path = name.replace('\\', "/");
    let base = path.trim_end_matches('/').rsplit('/').next();
    let mut name: String = base
        .unwrap_or_default()
        .trim()
        .chars()
        .filter(|c| !c.is_ascii_control())
        .collect();
    if name.is_empty() || name == "." {
        name = if zip { "file.zip" } else { "file.csv" }.to_owned();
    }
    let mut end = name.len().min(MAX_FILE_NAME);
    while !name.is_char_boundary(end) {
        end -= 1;
    }
    name.truncate(end);
    name
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn files_are_named() {
        for (name, want) in [
            ("customers.csv", "customers.csv"),
            ("C:\\exports\\may 2026.csv ", "may 2026.csv"),
            ("/a/b/", "b"),
            ("a\tb\u{7f}.csv", "ab.csv"),
            ("", "file.csv"),
            ("/", "file.csv"),
            (" . ", "file.csv"),
        ] {
            assert_eq!(file_name(name, false), want, "{name:?}");
        }
        assert_eq!(file_name("", true), "file.zip");
        assert_eq!(file_name(&"é".repeat(200), false), "é".repeat(127));
    }
}
