// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! The account calls served here, answered as internal/api's access.go,
//! security.go and teams.go answer them.

use std::rc::Rc;

use chrono::{DateTime, Utc};
use kakarot::grpcx::{self, Named};
use kakarot::{Code, Ctx, Endpoint, Error, Result};
use mimir_api::google::protobuf::Timestamp;
use mimir_api::mimir::v1 as pb;
use stormbreaker::driver::postgres::AsyncPgDb;

use super::store;
use crate::auth::{self, internal, permissions, Access, Guard, Principal, User};
use crate::db::Database;

kakarot::grpc_service!(pub AuthService = "mimir.v1.AuthService");
kakarot::grpc_service!(pub UserService = "mimir.v1.UserService");
kakarot::grpc_service!(pub ApiKeyService = "mimir.v1.ApiKeyService");
kakarot::grpc_service!(pub AuditService = "mimir.v1.AuditService");
kakarot::grpc_service!(pub TeamService = "mimir.v1.TeamService");

/// What the account calls read from.
#[derive(Clone)]
pub struct Accounts {
    db: Database,
    /// The audit log's database: the main one unless the Go server keeps
    /// the log apart.
    log: Database,
}

/// The account services, ready for `Routes::add_service`, and the paths
/// of the methods they serve.
pub struct Services {
    pub auth: grpcx::Service<AuthService>,
    pub users: grpcx::Service<UserService>,
    pub api_keys: grpcx::Service<ApiKeyService>,
    pub audit: grpcx::Service<AuditService>,
    pub teams: grpcx::Service<TeamService>,
}

impl Services {
    /// Every method served, as `/package.Service/Method`.
    pub fn paths(&self) -> Vec<String> {
        fn of<N: Named + 'static>(s: &grpcx::Service<N>) -> impl Iterator<Item = String> + '_ {
            s.methods().into_iter().map(|m| format!("/{}/{m}", N::NAME))
        }
        of(&self.auth)
            .chain(of(&self.users))
            .chain(of(&self.api_keys))
            .chain(of(&self.audit))
            .chain(of(&self.teams))
            .collect()
    }
}

impl Accounts {
    pub fn new(db: Database, log: Database) -> Accounts {
        Accounts { db, log }
    }

    async fn db(&self) -> Result<AsyncPgDb> {
        self.db.get().await.map_err(|e| internal("database", e))
    }

    /// The services, each behind `guard`.
    pub fn services(&self, guard: &Guard) -> Services {
        let s = Rc::new(self.clone());

        let auth = grpcx::Service::<AuthService>::new(&[]);
        auth.intercept(guard.interceptor());
        auth.unary("WhoAmI", endpoint(&s, Accounts::who_am_i));
        auth.unary("ListSessions", endpoint(&s, Accounts::list_sessions));

        let users = grpcx::Service::<UserService>::new(&[]);
        users.intercept(guard.interceptor());
        users.unary("ListUsers", endpoint(&s, Accounts::list_users));

        let api_keys = grpcx::Service::<ApiKeyService>::new(&[]);
        api_keys.intercept(guard.interceptor());
        api_keys.unary("ListApiKeys", endpoint(&s, Accounts::list_api_keys));

        let audit = grpcx::Service::<AuditService>::new(&[]);
        audit.intercept(guard.interceptor());
        audit.unary("ListAuditEvents", endpoint(&s, Accounts::list_audit_events));

        let teams = grpcx::Service::<TeamService>::new(&[]);
        teams.intercept(guard.interceptor());
        teams.unary("ListTeams", endpoint(&s, Accounts::list_teams));

        Services {
            auth,
            users,
            api_keys,
            audit,
            teams,
        }
    }

    async fn who_am_i(&self, ctx: Ctx, _req: pb::WhoAmIRequest) -> Result<pb::WhoAmIResponse> {
        let p = caller(&ctx)?;
        let db = self.db().await?;
        let mut user = user_proto(&p.user);
        if let Some(name) = store::team_name(&db, &p.user.team_id).await? {
            user.team_name = name;
        }
        user.access = Some(access_proto(&p.access));
        let mut res = pb::WhoAmIResponse {
            user: Some(user),
            permissions: permissions(p.access.role)
                .into_iter()
                .map(String::from)
                .collect(),
            ..Default::default()
        };
        if let Some(session) = &p.session {
            res.session_id = session.id.clone();
            if !p.user.two_factor {
                res.must_set_up_two_factor = store::must_enroll(&db, &p.user).await?;
            }
        }
        Ok(res)
    }

