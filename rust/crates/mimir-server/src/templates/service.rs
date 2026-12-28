// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! `TemplateService`, answered as internal/api's templates.go and
//! usertemplates.go answer it. `DraftTemplate` is in draft.rs, and the
//! example data `GetTemplateExample` hands out is made in example.rs.

use std::collections::HashMap;
use std::rc::Rc;

use kakarot::grpcx::{self, Named};
use kakarot::{Code, Ctx, Endpoint, Error, Result};
use mimir_api::mimir::v1 as pb;
use stormbreaker::driver::postgres::AsyncPgDb;

use super::example;
use super::store::{self, UserTemplate, Write};
use super::{key, Column, Template, GROUP, NUMBER, TABLE, TEAM_CATEGORY, TEXT, YES_NO};
use crate::accounts::service::{timestamp, valid_id, Recorder};
use crate::accounts::store as accounts;
use crate::auth::{self, internal, Guard, Principal};
use crate::db::Database;
use crate::front::pass_to_go;
use crate::text::go_quote;

kakarot::grpc_service!(pub TemplateService = "mimir.v1.TemplateService");

const MAX_COLUMNS: usize = 100;
const MAX_TIPS: usize = 10;
/// Characters of a question, meaning or source.
const MAX_TEXT: usize = 300;
const MAX_TIP: usize = 500;
const MAX_EXAMPLE: usize = 100;
const MAX_ROWS: i64 = 10_000_000;

/// What the template calls read from.
#[derive(Clone)]
pub struct Templates {
    db: Database,
    record: Recorder,
}

impl Templates {
    pub fn new(db: Database, record: Recorder) -> Templates {
        Templates { db, record }
    }

    pub(super) async fn db(&self) -> Result<AsyncPgDb> {
        self.db.get().await.map_err(|e| internal("database", e))
    }

    /// The service, behind `guard`.
    pub fn service(&self, guard: &Guard) -> grpcx::Service<TemplateService> {
        let s = Rc::new(self.clone());
        let svc = grpcx::Service::<TemplateService>::new(&[]);
        svc.intercept(guard.interceptor());
        svc.unary("ListTemplates", endpoint(&s, Templates::list_templates));
        svc.unary("CreateTemplate", endpoint(&s, Templates::create_template));
        svc.unary("UpdateTemplate", endpoint(&s, Templates::update_template));
        svc.unary("DeleteTemplate", endpoint(&s, Templates::delete_template));
        svc.unary("DraftTemplate", endpoint(&s, Templates::draft_template));
        svc.unary(
            "GetTemplateExample",
            endpoint(&s, Templates::get_template_example),
        );
        svc
    }

    /// One of the team's templates the caller may see, or "No such
    /// template.". Go's `userTemplate`.
    async fn seen(&self, db: &AsyncPgDb, p: &Principal, id: &str) -> Result<UserTemplate> {
        let missing = || Error::new(Code::NOT_FOUND, "No such template.");
        if !valid_id(id) {
            return Err(missing());
        }
        match store::get(db, id).await? {
            Some(u) if u.team_id == p.team() && (!u.private || u.created_by == p.user.id) => Ok(u),
            _ => Err(missing()),
        }
    }

    /// A template the caller may change. Go's `editableTemplate`.
    async fn editable(&self, db: &AsyncPgDb, p: &Principal, id: &str) -> Result<UserTemplate> {
        if super::get(id).is_some() {
            return Err(Error::new(
                Code::FORBIDDEN,
                "Templates that come with mimir can't be changed. Make a copy instead.",
            ));
        }
        let u = self.seen(db, p, id).await?;
        if !can_edit(p, &u) {
            return Err(Error::new(
                Code::FORBIDDEN,
                "Only the person who made this template, or an admin, can change it.",
            ));
        }
        Ok(u)
    }

