// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! The account calls served here, answered as internal/api's access.go,
//! security.go and teams.go answer them.

use std::rc::Rc;
use std::time::Instant;

use chrono::{DateTime, Utc};
use kakarot::grpcx::{self, Named};
use kakarot::{Code, Ctx, Endpoint, Error, Result};
use mimir_api::google::protobuf::Timestamp;
use mimir_api::mimir::v1 as pb;
use stormbreaker::driver::postgres::AsyncPgDb;

use super::store::{self, NewEvent, NewKey, NewSession, TeamDelete, TeamWrite, UserWrite};
use crate::auth::{self, internal, permissions, Access, Guard, Principal, User};
use crate::db::Database;
use crate::limiter::{sign_in_backoff, sign_in_limiter, too_many};
use crate::password::{self, PasswordError, KEY_PREFIX, MAX_PASSWORD, MIN_PASSWORD};
use crate::secret::SecretBox;
use crate::totp;
use crate::webhooks::service::emit_in;
use crate::webhooks::Json;

/// The name authenticator apps show next to the account.
const ISSUER: &str = "mimir";

/// How long a sign-in lasts, and half of one that waits for its code.
const SESSION_TTL_SECS: i64 = 30 * 24 * 3600;
const PENDING_TTL_SECS: i64 = 10 * 60;

/// The longest name of a thing, in characters.
const MAX_NAME: usize = 100;

kakarot::grpc_service!(pub AuthService = "mimir.v1.AuthService");
kakarot::grpc_service!(pub UserService = "mimir.v1.UserService");
kakarot::grpc_service!(pub ApiKeyService = "mimir.v1.ApiKeyService");
kakarot::grpc_service!(pub AuditService = "mimir.v1.AuditService");
kakarot::grpc_service!(pub TeamService = "mimir.v1.TeamService");
kakarot::grpc_service!(pub SettingsService = "mimir.v1.SettingsService");

/// What the account calls read from.
#[derive(Clone)]
pub struct Accounts {
    db: Database,
    /// The audit log's database: the main one unless the Go server keeps
    /// the log apart.
    log: Database,
    /// What authenticator keys are sealed with; `None` until the Go
    /// server has made its key.
    secrets: Option<SecretBox>,
}

/// Someone new an outside sign-in provider vouched for.
pub(crate) struct Newcomer<'a> {
    pub email: &'a str,
    /// What the provider calls them; may be empty.
    pub name: &'a str,
    pub team: &'a str,
    pub role: i32,
    /// Who the audit log says made the account.
    pub actor: &'a str,
}

/// Writes the audit log, as Go's `audit` and `auditIn` do.
#[derive(Clone)]
pub struct Recorder {
    log: Database,
}

impl Recorder {
    /// Records an event, logging rather than failing: the action already
    /// happened.
    pub async fn audit_in(
        &self,
        team: &str,
        actor: &str,
        action: &str,
        target: &str,
        detail: &str,
    ) {
        let done = match self.log.get().await {
            Ok(log) => {
                store::audit(
                    &log,
                    NewEvent {
                        team,
                        actor,
                        action,
                        target,
                        detail,
                    },
                )
                .await
            }
            Err(e) => Err(internal("log database", e)),
        };
        if let Err(e) = done {
            let fields = [
                ("action", action.into()),
                ("error", format!("{e:?}").into()),
            ];
            crate::log::error("audit failed", &fields);
        }
    }

    /// Records an event in the caller's team.
    pub async fn audit(&self, p: &Principal, action: &str, target: &str, detail: &str) {
        self.audit_in(p.team(), &actor(p), action, target, detail)
            .await;
    }
}

/// The account services, ready for `Routes::add_service`, and the paths
/// of the methods they serve.
pub struct Services {
    pub auth: grpcx::Service<AuthService>,
    pub users: grpcx::Service<UserService>,
    pub api_keys: grpcx::Service<ApiKeyService>,
    pub audit: grpcx::Service<AuditService>,
    pub teams: grpcx::Service<TeamService>,
    /// Only the account setting, the two-step policy, so far.
    pub settings: grpcx::Service<SettingsService>,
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
            .chain(of(&self.settings))
            .collect()
    }
}

impl Accounts {
    pub fn new(db: Database, log: Database, secrets: Option<SecretBox>) -> Accounts {
        Accounts { db, log, secrets }
    }

    pub(crate) async fn db(&self) -> Result<AsyncPgDb> {
        self.db.get().await.map_err(|e| internal("database", e))
    }

    /// The services, each behind `guard`.
    pub fn services(&self, guard: &Guard) -> Services {
        let s = Rc::new(self.clone());

        let auth = grpcx::Service::<AuthService>::new(&[]);
        auth.intercept(guard.interceptor());
        auth.unary("SignIn", endpoint(&s, Accounts::sign_in));
        auth.unary("SignOut", endpoint(&s, Accounts::sign_out));
        auth.unary("WhoAmI", endpoint(&s, Accounts::who_am_i));
        auth.unary("ChangePassword", endpoint(&s, Accounts::change_password));
        auth.unary(
            "VerifySecondFactor",
            endpoint(&s, Accounts::verify_second_factor),
        );
        auth.unary("StartTwoFactor", endpoint(&s, Accounts::start_two_factor));
        auth.unary("EnableTwoFactor", endpoint(&s, Accounts::enable_two_factor));
        auth.unary(
            "DisableTwoFactor",
            endpoint(&s, Accounts::disable_two_factor),
        );
        auth.unary("ListSessions", endpoint(&s, Accounts::list_sessions));
        auth.unary("RevokeSessions", endpoint(&s, Accounts::revoke_sessions));

        let users = grpcx::Service::<UserService>::new(&[]);
        users.intercept(guard.interceptor());
        users.unary("ListUsers", endpoint(&s, Accounts::list_users));
        users.unary("CreateUser", endpoint(&s, Accounts::create_user));
        users.unary("UpdateUser", endpoint(&s, Accounts::update_user));
        users.unary("DeleteUser", endpoint(&s, Accounts::delete_user));

        let api_keys = grpcx::Service::<ApiKeyService>::new(&[]);
        api_keys.intercept(guard.interceptor());
        api_keys.unary("ListApiKeys", endpoint(&s, Accounts::list_api_keys));
        api_keys.unary("CreateApiKey", endpoint(&s, Accounts::create_api_key));
        api_keys.unary("RevokeApiKey", endpoint(&s, Accounts::revoke_api_key));

        let audit = grpcx::Service::<AuditService>::new(&[]);
        audit.intercept(guard.interceptor());
        audit.unary("ListAuditEvents", endpoint(&s, Accounts::list_audit_events));

        let teams = grpcx::Service::<TeamService>::new(&[]);
        teams.intercept(guard.interceptor());
        teams.unary("ListTeams", endpoint(&s, Accounts::list_teams));
        teams.unary("CreateTeam", endpoint(&s, Accounts::create_team));
        teams.unary("UpdateTeam", endpoint(&s, Accounts::update_team));
        teams.unary("DeleteTeam", endpoint(&s, Accounts::delete_team));
        let settings = grpcx::Service::<SettingsService>::new(&[]);
        settings.intercept(guard.interceptor());
        settings.unary("UpdateSecurity", endpoint(&s, Accounts::update_security));

        Services {
            auth,
            users,
            api_keys,
            audit,
            teams,
            settings,
        }
    }