    async fn list_sessions(
        &self,
        ctx: Ctx,
        _req: pb::ListSessionsRequest,
    ) -> Result<pb::ListSessionsResponse> {
        let p = caller(&ctx)?;
        let db = self.db().await?;
        let current = p.session.as_ref().map(|s| s.id.as_str());
        let sessions = store::list_sessions(&db, &p.user.id)
            .await?
            .into_iter()
            .map(|se| pb::Session {
                current: current == Some(se.id.as_str()),
                id: se.id,
                device: se.device,
                ip: se.ip,
                create_time: Some(timestamp(se.created)),
                last_seen_time: Some(timestamp(se.last_seen)),
            })
            .collect();
        Ok(pb::ListSessionsResponse { sessions })
    }

    async fn list_users(
        &self,
        ctx: Ctx,
        _req: pb::ListUsersRequest,
    ) -> Result<pb::ListUsersResponse> {
        let p = caller(&ctx)?;
        let db = self.db().await?;
        // Owners see everyone.
        let team = (!p.can(auth::TEAMS_MANAGE)).then(|| p.team());
        let users = store::list_users(&db, team).await?;
        let names = store::team_names(&db).await?;
        Ok(pb::ListUsersResponse {
            users: users
                .iter()
                .map(|u| {
                    let mut up = user_proto(u);
                    up.team_name = names.get(&u.team_id).cloned().unwrap_or_default();
                    up
                })
                .collect(),
        })
    }

    async fn list_api_keys(
        &self,
        ctx: Ctx,
        _req: pb::ListApiKeysRequest,
    ) -> Result<pb::ListApiKeysResponse> {
        let p = caller(&ctx)?;
        let db = self.db().await?;
        let api_keys = store::list_api_keys(&db, &p.user.id)
            .await?
            .into_iter()
            .map(|k| pb::ApiKey {
                access: Some(access_proto(&k.access)),
                create_time: Some(timestamp(k.created)),
                last_used_time: k.last_used.map(timestamp),
                id: k.id,
                name: k.name,
                prefix: k.prefix,
            })
            .collect();
        Ok(pb::ListApiKeysResponse { api_keys })
    }

    async fn list_teams(
        &self,
        _ctx: Ctx,
        _req: pb::ListTeamsRequest,
    ) -> Result<pb::ListTeamsResponse> {
        let db = self.db().await?;
        let teams = store::list_teams(&db)
            .await?
            .into_iter()
            .map(|t| pb::Team {
                create_time: Some(timestamp(t.created)),
                members: clamp(t.members),
                models: clamp(t.models),
                datasets: clamp(t.datasets),
                id: t.id,
                name: t.name,
            })
            .collect();
        Ok(pb::ListTeamsResponse { teams })
    }

    async fn list_audit_events(
        &self,
        ctx: Ctx,
        req: pb::ListAuditEventsRequest,
    ) -> Result<pb::ListAuditEventsResponse> {
        let size = match req.page_size {
            n @ 1..=200 => n as usize,
            _ => 50,
        };
        let before = (!req.page_token.is_empty()).then_some(req.page_token.as_str());
        if before.is_some_and(|id| !valid_id(id)) {
            return Err(Error::new(Code::INVALID, "That page token isn't valid."));
        }
        let p = caller(&ctx)?;
        // Owners see every team's events.
        let team = (!p.can(auth::TEAMS_MANAGE)).then(|| p.team());
        let db = self.db().await?;
        let log = self
            .log
            .get()
            .await
            .map_err(|e| internal("log database", e))?;
        let mut events = store::list_audit_events(&db, &log, team, before, size as u64 + 1).await?;
        let mut res = pb::ListAuditEventsResponse::default();
        if events.len() > size {
            events.truncate(size);
            res.next_page_token = events.last().map(|e| e.id.clone()).unwrap_or_default();
        }
        res.events = events
            .into_iter()
            .map(|e| pb::AuditEvent {
                time: Some(timestamp(e.time)),
                id: e.id,
                actor: e.actor,
                action: e.action,
                target: e.target,
                detail: e.detail,
                team_name: e.team_name,
            })
            .collect();
        Ok(res)
    }
}