    async fn list_templates(
        &self,
        ctx: Ctx,
        _req: pb::ListTemplatesRequest,
    ) -> Result<pb::ListTemplatesResponse> {
        let p = caller(&ctx)?;
        let db = self.db().await?;
        let mut templates = Vec::new();
        let ours = store::list(&db, p.team(), &p.user.id).await?;
        if !ours.is_empty() {
            let names: HashMap<String, String> = accounts::list_users(&db, Some(p.team()))
                .await
                .map(|us| us.into_iter().map(|u| (u.id, u.name)).collect())
                .unwrap_or_default();
            for u in &ours {
                let maker = names.get(&u.created_by).map(String::as_str).unwrap_or("");
                templates.push(team_proto(p, u, &read(u), maker));
            }
        }
        let (cats, tpls) = super::all();
        templates.extend(tpls.iter().map(template_proto));
        Ok(pb::ListTemplatesResponse {
            categories: cats
                .iter()
                .map(|c| pb::TemplateCategory {
                    id: c.id.clone(),
                    label: c.label.clone(),
                    blurb: c.blurb.clone(),
                    icon: c.icon.clone(),
                })
                .collect(),
            templates,
        })
    }

    /// A catalog template's made-up example data. Go's
    /// `GetTemplateExample`, with its `template` lookup.
    async fn get_template_example(
        &self,
        ctx: Ctx,
        req: pb::GetTemplateExampleRequest,
    ) -> Result<pb::GetTemplateExampleResponse> {
        let p = caller(&ctx)?;
        let id = req.template_id;
        if id.is_empty() {
            return Err(invalid("Pick a template."));
        }
        if let Some(t) = super::get(&id) {
            if !example::made_here(t) {
                return Err(pass_to_go(
                    &ctx,
                    "Examples are made by the Go server on this machine.",
                ));
            }
            let ex = example::example(t);
            return Ok(pb::GetTemplateExampleResponse {
                file_name: ex.file_name,
                content_type: ex.content_type.to_owned(),
                data: ex.data,
            });
        }
        // A team's template the caller sees has no example; any other id
        // (or a database that fails) names no template, as in Go.
        if valid_id(&id) {
            if let Ok(db) = self.db().await {
                if self.seen(&db, p, &id).await.is_ok() {
                    return Err(invalid(
                        "Templates your team makes don't come with example data.",
                    ));
                }
            }
        }
        Err(Error::new(
            Code::INVALID,
            format!("There's no template called {}.", go_quote(&id)),
        ))
    }

    async fn create_template(
        &self,
        ctx: Ctx,
        req: pb::CreateTemplateRequest,
    ) -> Result<pb::CreateTemplateResponse> {
        let p = caller(&ctx)?;
        let (mut t, private) = from_input(req.template.as_ref())?;
        let db = self.db().await?;
        let u =
            match store::create(&db, p.team(), &t.name, t.to_json(), private, &p.user.id).await? {
                Write::Done(u) => *u,
                Write::NameTaken => return Err(name_taken(&t.name)),
                Write::Missing => return Err(internal("create template", "gone at once")),
            };
        self.record.audit(p, "template.create", &u.name, "").await;
        t.id = u.id.clone();
        t.category = TEAM_CATEGORY.to_owned();
        Ok(pb::CreateTemplateResponse {
            template: Some(team_proto(p, &u, &t, &p.user.name)),
        })
    }

    async fn update_template(
        &self,
        ctx: Ctx,
        req: pb::UpdateTemplateRequest,
    ) -> Result<pb::UpdateTemplateResponse> {
        let p = caller(&ctx)?;
        let db = self.db().await?;
        let cur = self.editable(&db, p, &req.id).await?;
        let (mut t, private) = from_input(req.template.as_ref())?;
        let u = match store::update(&db, &cur.id, &t.name, t.to_json(), private).await? {
            Write::Done(u) => *u,
            Write::NameTaken => return Err(name_taken(&t.name)),
            Write::Missing => return Err(internal("update template", "gone")),
        };
        self.record.audit(p, "template.update", &u.name, "").await;
        let maker = accounts::user(&db, &u.created_by)
            .await
            .ok()
            .flatten()
            .map(|x| x.name)
            .unwrap_or_default();
        t.id = u.id.clone();
        t.category = TEAM_CATEGORY.to_owned();
        Ok(pb::UpdateTemplateResponse {
            template: Some(team_proto(p, &u, &t, &maker)),
        })
    }

    async fn delete_template(
        &self,
        ctx: Ctx,
        req: pb::DeleteTemplateRequest,
    ) -> Result<pb::DeleteTemplateResponse> {
        let p = caller(&ctx)?;
        let db = self.db().await?;
        let u = self.editable(&db, p, &req.id).await?;
        store::delete(&db, &u.id).await?;
        self.record.audit(p, "template.delete", &u.name, "").await;
        Ok(pb::DeleteTemplateResponse {})
    }
}