    async fn who_am_i(&self, ctx: Ctx, _req: pb::WhoAmIRequest) -> Result<pb::WhoAmIResponse> {
        let p = caller(&ctx)?;
        let mut user = user_proto(&p.user);
        if p.team_name.get().is_none() {
            let db = self.db().await?;
            let name = store::team_name(&db, &p.user.team_id).await?;
            // Another call may have asked at the same time; either answer
            // will do.
            let _ = p.team_name.set(name);
        }
        if let Some(Some(name)) = p.team_name.get() {
            user.team_name.clone_from(name);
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
            res.must_set_up_two_factor = p.must_enroll;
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
            .iter()
            .map(key_proto)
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
            .map(team_proto)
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

    fn secrets(&self) -> Result<&SecretBox> {
        self.secrets.as_ref().ok_or_else(|| {
            internal(
                "two-step verification",
                "no secret key: start the Go server once to make it",
            )
        })
    }

    /// Records an event, logging rather than failing: the action already
    /// happened. Go's `auditIn`.
    async fn audit_in(&self, team: &str, actor: &str, action: &str, target: &str, detail: &str) {
        self.recorder()
            .audit_in(team, actor, action, target, detail)
            .await;
    }

    /// What writes the audit log, for the services beside this one.
    pub fn recorder(&self) -> Recorder {
        Recorder {
            log: self.log.clone(),
        }
    }

    /// Records an event in the caller's team. Go's `audit`.
    async fn audit(&self, p: &Principal, action: &str, target: &str, detail: &str) {
        self.audit_in(p.team(), &actor(p), action, target, detail)
            .await;
    }

    /// Starts a session for `u` and sets its cookie on the response. A
    /// pending one is the short-lived half of a sign-in that still needs
    /// its second factor.
    pub(crate) async fn sign_in_as(
        &self,
        ctx: &Ctx,
        db: &AsyncPgDb,
        u: &User,
        pending: bool,
    ) -> Result<auth::Session> {
        let from = auth::caller(ctx);
        let (session, cookie) = self.start_session(db, &from, u, pending).await?;
        kakarot::grpcx::add_header(ctx, "set-cookie", &cookie);
        Ok(session)
    }

    /// Starts a session for `u`, who asked `from` there; with the cookie to
    /// set.
    pub(crate) async fn start_session(
        &self,
        db: &AsyncPgDb,
        from: &auth::Caller,
        u: &User,
        pending: bool,
    ) -> Result<(auth::Session, String)> {
        let (token, hash) =
            password::new_token("").ok_or_else(|| internal("session", "no randomness"))?;
        let ttl = if pending {
            PENDING_TTL_SECS
        } else {
            SESSION_TTL_SECS
        };
        let session = store::create_session(
            db,
            NewSession {
                token_hash: &hash,
                user_id: &u.id,
                device: &auth::device(&from.user_agent),
                ip: &from.ip,
                pending,
                expires: Utc::now() + chrono::Duration::seconds(ttl),
            },
        )
        .await?;
        Ok((session, session_cookie(&token, from.https, ttl)))
    }

    /// Makes the account of someone an outside provider vouched for: Go's
    /// `createSSOUser`. `None` when their address can't be an account's.
    pub(crate) async fn add_newcomer(
        &self,
        db: &AsyncPgDb,
        new: &Newcomer<'_>,
    ) -> Result<Option<User>> {
        let Ok((email, _)) = clean_user(new.email, "x") else {
            return Ok(None);
        };
        let name = clean_name("person", new.name).unwrap_or_else(|_| {
            let before = email.split('@').next().unwrap_or_default();
            before.chars().take(MAX_NAME).collect()
        });
        // They sign in through the provider; a password nobody knows keeps
        // the password form shut until an admin sets one.
        let (secret, _) =
            password::new_token("").ok_or_else(|| internal("password", "no randomness"))?;
        let hash = hash_password(secret).await?;
        let access = Access {
            role: new.role,
            all_models: true,
            model_ids: Vec::new(),
        };
        let u = match store::create_user(db, &email, &name, &hash, &access, new.team).await? {
            UserWrite::Done(u) => *u,
            // Signed up twice at once; the other one made it.
            UserWrite::EmailTaken => return store::user_by_email(db, &email).await,
        };
        let detail = describe_access(&u.access);
        self.audit_in(&u.team_id, new.actor, "user.create", &u.email, &detail)
            .await;
        emit_in(db, &u.team_id, "user.created", &made_event(new.actor, &u)).await;
        Ok(Some(u))
    }

    /// The caller's user with their team's name, as Go's `userProto`.
    pub(crate) async fn user_with_team(&self, db: &AsyncPgDb, u: &User) -> Result<pb::User> {
        let mut up = user_proto(u);
        if let Some(name) = store::team_name(db, &u.team_id).await? {
            up.team_name = name;
        }
        Ok(up)
    }

    async fn sign_in(&self, ctx: Ctx, req: pb::SignInRequest) -> Result<pb::SignInResponse> {
        let email = normalize_email(&req.email);
        let from = auth::caller(&ctx);
        // Guessing is slowed per address (a hard budget, so one address
        // can't try many accounts quickly) and per account and address
        // together (a growing delay). Nothing is keyed on the account
        // alone: anyone could then lock its owner out by failing on purpose.
        let ip_key = format!("ip:{}", from.ip);
        let pair_key = format!("signin:{email}|{}", from.ip);
        let now = Instant::now();
        let wait = sign_in_limiter()
            .wait(&[&ip_key], now)
            .max(sign_in_backoff().wait(&pair_key, now));
        if !wait.is_zero() {
            return Err(Error::new(auth::rate_limited(), too_many(wait)));
        }
        let fail = || {
            let now = Instant::now();
            sign_in_limiter().fail(&[&ip_key], now);
            sign_in_backoff().fail(&pair_key, now);
        };
        let db = self.db().await?;
        let Some(u) = store::user_by_email(&db, &email).await? else {
            // Hash anyway so a missing user takes as long as a wrong password.
            password::check(password::DUMMY_HASH.to_owned(), req.password).await;
            fail();
            return Err(bad_sign_in());
        };
        if !password::check(u.password_hash.0.clone(), req.password).await {
            fail();
            self.audit_in(
                &u.team_id,
                &email,
                "user.signin_failed",
                &email,
                &from.whence(),
            )
            .await;
            return Err(bad_sign_in());
        }
        if u.disabled {
            return Err(Error::new(
                Code::FORBIDDEN,
                "This account is disabled. Ask an admin to enable it.",
            ));
        }
        // Only this account's streak from here ends: the address's budget
        // stays, so signing in to an account of one's own can't reset it.
        sign_in_backoff().clear(&pair_key);
        // A stale cookie from before never carries over: the browser always
        // leaves with a token minted for this sign-in.
        if !from.any_session_token.is_empty() {
            if let Err(e) =
                store::delete_session(&db, &auth::hash_token(&from.any_session_token)).await
            {
                eprintln!("mimir-server-rs: end old session: {e:?}");
            }
        }
        if u.two_factor {
            // Half way there: a short-lived cookie only the code step accepts.
            self.sign_in_as(&ctx, &db, &u, true).await?;
            return Ok(pb::SignInResponse {
                user: None,
                second_factor_required: true,
            });
        }
        let session = self.sign_in_as(&ctx, &db, &u, false).await?;
        let mut user = self.user_with_team(&db, &u).await?;
        user.last_sign_in_time = Some(timestamp(session.created));
        self.audit_in(
            &u.team_id,
            &u.email,
            "user.signin",
            &u.email,
            &from.whence(),
        )
        .await;
        Ok(pb::SignInResponse {
            user: Some(user),
            second_factor_required: false,
        })
    }

    async fn sign_out(&self, ctx: Ctx, _req: pb::SignOutRequest) -> Result<pb::SignOutResponse> {
        let from = auth::caller(&ctx);
        if !from.any_session_token.is_empty() {
            let db = self.db().await?;
            store::delete_session(&db, &auth::hash_token(&from.any_session_token)).await?;
        }
        for name in [auth::SESSION_COOKIE, auth::SECURE_SESSION_COOKIE] {
            kakarot::grpcx::add_header(&ctx, "set-cookie", &clear_cookie(name));
        }
        Ok(pb::SignOutResponse {})
    }

    async fn change_password(
        &self,
        ctx: Ctx,
        req: pb::ChangePasswordRequest,
    ) -> Result<pb::ChangePasswordResponse> {
        let p = caller(&ctx)?;
        self.prove_identity(&ctx, p, req.current_password).await?;
        let hash = hash_password(req.new_password).await?;
        let db = self.db().await?;
        store::set_password(&db, &p.user.id, &hash, false).await?;
        // That ended every session, this one too; start a fresh one.
        self.sign_in_as(&ctx, &db, &p.user, false).await?;
        self.audit(p, "user.password_changed", &p.user.email, "")
            .await;
        Ok(pb::ChangePasswordResponse {})
    }

    /// Checks the password for a sensitive change, so a stolen cookie alone
    /// can't make it. Failures count against the sign-in limiter.
    async fn prove_identity(&self, ctx: &Ctx, p: &Principal, password: String) -> Result<()> {
        if p.session.is_none() {
            return Err(api_key_no());
        }
        let from = auth::caller(ctx);
        let (user_key, ip_key) = (format!("user:{}", p.user.id), format!("ip:{}", from.ip));
        let keys = [user_key.as_str(), ip_key.as_str()];
        let wait = sign_in_limiter().wait(&keys, Instant::now());
        if !wait.is_zero() {
            return Err(Error::new(auth::rate_limited(), too_many(wait)));
        }
        if !password::check(p.user.password_hash.0.clone(), password).await {
            sign_in_limiter().fail(&keys, Instant::now());
            return Err(invalid("Your password doesn't match."));
        }
        sign_in_limiter().clear(&keys);
        Ok(())
    }

    /// Checks `code`, a current code from the user's authenticator or one
    /// of their recovery codes, and spends it so it can't be used again.
    /// Whoever gets here knows the password, so the account's own budget
    /// counts as well as the address's, and each failure past a few makes
    /// the next guess wait longer. A wrong or reused code is Unauthenticated.
    /// Returns whether a recovery code was used and how many are left.
    async fn spend_second_factor(
        &self,
        ctx: &Ctx,
        db: &AsyncPgDb,
        u: &User,
        code: &str,
    ) -> Result<(bool, i64)> {
        let from = auth::caller(ctx);
        let streak = format!("2fa:{}", u.id);
        let ip_key = format!("ip:{}", from.ip);
        let keys = [streak.as_str(), ip_key.as_str()];
        let now = Instant::now();
        let wait = sign_in_limiter()
            .wait(&keys, now)
            .max(sign_in_backoff().wait(&streak, now));
        if !wait.is_zero() {
            return Err(Error::new(auth::rate_limited(), too_many(wait)));
        }
        let fail = || {
            let now = Instant::now();
            sign_in_limiter().fail(&keys, now);
            sign_in_backoff().fail(&streak, now);
        };
        let spent = if totp::looks_like_recovery_code(code) {
            let hash = auth::hash_token(&totp::normalize_recovery_code(code));
            let (used, left) = store::use_recovery_code(db, &u.id, &hash).await?;
            if !used {
                fail();
                self.audit_in(
                    &u.team_id,
                    &u.email,
                    "user.code_failed",
                    &u.email,
                    "recovery code",
                )
                .await;
                return Err(Error::new(
                    Code::UNAUTHORIZED,
                    "That recovery code isn't right, or was already used.",
                ));
            }
            (true, left)
        } else {
            let secret = self
                .secrets()?
                .open(&u.totp_secret.0, &totp_context(&u.id))
                .map_err(|e| internal("open totp", e))?;
            match totp::check(&secret, code, Utc::now().timestamp()) {
                Some(step) => {
                    if !store::use_totp_step(db, &u.id, step).await? {
                        return Err(Error::new(
                            Code::UNAUTHORIZED,
                            "That code was already used. Wait for the next one.",
                        ));
                    }
                }
                None => {
                    fail();
                    self.audit_in(&u.team_id, &u.email, "user.code_failed", &u.email, "")
                        .await;
                    return Err(Error::new(
                        Code::UNAUTHORIZED,
                        "That code isn't right. Check the time on your phone and try again.",
                    ));
                }
            }
            (false, 0)
        };
        sign_in_limiter().clear(&keys);
        sign_in_backoff().clear(&streak);
        Ok(spent)
    }

    /// Asks for a current code before a change to two-step verification
    /// itself, when it is on, so a stolen cookie and password can't turn it
    /// off or swap in another authenticator. Call it after `prove_identity`.
    async fn prove_second_factor(
        &self,
        ctx: &Ctx,
        db: &AsyncPgDb,
        u: &User,
        code: &str,
    ) -> Result<()> {
        if !u.two_factor {
            return Ok(());
        }
        if code.trim().is_empty() {
            return Err(invalid(
                "Enter a code from your authenticator app, or a recovery code.",
            ));
        }
        match self.spend_second_factor(ctx, db, u, code).await {
            // The person is signed in: a wrong code is a bad field, not a
            // lost session.
            Err(e) if e.is(Code::UNAUTHORIZED) => Err(invalid(&e.message)),
            other => other.map(|_| ()),
        }
    }

    async fn verify_second_factor(
        &self,
        ctx: Ctx,
        req: pb::VerifySecondFactorRequest,
    ) -> Result<pb::VerifySecondFactorResponse> {
        let Some(p) =
            auth::principal(&ctx).filter(|p| p.session.as_ref().is_some_and(|s| s.pending))
        else {
            return Err(Error::new(
                auth::must_enroll_code(),
                "Sign in with your password first.",
            ));
        };
        let u = &p.user;
        let db = self.db().await?;
        let (recovery, left) = self.spend_second_factor(&ctx, &db, u, &req.code).await?;
        // The pending session is spent; the real one gets a brand-new token.
        let from = auth::caller(&ctx);
        if let Err(e) = store::delete_session(&db, &auth::hash_token(&from.any_session_token)).await
        {
            eprintln!("mimir-server-rs: end pending session: {e:?}");
        }
        let session = self.sign_in_as(&ctx, &db, u, false).await?;
        let mut user = self.user_with_team(&db, u).await?;
        user.last_sign_in_time = Some(timestamp(session.created));
        let note = if recovery { ", recovery code" } else { "" };
        self.audit_in(
            &u.team_id,
            &u.email,
            "user.signin",
            &u.email,
            &format!("{}{note}", from.whence()),
        )
        .await;
        Ok(pb::VerifySecondFactorResponse {
            user: Some(user),
            recovery_codes_left: i32::try_from(left).unwrap_or(i32::MAX),
            used_recovery_code: recovery,
        })
    }

    async fn start_two_factor(
        &self,
        ctx: Ctx,
        req: pb::StartTwoFactorRequest,
    ) -> Result<pb::StartTwoFactorResponse> {
        let p = caller(&ctx)?;
        self.prove_identity(&ctx, p, req.password).await?;
        let db = self.db().await?;
        self.prove_second_factor(&ctx, &db, &p.user, &req.code)
            .await?;
        let secret = totp::new_secret().ok_or_else(|| internal("totp", "no randomness"))?;
        let sealed = self
            .secrets()?
            .seal(&secret, &totp_context(&p.user.id))
            .map_err(|e| internal("seal totp", e))?;
        store::set_pending_totp(&db, &p.user.id, &sealed).await?;
        Ok(pb::StartTwoFactorResponse {
            otpauth_url: totp::otpauth_url(&secret, ISSUER, &p.user.email),
            secret,
        })
    }

    async fn enable_two_factor(
        &self,
        ctx: Ctx,
        req: pb::EnableTwoFactorRequest,
    ) -> Result<pb::EnableTwoFactorResponse> {
        let p = caller(&ctx)?;
        let Some(session) = &p.session else {
            return Err(api_key_no());
        };
        if p.user.totp_pending.0.is_empty() {
            return Err(Error::new(
                auth::must_enroll_code(),
                "Scan the code first, then enter what the app shows.",
            ));
        }
        let pending = self
            .secrets()?
            .open(&p.user.totp_pending.0, &totp_context(&p.user.id))
            .map_err(|e| internal("open totp", e))?;
        let Some(step) = totp::check(&pending, &req.code, Utc::now().timestamp()) else {
            return Err(invalid(
                "That code isn't right. Make sure you scanned the latest code and try the next number the app shows.",
            ));
        };
        let (codes, hashes) = totp::new_recovery_codes()
            .ok_or_else(|| internal("recovery codes", "no randomness"))?;
        let db = self.db().await?;
        store::enable_totp(&db, &p.user.id, &session.id, &hashes).await?;
        if let Err(e) = store::use_totp_step(&db, &p.user.id, step).await {
            eprintln!("mimir-server-rs: totp step: {e:?}");
        }
        self.audit(p, "user.two_factor_on", &p.user.email, "").await;
        Ok(pb::EnableTwoFactorResponse {
            recovery_codes: codes,
        })
    }

    async fn disable_two_factor(
        &self,
        ctx: Ctx,
        req: pb::DisableTwoFactorRequest,
    ) -> Result<pb::DisableTwoFactorResponse> {
        let p = caller(&ctx)?;
        self.prove_identity(&ctx, p, req.password).await?;
        let db = self.db().await?;
        if store::must_enroll(&db, &p.user).await? {
            return Err(Error::new(
                auth::must_enroll_code(),
                "Two-step verification is required for your account on this server.",
            ));
        }
        self.prove_second_factor(&ctx, &db, &p.user, &req.code)
            .await?;
        store::disable_totp(&db, &p.user.id).await?;
        self.audit(p, "user.two_factor_off", &p.user.email, "")
            .await;
        Ok(pb::DisableTwoFactorResponse {})
    }

    async fn revoke_sessions(
        &self,
        ctx: Ctx,
        req: pb::RevokeSessionsRequest,
    ) -> Result<pb::RevokeSessionsResponse> {
        let p = caller(&ctx)?;
        let Some(session) = &p.session else {
            return Err(api_key_no());
        };
        let db = self.db().await?;
        let n = if req.id.is_empty() {
            store::revoke_other_sessions(&db, &p.user.id, &session.id).await?
        } else {
            if req.id == session.id {
                return Err(invalid("Use Sign out for this device."));
            }
            u64::from(valid_id(&req.id) && store::revoke_session(&db, &p.user.id, &req.id).await?)
        };
        self.audit(
            p,
            "user.sessions_revoked",
            &p.user.email,
            &format!("{n} sessions"),
        )
        .await;
        Ok(pb::RevokeSessionsResponse {
            revoked: i32::try_from(n).unwrap_or(i32::MAX),
        })
    }

    async fn create_api_key(
        &self,
        ctx: Ctx,
        req: pb::CreateApiKeyRequest,
    ) -> Result<pb::CreateApiKeyResponse> {
        let p = caller(&ctx)?;
        if p.key.is_some() {
            return Err(Error::new(
                Code::FORBIDDEN,
                "API keys can't make more keys. Sign in on the web.",
            ));
        }
        let name = clean_name("key", &req.name)?;
        let db = self.db().await?;
        let access = clean_access(&db, p, req.access.as_ref(), p.team()).await?;
        let (secret, hash) =
            password::new_token(KEY_PREFIX).ok_or_else(|| internal("api key", "no randomness"))?;
        let prefix: String = secret.chars().take(KEY_PREFIX.len() + 8).collect();
        let k = store::create_api_key(
            &db,
            NewKey {
                user_id: &p.user.id,
                name: &name,
                prefix: &prefix,
                access: &access,
            },
            &hash,
        )
        .await?;
        self.audit(p, "apikey.create", &k.name, &describe_access(&k.access))
            .await;
        Ok(pb::CreateApiKeyResponse {
            api_key: Some(key_proto(&k)),
            secret,
        })
    }

    async fn revoke_api_key(
        &self,
        ctx: Ctx,
        req: pb::RevokeApiKeyRequest,
    ) -> Result<pb::RevokeApiKeyResponse> {
        let p = caller(&ctx)?;
        let gone = valid_id(&req.id) && {
            let db = self.db().await?;
            store::delete_api_key(&db, &p.user.id, &req.id).await?
        };
        if !gone {
            return Err(Error::new(Code::NOT_FOUND, "No such key."));
        }
        self.audit(p, "apikey.revoke", &req.id, "").await;
        Ok(pb::RevokeApiKeyResponse {})
    }
}

impl Accounts {
    /// A user the caller may manage: anyone for owners, their own team's
    /// people for admins. Others read as missing. Go's `getUser`.
    async fn managed_user(&self, db: &AsyncPgDb, p: &Principal, id: &str) -> Result<User> {
        let missing = || Error::new(Code::NOT_FOUND, "No such user.");
        if !valid_id(id) {
            return Err(missing());
        }
        let u = store::user(db, id).await?.ok_or_else(missing)?;
        if u.team_id != p.team() && !p.can(auth::TEAMS_MANAGE) {
            return Err(missing());
        }
        Ok(u)
    }

    /// The team a person should be in: `current` when none is asked for;
    /// any existing team for owners; otherwise only the current one.
    async fn pick_team(
        &self,
        db: &AsyncPgDb,
        p: &Principal,
        asked: &str,
        current: &str,
    ) -> Result<String> {
        if asked.is_empty() || asked == current {
            return Ok(current.to_owned());
        }
        if !p.can(auth::TEAMS_MANAGE) {
            return Err(Error::new(
                Code::FORBIDDEN,
                "Only owners can move people between teams.",
            ));
        }
        if !valid_id(asked) {
            return Err(invalid("Pick a team from the list."));
        }
        if store::team_name(db, asked).await?.is_none() {
            return Err(invalid("That team no longer exists."));
        }
        Ok(asked.to_owned())
    }

    async fn require_another_owner(&self, db: &AsyncPgDb) -> Result<()> {
        if store::count_owners(db).await? <= 1 {
            return Err(invalid(
                "This is the only owner. Make someone else an owner first.",
            ));
        }
        Ok(())
    }

    async fn create_user(
        &self,
        ctx: Ctx,
        req: pb::CreateUserRequest,
    ) -> Result<pb::CreateUserResponse> {
        let p = caller(&ctx)?;
        let (email, name) = clean_user(&req.email, &req.name)?;
        let db = self.db().await?;
        let team = self.pick_team(&db, p, &req.team_id, p.team()).await?;
        let access = clean_access(&db, p, req.access.as_ref(), &team).await?;
        let hash = hash_password(req.password).await?;
        let u = match store::create_user(&db, &email, &name, &hash, &access, &team).await? {
            UserWrite::Done(u) => *u,
            UserWrite::EmailTaken => {
                return Err(Error::new(
                    Code::CONFLICT,
                    "Someone already has that email address.",
                ))
            }
        };
        self.audit(p, "user.create", &u.email, &describe_access(&u.access))
            .await;
        emit_in(&db, &u.team_id, "user.created", &user_event(p, &u)).await;
        Ok(pb::CreateUserResponse {
            user: Some(self.user_with_team(&db, &u).await?),
        })
    }

    async fn delete_user(
        &self,
        ctx: Ctx,
        req: pb::DeleteUserRequest,
    ) -> Result<pb::DeleteUserResponse> {
        let p = caller(&ctx)?;
        let db = self.db().await?;
        let target = self.managed_user(&db, p, &req.id).await?;
        if target.access.role >= auth::ADMIN && !p.can(auth::USERS_ADMIN) {
            return Err(auth::forbidden());
        }
        if target.id == p.user.id {
            return Err(invalid("You can't delete yourself. Ask another owner."));
        }
        if target.access.role == auth::OWNER {
            self.require_another_owner(&db).await?;
        }
        store::delete_user(&db, &target.id).await?;
        self.audit(p, "user.delete", &target.email, "").await;
        emit_in(
            &db,
            &target.team_id,
            "user.deleted",
            &user_event(p, &target),
        )
        .await;
        Ok(pb::DeleteUserResponse {})
    }

    async fn update_user(
        &self,
        ctx: Ctx,
        req: pb::UpdateUserRequest,
    ) -> Result<pb::UpdateUserResponse> {
        let p = caller(&ctx)?;
        let db = self.db().await?;
        let target = self.managed_user(&db, p, &req.id).await?;
        // Admins can't touch admins or owners; only owners can.
        if target.access.role >= auth::ADMIN && !p.can(auth::USERS_ADMIN) {
            return Err(auth::forbidden());
        }
        let name = clean_name("person", &req.name)?;
        let team = self
            .pick_team(&db, p, &req.team_id, &target.team_id)
            .await?;
        let access = clean_access(&db, p, req.access.as_ref(), &team).await?;
        let disabled = req.disabled;
        if target.id == p.user.id && (disabled || access.role < p.access.role) {
            return Err(invalid(
                "You can't disable or demote yourself. Ask another owner.",
            ));
        }
        if target.access.role == auth::OWNER && (access.role != auth::OWNER || disabled) {
            self.require_another_owner(&db).await?;
        }
        if team != target.team_id {
            // Their keys and sign-ins were for the old team; a person moving
            // themselves keeps this browser signed in.
            let keep = match &p.session {
                Some(s) if target.id == p.user.id => s.id.as_str(),
                _ => "",
            };
            store::move_user(&db, &target.id, &team, keep).await?;
            let names = store::team_names(&db).await.unwrap_or_default();
            let name_of = |id: &str| names.get(id).cloned().unwrap_or_default();
            self.audit(
                p,
                "user.move",
                &target.email,
                &format!("{} → {}", name_of(&target.team_id), name_of(&team)),
            )
            .await;
        }
        let mut u = store::update_user(&db, &target.id, &name, &access, disabled)
            .await?
            .ok_or_else(|| internal("update user", "no such user"))?;
        // A smaller role or a disabled account takes effect at once, in
        // every browser the person is signed in on.
        if disabled || access.role < target.access.role {
            store::end_sessions(&db, &u.id).await?;
        }
        if req.reset_two_factor && target.two_factor {
            store::disable_totp(&db, &u.id).await?;
            store::end_sessions(&db, &u.id).await?;
            u.two_factor = false;
            self.audit(p, "user.two_factor_reset", &u.email, "").await;
        }
        if !req.new_password.is_empty() {
            let hash = hash_password(req.new_password).await?;
            // Someone else resetting the password suggests the account was
            // in the wrong hands, so its API keys go too. A routine change
            // of one's own password keeps them.
            let other = u.id != p.user.id;
            store::set_password(&db, &u.id, &hash, other).await?;
            let detail = if other { "API keys revoked" } else { "" };
            self.audit(p, "user.password_reset", &u.email, detail).await;
        }
        let note = if u.disabled { ", disabled" } else { "" };
        self.audit(
            p,
            "user.update",
            &u.email,
            &format!("{}{note}", describe_access(&u.access)),
        )
        .await;
        Ok(pb::UpdateUserResponse {
            user: Some(self.user_with_team(&db, &u).await?),
        })
    }

    /// A team the caller named, or "No such team.". Go's `getTeam`.
    async fn named_team(&self, db: &AsyncPgDb, id: &str) -> Result<store::Team> {
        let missing = || Error::new(Code::NOT_FOUND, "No such team.");
        if !valid_id(id) {
            return Err(missing());
        }
        store::get_team(db, id).await?.ok_or_else(missing)
    }

    async fn create_team(
        &self,
        ctx: Ctx,
        req: pb::CreateTeamRequest,
    ) -> Result<pb::CreateTeamResponse> {
        let p = caller(&ctx)?;
        let name = clean_name("team", &req.name)?;
        let db = self.db().await?;
        let t = match store::create_team(&db, &name).await? {
            TeamWrite::Done(t) => t,
            TeamWrite::NameTaken => return Err(name_taken()),
            TeamWrite::Missing => return Err(internal("create team", "gone at once")),
        };
        self.audit(p, "team.create", &t.name, "").await;
        Ok(pb::CreateTeamResponse {
            team: Some(team_proto(t)),
        })
    }

    async fn update_team(
        &self,
        ctx: Ctx,
        req: pb::UpdateTeamRequest,
    ) -> Result<pb::UpdateTeamResponse> {
        let p = caller(&ctx)?;
        let name = clean_name("team", &req.name)?;
        let db = self.db().await?;
        let old = self.named_team(&db, &req.id).await?;
        let t = match store::rename_team(&db, &old.id, &name).await? {
            TeamWrite::Done(t) => t,
            TeamWrite::NameTaken => return Err(name_taken()),
            TeamWrite::Missing => return Err(Error::new(Code::NOT_FOUND, "No such team.")),
        };
        self.audit(p, "team.rename", &t.name, &format!("was {}", old.name))
            .await;
        Ok(pb::UpdateTeamResponse {
            team: Some(team_proto(t)),
        })
    }

    async fn delete_team(
        &self,
        ctx: Ctx,
        req: pb::DeleteTeamRequest,
    ) -> Result<pb::DeleteTeamResponse> {
        let p = caller(&ctx)?;
        let db = self.db().await?;
        let t = self.named_team(&db, &req.id).await?;
        match store::delete_team(&db, &t.id).await? {
            TeamDelete::Done => {}
            TeamDelete::Missing => return Err(Error::new(Code::NOT_FOUND, "No such team.")),
            TeamDelete::InUse => {
                return Err(Error::new(
                    auth::must_enroll_code(),
                    "This team still has people, models, examples or training runs. Move or delete them first.",
                ))
            }
        }
        self.audit(p, "team.delete", &t.name, "").await;
        Ok(pb::DeleteTeamResponse {})
    }
}

impl Accounts {
    async fn update_security(
        &self,
        ctx: Ctx,
        req: pb::UpdateSecurityRequest,
    ) -> Result<pb::UpdateSecurityResponse> {
        let p = caller(&ctx)?;
        let policy = req
            .security
            .map(|s| s.two_factor as i32)
            .unwrap_or_default();
        let word = match policy {
            1 => "optional",
            2 => "required for admins",
            3 => "required for everyone",
            _ => return Err(invalid("Choose who must use two-step verification.")),
        };
        // Whoever turns the requirement on must already meet it, or they'd
        // lock themselves out of Settings on the next click.
        if policy != 1 && !p.user.two_factor {
            return Err(invalid(
                "Set up two-step verification on your own account first.",
            ));
        }
        let db = self.db().await?;
        store::set_two_factor_policy(&db, policy).await?;
        self.audit(
            p,
            "settings.security",
            "",
            &format!("two-step verification: {word}"),
        )
        .await;
        Ok(pb::UpdateSecurityResponse {
            security: Some(pb::Security {
                two_factor: two_factor_policy(policy),
            }),
        })
    }
}

pub(crate) fn two_factor_policy(n: i32) -> pb::TwoFactorPolicy {
    match n {
        1 => pb::TwoFactorPolicy::Optional,
        2 => pb::TwoFactorPolicy::Admins,
        3 => pb::TwoFactorPolicy::Everyone,
        _ => pb::TwoFactorPolicy::Unspecified,
    }
}

fn name_taken() -> Error {
    Error::new(Code::CONFLICT, "There's already a team with that name.")
}

fn team_proto(t: store::Team) -> pb::Team {
    pb::Team {
        create_time: Some(timestamp(t.created)),
        members: clamp(t.members),
        models: clamp(t.models),
        datasets: clamp(t.datasets),
        id: t.id,
        name: t.name,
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

/// What a `user.created` or `user.deleted` event says.
fn user_event(p: &Principal, u: &User) -> Json {
    made_event(&actor(p), u)
}

fn made_event(actor: &str, u: &User) -> Json {
    Json::map(vec![
        (
            "user",
            Json::map(vec![
                ("id", Json::str(&u.id)),
                ("email", Json::str(&u.email)),
                ("name", Json::str(&u.name)),
            ]),
        ),
        ("actor", Json::str(actor)),
    ])
}

/// Who the audit log names for the caller: Go's `Principal.Actor`.
pub fn actor(p: &Principal) -> String {
    match &p.key {
        Some(k) => format!("key {} ({})", k.name, p.user.email),
        None => p.user.email.clone(),
    }
}

/// Binds a user's authenticator key when sealed; the confirmed and the
/// pending column share it.
fn totp_context(user_id: &str) -> String {
    format!("users.totp:{user_id}")
}

fn invalid(msg: &str) -> Error {
    Error::new(Code::INVALID, msg.to_owned())
}

fn bad_sign_in() -> Error {
    Error::new(Code::UNAUTHORIZED, "Wrong email or password.")
}

fn api_key_no() -> Error {
    Error::new(
        Code::FORBIDDEN,
        "API keys can't change account security. Sign in on the web.",
    )
}

/// Lower case, trimmed: Go's `NormalizeEmail`.
pub fn normalize_email(s: &str) -> String {
    // Letter by letter, as Go's `strings.ToLower` maps them.
    s.trim().chars().flat_map(char::to_lowercase).collect()
}

/// An email address and a person's name, checked as Go's `cleanUser`
/// checks them.
fn clean_user(email: &str, name: &str) -> Result<(String, String)> {
    let email = normalize_email(email);
    if email.len() > 254 || !plain_address(&email) {
        return Err(invalid("That doesn't look like an email address."));
    }
    Ok((email, clean_name("person", name)?))
}

/// Whether `s` is an address that Go's `mail.ParseAddress` reads back as
/// exactly `s`: a dot-atom, `@`, and a dot-atom or an IPv4 literal. A
/// quoted local part, a display name or a comment never reads back the same.
pub fn plain_address(s: &str) -> bool {
    fn atext(c: char) -> bool {
        !matches!(
            c,
            '(' | ')' | '<' | '>' | '[' | ']' | ':' | ';' | '@' | '\\' | ',' | '"'
        ) && (('!'..='~').contains(&c) || !c.is_ascii())
    }
    fn dot_atom(a: &str) -> bool {
        !a.is_empty()
            && !a.starts_with('.')
            && !a.ends_with('.')
            && !a.contains("..")
            && a.chars().all(|c| c == '.' || atext(c))
    }
    let Some((local, domain)) = s.split_once('@') else {
        return false;
    };
    if !dot_atom(local) {
        return false;
    }
    match domain.strip_prefix('[').and_then(|d| d.strip_suffix(']')) {
        Some(lit) => {
            lit.parse::<std::net::Ipv4Addr>().is_ok()
                || lit
                    .parse::<std::net::Ipv6Addr>()
                    .is_ok_and(|a| a.to_ipv4_mapped().is_some())
        }
        None => dot_atom(domain),
    }
}

/// A new password hashed, with the Go server's messages when it can't be.
async fn hash_password(pw: String) -> Result<String> {
    password::hash(pw).await.map_err(|e| match e {
        PasswordError::TooShort => invalid(&format!(
            "Passwords need at least {MIN_PASSWORD} characters."
        )),
        PasswordError::TooLong => invalid(&format!(
            "Passwords can have at most {MAX_PASSWORD} characters."
        )),
        PasswordError::Failed => internal("hash password", "argon2"),
    })
}

/// The first owner's details checked and their password hashed, as (hash,
/// email, name): Go's `NewOwner`.
pub async fn new_owner(
    email: &str,
    name: &str,
    password: String,
) -> Result<(String, String, String)> {
    let (email, name) = clean_user(email, name)?;
    let hash = hash_password(password).await?;
    Ok((hash, email, name))
}

/// The name of a thing, such as "key", by the store's rules: trimmed, 1 to
/// 100 characters.
pub fn clean_name(thing: &str, name: &str) -> Result<String> {
    let n = name.trim();
    if n.is_empty() || n.chars().count() > MAX_NAME {
        return Err(invalid(&format!(
            "Give the {thing} a name of up to {MAX_NAME} characters."
        )));
    }
    Ok(n.to_owned())
}

/// Requested access checked and capped at the caller's own; models must
/// belong to `team`. Go's `cleanAccess`.
async fn clean_access(
    db: &AsyncPgDb,
    p: &Principal,
    a: Option<&pb::Access>,
    team: &str,
) -> Result<Access> {
    let a = a.cloned().unwrap_or_default();
    let role = a.role as i32;
    if !(auth::VIEWER..=auth::OWNER).contains(&role) {
        return Err(invalid("Pick a role: viewer, editor, admin or owner."));
    }
    if role > p.access.role {
        return Err(invalid("You can't give a role higher than your own."));
    }
    if role >= auth::ADMIN && !p.can(auth::USERS_ADMIN) {
        return Err(invalid("Only owners can make admins and owners."));
    }
    let mut out = Access {
        role,
        all_models: a.all_models || role >= auth::ADMIN,
        model_ids: Vec::new(),
    };
    if out.all_models {
        if !p.access.all_models {
            return Err(invalid("You can only share models you can reach yourself."));
        }
        return Ok(out);
    }
    for id in a.model_ids {
        if !valid_id(&id) || out.model_ids.contains(&id) {
            continue;
        }
        match store::model_team(db, &id).await? {
            Some(t) if t == team => {}
            _ => {
                return Err(invalid(
                    "One of the chosen models no longer exists in this team.",
                ))
            }
        }
        if !p.access.allows(&id) {
            return Err(invalid("You can only share models you can reach yourself."));
        }
        out.model_ids.push(id);
    }
    Ok(out)
}

/// "viewer, 2 models" and the like, for the audit log.
fn describe_access(a: &Access) -> String {
    let role = ["", "viewer", "editor", "admin", "owner"]
        .get(usize::try_from(a.role).unwrap_or(0))
        .copied()
        .unwrap_or("");
    if a.all_models {
        return format!("{role}, all models");
    }
    match a.model_ids.len() {
        1 => format!("{role}, 1 model"),
        n => format!("{role}, {n} models"),
    }
}

fn key_proto(k: &auth::ApiKey) -> pb::ApiKey {
    pb::ApiKey {
        id: k.id.clone(),
        name: k.name.clone(),
        prefix: k.prefix.clone(),
        access: Some(access_proto(&k.access)),
        create_time: Some(timestamp(k.created)),
        last_used_time: k.last_used.map(timestamp),
    }
}

/// The sign-in cookie, as Go's `http.Cookie.String` writes it.
fn session_cookie(token: &str, secure: bool, max_age: i64) -> String {
    let name = if secure {
        auth::SECURE_SESSION_COOKIE
    } else {
        auth::SESSION_COOKIE
    };
    let secure = if secure { "; Secure" } else { "" };
    format!("{name}={token}; Path=/; Max-Age={max_age}; HttpOnly{secure}; SameSite=Lax")
}

/// A cookie that removes the sign-in cookie of that name.
fn clear_cookie(name: &str) -> String {
    let secure = if name == auth::SECURE_SESSION_COOKIE {
        "; Secure"
    } else {
        ""
    };
    format!("{name}=; Path=/; Max-Age=0; HttpOnly{secure}; SameSite=Lax")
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
    use super::{plain_address, valid_id};

    #[test]
    fn addresses_as_go_reads_them() {
        // What Go's mail.ParseAddress gives back unchanged, from a Go run.
        for (addr, ok) in [
            ("a@b", true),
            ("a.b@c.d", true),
            (".a@b", false),
            ("a.@b", false),
            ("a..b@c", false),
            ("a@b.", false),
            ("a@.b", false),
            ("\"a\"@b", false),
            ("a b@c", false),
            ("<a@b>", false),
            ("a@b (c)", false),
            ("a@[1.2.3.4]", true),
            ("a@[::ffff:1.2.3.4]", true),
            ("a@[ipv6:::1]", false),
            ("a@[1.2.3]", false),
            ("ü@ß.de", true),
            ("a+b!#$%&'*/=?^_`{|}~-@x", true),
            ("a@b@c", false),
            ("@b", false),
            ("a@", false),
            ("a(b)@c", false),
            ("a@b,c@d", false),
            ("a@b;", false),
            ("g:a@b;", false),
            ("a\\b@c", false),
            ("a@[1.2.3.4", false),
            ("a@b c", false),
        ] {
            assert_eq!(plain_address(addr), ok, "{addr}");
        }
    }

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