/// An endpoint calling `f` on the shared state.
fn endpoint<Req, Resp, F>(s: &Rc<Accounts>, f: F) -> Endpoint<Req, Resp>
where
    Req: 'static,
    Resp: 'static,
    F: AsyncFn(&Accounts, Ctx, Req) -> Result<Resp> + 'static,
{
    let s = s.clone();
    let f = Rc::new(f);
    Endpoint::new(async move |ctx: Ctx, req: Req| f(&s, ctx, req).await)
}

/// The caller the guard let in.
fn caller(ctx: &Ctx) -> Result<&Principal> {
    auth::principal(ctx).ok_or_else(|| Error::new(Code::UNAUTHORIZED, "Sign in to continue."))
}

fn clamp(n: i64) -> i32 {
    i32::try_from(n).unwrap_or(i32::MAX)
}

/// google.protobuf.Timestamp for a time, as Go's timestamppb.New.
pub fn timestamp(t: DateTime<Utc>) -> Timestamp {
    Timestamp {
        seconds: t.timestamp(),
        nanos: i32::try_from(t.timestamp_subsec_nanos()).unwrap_or(0),
    }
}

fn role(r: i32) -> pb::Role {
    match r {
        1 => pb::Role::Viewer,
        2 => pb::Role::Editor,
        3 => pb::Role::Admin,
        4 => pb::Role::Owner,
        _ => pb::Role::Unspecified,
    }
}

fn access_proto(a: &Access) -> pb::Access {
    pb::Access {
        role: role(a.role),
        all_models: a.all_models,
        model_ids: a.model_ids.clone(),
    }
}

fn user_proto(u: &User) -> pb::User {
    pb::User {
        id: u.id.clone(),
        email: u.email.clone(),
        name: u.name.clone(),
        access: Some(access_proto(&u.access)),
        disabled: u.disabled,
        create_time: Some(timestamp(u.created)),
        last_sign_in_time: u.last_sign_in.map(timestamp),
        two_factor: u.two_factor,
        team_id: u.team_id.clone(),
        team_name: String::new(),
    }
}

/// Whether `id` parses as a UUID the way Go's uuid.Parse takes one, with
/// no slashes: 36 characters with dashes, 32 hex digits, `{...}` or
/// `urn:uuid:...`.
pub fn valid_id(id: &str) -> bool {
    fn hex(s: &str) -> bool {
        s.bytes().all(|b| b.is_ascii_hexdigit())
    }
    fn dashed(s: &str) -> bool {
        let b = s.as_bytes();
        s.len() == 36
            && [8, 13, 18, 23].iter().all(|&i| b.get(i) == Some(&b'-'))
            && s.split('-').map(str::len).eq([8, 4, 4, 4, 12])
            && hex(&s.replace('-', ""))
    }
    match id.len() {
        32 => hex(id),
        36 => dashed(id),
        38 => id.starts_with('{') && id.ends_with('}') && dashed(&id[1..37]),
        45 => {
            id.get(..9)
                .is_some_and(|p| p.eq_ignore_ascii_case("urn:uuid:"))
                && dashed(&id[9..])
        }
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::valid_id;

    #[test]
    fn ids_like_go() {
        assert!(valid_id("0190f3c4-8b1e-7c3a-9d2e-1f2a3b4c5d6e"));
        assert!(valid_id("0190f3c48b1e7c3a9d2e1f2a3b4c5d6e"));
        assert!(valid_id("{0190f3c4-8b1e-7c3a-9d2e-1f2a3b4c5d6e}"));
        assert!(valid_id("urn:uuid:0190f3c4-8b1e-7c3a-9d2e-1f2a3b4c5d6e"));
        assert!(!valid_id("0190f3c4-8b1e-7c3a-9d2e-1f2a3b4c5d6"));
        assert!(!valid_id("../etc"));
        assert!(!valid_id(""));
    }
}