/// A team's template as the list shows it. Go's `teamTemplate.template`.
fn read(u: &UserTemplate) -> Template {
    let mut t = Template::from_json(&u.body);
    t.id = u.id.clone();
    t.name = u.name.clone();
    t.category = TEAM_CATEGORY.to_owned();
    t
}

/// Whether `p` may change or delete `u`. Go's `canEdit`.
fn can_edit(p: &Principal, u: &UserTemplate) -> bool {
    p.can(auth::MODELS_WRITE) && (u.created_by == p.user.id || p.can(auth::USERS_WRITE))
}

fn name_taken(name: &str) -> Error {
    Error::new(
        Code::CONFLICT,
        format!(
            "Your team already has a template called {}. Pick another name.",
            go_quote(name)
        ),
    )
}

/// A template checked and filled in from what a person wrote, and whether
/// it is private. Go's `templateFromInput`.
pub fn from_input(input: Option<&pb::TemplateInput>) -> Result<(Template, bool)> {
    let Some(input) = input else {
        return Err(invalid("Fill in the template."));
    };
    let text = |v: &str, what: &str, need: bool, max: usize| -> Result<String> {
        let v = v.trim();
        if need && v.is_empty() {
            return Err(invalid(&format!("Write {what}.")));
        }
        if v.chars().count() > max {
            return Err(invalid(&format!("Keep {what} under {max} characters.")));
        }
        Ok(v.to_owned())
    };
    let mut t = Template {
        name: text(&input.name, "a name", true, 100)?,
        question: text(&input.question, "what the template answers", true, MAX_TEXT)?,
        row_means: text(&input.row_means, "what one row is", false, MAX_TEXT)?,
        source: text(&input.source, "where the data comes from", false, MAX_TEXT)?,
        kind: input.kind.clone(),
        ..Template::default()
    };
    t.source_short = t.source.clone();
    let answer_kind = match t.kind.as_str() {
        YES_NO => "yesno",
        GROUP => "category",
        NUMBER => "number",
        _ => {
            return Err(invalid(
                "Pick what the answer is: yes or no, a group, or a number.",
            ))
        }
    };
    let cols = &input.columns;
    if cols.len() < 2 {
        return Err(invalid(
            "Add at least two columns: one the model reads and the answer.",
        ));
    }
    if cols.len() > MAX_COLUMNS {
        return Err(invalid(&format!(
            "At most {MAX_COLUMNS} columns fit in a template."
        )));
    }
    let mut seen = std::collections::HashSet::new();
    t.data = TABLE.to_owned();
    for (i, c) in cols.iter().enumerate() {
        let last = i == cols.len() - 1;
        let name = c.name.trim();
        if name.is_empty() {
            return Err(invalid(&format!("Column {} needs a name.", i + 1)));
        }
        if name.chars().count() > 100 {
            return Err(invalid(&format!(
                "Keep the name of column {} under 100 characters.",
                i + 1
            )));
        }
        let k = key(name);
        if k.is_empty() {
            return Err(invalid(&format!(
                "Column {} needs a letter or digit in its name.",
                go_quote(name)
            )));
        }
        if !seen.insert(k) {
            return Err(invalid(&format!(
                "Two columns are called {}. Give each column its own name.",
                go_quote(name)
            )));
        }
        let kind = if last {
            answer_kind
        } else {
            match c.kind.as_str() {
                k @ ("number" | "category" | "yesno" | "text") => k,
                _ => {
                    return Err(invalid(&format!(
                        "Pick the kind of value for column {}.",
                        go_quote(name)
                    )))
                }
            }
        };
        if kind == "text" {
            t.data = TEXT.to_owned();
        }
        let meaning = text(&c.meaning, &format!("what {name} means"), false, MAX_TEXT)?;
        let mut examples = Vec::new();
        for e in &c.examples {
            let e = e.trim();
            if !e.is_empty() && examples.len() < 5 {
                if e.chars().count() > MAX_EXAMPLE {
                    return Err(invalid(&format!(
                        "Keep the example for {} under {MAX_EXAMPLE} characters.",
                        go_quote(name)
                    )));
                }
                examples.push(e.to_owned());
            }
        }
        t.columns.push(Column {
            name: name.to_owned(),
            kind: kind.to_owned(),
            meaning,
            examples,
            optional: c.optional && !last,
        });
    }
    if let Some(answer) = t.columns.last() {
        t.predicts = if answer.meaning.is_empty() {
            answer.name.clone()
        } else {
            answer.meaning.clone()
        };
    }
    t.rows_min = if input.rows_min == 0 {
        500
    } else {
        input.rows_min
    };
    if t.rows_min < 10 || t.rows_min > MAX_ROWS {
        return Err(invalid(&format!(
            "Rows to start should be between 10 and {MAX_ROWS}."
        )));
    }
    t.rows_good = t.rows_min * 5;
    t.rows_great = t.rows_min * 20;
    for tip in &input.tips {
        let tip = tip.trim();
        if tip.is_empty() {
            continue;
        }
        if tip.chars().count() > MAX_TIP {
            return Err(invalid(&format!(
                "Keep each tip under {MAX_TIP} characters."
            )));
        }
        if t.tips.len() == MAX_TIPS {
            return Err(invalid(&format!(
                "At most {MAX_TIPS} tips fit in a template."
            )));
        }
        t.tips.push(tip.to_owned());
    }
    Ok((t, input.private))
}

/// The catalog's view of a template. Go's `templateProto`.
pub fn template_proto(t: &Template) -> pb::Template {
    pb::Template {
        id: t.id.clone(),
        category: t.category.clone(),
        kind: t.kind.clone(),
        data: t.data.clone(),
        name: t.name.clone(),
        question: t.question.clone(),
        predicts: t.predicts.clone(),
        row_means: t.row_means.clone(),
        source: t.source.clone(),
        source_short: t.source_short.clone(),
        rows_min: t.rows_min,
        rows_good: t.rows_good,
        rows_great: t.rows_great,
        balance: t.balance.clone(),
        table: t.table.clone(),
        tips: t.tips.clone(),
        columns: t
            .columns
            .iter()
            .map(|c| pb::TemplateColumn {
                name: c.name.clone(),
                kind: c.kind.clone(),
                meaning: c.meaning.clone(),
                examples: c.examples.clone(),
                optional: c.optional,
            })
            .collect(),
        folders: t
            .folders
            .iter()
            .map(|f| pb::TemplateFolder {
                name: f.name.clone(),
                meaning: f.meaning.clone(),
                count: f.count,
            })
            .collect(),
        architecture: t.architecture().to_owned(),
        query: t.query(),
        also: t.also.clone(),
        ..Default::default()
    }
}

/// A team's template with who made it. Go's `teamTemplateProto`.
fn team_proto(p: &Principal, u: &UserTemplate, t: &Template, maker: &str) -> pb::Template {
    pb::Template {
        team: true,
        private: u.private,
        mine: u.created_by == p.user.id,
        can_edit: can_edit(p, u),
        made_by: maker.to_owned(),
        create_time: Some(timestamp(u.created)),
        ..template_proto(t)
    }
}

/// The paths of the methods served, for the front.
pub fn paths(svc: &grpcx::Service<TemplateService>) -> Vec<String> {
    svc.methods()
        .into_iter()
        .map(|m| format!("/{}/{m}", TemplateService::NAME))
        .collect()
}

/// The methods served here for some requests only (see
/// [`crate::front::Front::partly`]): none on amd64; elsewhere the Go
/// server makes the examples (see [`example::made_here`]).
pub fn partly() -> Vec<String> {
    if cfg!(target_arch = "x86_64") {
        return Vec::new();
    }
    vec![format!("/{}/GetTemplateExample", TemplateService::NAME)]
}

/// An endpoint calling `f` on the shared state.
fn endpoint<Req, Resp, F>(s: &Rc<Templates>, f: F) -> Endpoint<Req, Resp>
where
    Req: 'static,
    Resp: 'static,
    F: AsyncFn(&Templates, Ctx, Req) -> Result<Resp> + 'static,
{
    let s = s.clone();
    let f = Rc::new(f);
    Endpoint::new(async move |ctx: Ctx, req: Req| f(&s, ctx, req).await)
}

fn caller(ctx: &Ctx) -> Result<&Principal> {
    auth::principal(ctx).ok_or_else(|| Error::new(Code::UNAUTHORIZED, "Sign in to continue."))
}

fn invalid(msg: &str) -> Error {
    Error::new(Code::INVALID, msg.to_owned())
}
