// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! The sign-in redirects. The browser leaves at `/auth/sso/{id}/start` and
//! comes back to `/auth/sso/{id}/callback`, which ends like a password
//! sign-in: a session cookie, or the half-way one when the account has
//! two-step verification.
//!
//! Who the provider vouches for becomes an account in one of three ways:
//! the identity was tied to an account before; an account has the email
//! address the provider checked, and the identity is tied to it now; or a
//! rule of the provider's matches their domain or group, and a new account
//! is made in the rule's team. Anyone else is turned away.

use std::rc::Rc;
use std::time::Instant;

use kinetio_http::{Request, Response, StatusCode};
use serde_json::{json, Value};
use stormbreaker::driver::postgres::AsyncPgDb;

use super::store::{link, user_by_identity, Identity};
use super::{matching, token, Claims, Start};
use crate::accounts::service::{normalize_email, Accounts, Newcomer};
use crate::accounts::store as accounts;
use crate::auth::{self, internal, Caller, User};
use crate::gourl;
use crate::limiter::sign_in_limiter;
use crate::log;
use crate::proxies::Proxies;
use crate::settings::service::Settings;
use crate::settings::{Provider, Rule, OIDC};

/// Where the sign-in redirects live.
pub const PATH: &str = "/auth/sso/";

/// Carries one sign-in's state from start to callback.
const COOKIE: &str = "mimir_sso";

/// How long someone has at the provider, in seconds.
const TTL: i64 = 10 * 60;

const TROUBLE: &str = "Something went wrong on the server. Try again.";
const OFF: &str = "That way to sign in isn't on any more.";

/// Answers the redirects.
#[derive(Clone)]
pub struct Redirects {
    settings: Settings,
    accounts: Accounts,
    proxies: Rc<Proxies>,
}

/// Why nobody was signed in.
enum No {
    /// A reason to turn someone away, written for them.
    Refused(String),
    Failed(kakarot::Error),
}

impl From<kakarot::Error> for No {
    fn from(e: kakarot::Error) -> No {
        No::Failed(e)
    }
}

/// What the cookie carries between start and callback: Go's `ssoState`.
#[derive(Default)]
struct State {
    start: Start,
    provider: String,
    next: String,
}

impl State {
    fn to_cookie(&self) -> String {
        let mut v = json!({"s": self.start.state, "n": self.start.nonce, "v": self.start.verifier, "p": self.provider});
        if !self.next.is_empty() {
            v["x"] = Value::from(self.next.as_str());
        }
        token::encode(v.to_string().as_bytes())
    }

    /// Reads it back; one that can't be read is empty, which no callback
    /// matches.
    fn from_cookie(cookie: &str) -> State {
        let bytes = token::decode(cookie).unwrap_or_default();
        let v: Value = serde_json::from_slice(&bytes).unwrap_or_default();
        let text = |k: &str| {
            let v = v.get(k).and_then(Value::as_str);
            v.unwrap_or_default().to_owned()
        };
        State {
            start: Start {
                state: text("s"),
                nonce: text("n"),
                verifier: text("v"),
            },
            provider: text("p"),
            next: text("x"),
        }
    }
}

/// Whether `path` is one of the redirects.
pub fn takes(path: &str) -> bool {
    parts(path).is_some()
}

/// Whether `path` is a provider sending the browser back: a cross-site
/// request by nature.
pub fn is_callback(path: &str) -> bool {
    path.starts_with(PATH) && path.ends_with("/callback")
}

/// A path's provider and which way it goes.
fn parts(path: &str) -> Option<(&str, &str)> {
    let (id, way) = path.strip_prefix(PATH)?.split_once('/')?;
    (!id.is_empty() && matches!(way, "start" | "callback")).then_some((id, way))
}

/// A redirect to `to`, with every byte a browser might read as something
/// else escaped.
fn redirect(to: &str) -> Response {
    let mut safe = String::with_capacity(to.len());
    for b in to.bytes() {
        if (0x21..=0x7e).contains(&b) {
            safe.push(char::from(b));
        } else {
            safe.push_str(&format!("%{b:02X}"));
        }
    }
    Response::text("")
        .status(StatusCode::SEE_OTHER)
        .header("location", safe)
        .header("cache-control", "no-store")
}

/// Sends the browser back to the sign-in page with a sentence to show.
fn fail(why: &str) -> Response {
    redirect(&format!("/sign-in?error={}", gourl::query_escape(why)))
}

fn trouble(what: &str, provider: &str, e: &kakarot::Error) -> Response {
    let cause = e.cause.as_ref().map(ToString::to_string);
    log::error(
        what,
        &[
            ("provider", provider.into()),
            ("error", cause.unwrap_or_else(|| e.message.clone()).into()),
        ],
    );
    fail(TROUBLE)
}

/// A path on this site, never an outside address: Go's `safeNext`.
fn safe_next(next: &str) -> &str {
    let outside = next.starts_with("//") || next.starts_with("/\\");
    if !next.starts_with('/') || outside || next.len() > 2000 {
        return "/";
    }
    next
}

/// The cookie with the state, or with none the one that ends it. Lax, so
/// that it comes back on the provider's redirect; scoped to these addresses
/// and gone once used.
fn state_cookie(value: &str, https: bool) -> String {
    let age = if value.is_empty() { 0 } else { TTL };
    let secure = if https { "; Secure" } else { "" };
    format!("{COOKIE}={value}; Path={PATH}; Max-Age={age}; HttpOnly{secure}; SameSite=Lax")
}

/// The value of `name` in the request's query, or "".
fn asked(req: &Request<'_>, name: &str) -> String {
    let query = gourl::parse_query(req.query().unwrap_or_default());
    let found = query.into_iter().find(|(k, _)| k == name);
    found.map_or_else(String::new, |(_, v)| v)
}

impl Redirects {
    pub fn new(settings: Settings, accounts: Accounts, proxies: Rc<Proxies>) -> Redirects {
        Redirects {
            settings,
            accounts,
            proxies,
        }
    }

    pub async fn serve(&self, req: &Request<'_>) -> Response {
        let from = Caller::of(req, &self.proxies);
        match parts(req.path()) {
            Some((id, "start")) => self.start(req, &from, id).await,
            Some((id, _)) => {
                let answer = self.finish(req, &from, id).await;
                answer.header("set-cookie", state_cookie("", from.https))
            }
            None => Response::text("404 page not found\n").status(StatusCode::NOT_FOUND),
        }
    }

    /// The provider with this id, when it is on; the answer to give when it
    /// isn't.
    async fn provider(&self, id: &str) -> Result<Provider, Response> {
        let all = self.settings.providers().await;
        let all = all.map_err(|e| trouble("sign-in providers", id, &e))?;
        all.into_iter()
            .find(|p| p.id == id && p.enabled)
            .ok_or_else(|| fail(OFF))
    }

    async fn start(&self, req: &Request<'_>, from: &Caller, id: &str) -> Response {
        let p = match self.provider(id).await {
            Ok(p) => p,
            Err(answer) => return answer,
        };
        let Some(start) = Start::new() else {
            return fail(TROUBLE);
        };
        let back = back(req, from, id);
        let to = match self.settings.sso.auth_url(&p, &back, &start).await {
            Ok(to) => to,
            Err(e) => {
                log::warn(
                    "sign-in provider unreachable",
                    &[("provider", id.into()), ("error", e.into())],
                );
                return fail(&format!(
                    "Couldn't reach {}. Try again, or sign in with your password.",
                    p.name
                ));
            }
        };
        let state = State {
            start,
            provider: p.id,
            next: safe_next(&asked(req, "next")).to_owned(),
        };
        redirect(&to).header("set-cookie", state_cookie(&state.to_cookie(), from.https))
    }

    async fn finish(&self, req: &Request<'_>, from: &Caller, id: &str) -> Response {
        let state = State::from_cookie(auth::cookie(req, COOKIE));
        let given = asked(req, "state");
        if state.start.state.is_empty()
            || state.provider != id
            || !crate::start::owner::same_token(&given, &state.start.state)
        {
            return fail("That sign-in took too long or started somewhere else. Try again.");
        }
        let p = match self.provider(id).await {
            Ok(p) => p,
            Err(answer) => return answer,
        };
        let code = asked(req, "code");
        if !asked(req, "error").is_empty() || code.is_empty() {
            return fail(&format!(
                "{} didn't sign you in. Try again, or sign in with your password.",
                p.name
            ));
        }
        let ip_key = format!("ip:{}", from.ip);
        if !sign_in_limiter().wait(&[&ip_key], Instant::now()).is_zero() {
            return fail("Too many attempts. Try again in a few minutes.");
        }
        let back = back(req, from, id);
        let sso = &self.settings.sso;
        let claims = match sso.finish(&p, &back, &code, &state.start).await {
            Ok(claims) => claims,
            Err(e) => {
                sign_in_limiter().fail(&[&ip_key], Instant::now());
                log::warn(
                    "sign-in with provider failed",
                    &[("provider", id.into()), ("error", e.into())],
                );
                return fail(&format!("Couldn't sign you in with {}. Try again; if it keeps happening, an owner should check its settings.", p.name));
            }
        };
        match self.sign_in(from, &p, &claims, &state.next).await {
            Ok(answer) => answer,
            Err(No::Refused(why)) => {
                let detail = format!("with {}: {why}", p.name);
                self.audit(
                    "",
                    &claims.email,
                    "user.signin_failed",
                    &claims.email,
                    &detail,
                )
                .await;
                fail(&why)
            }
            Err(No::Failed(e)) => trouble("sign-in with provider", id, &e),
        }
    }

    /// Starts the session of who the provider vouched for.
    async fn sign_in(
        &self,
        from: &Caller,
        p: &Provider,
        claims: &Claims,
        next: &str,
    ) -> Result<Response, No> {
        let db = self.settings.db().await?;
        let u = self.account(&db, p, claims).await?;
        if u.disabled {
            return Ok(fail("This account is disabled. Ask an admin to enable it."));
        }
        if !from.any_session_token.is_empty() {
            let old = auth::hash_token(&from.any_session_token);
            if let Err(e) = accounts::delete_session(&db, &old).await {
                log::warn("end the old session", &[("error", e.message.into())]);
            }
        }
        // Two-step verification still applies: the provider proves who you
        // are there, the code that this account is in your hands here.
        let pending = u.two_factor;
        let (_, cookie) = self.accounts.start_session(&db, from, &u, pending).await?;
        if pending {
            let next = gourl::query_escape(next);
            let to = format!("/sign-in?next={next}&step=code");
            return Ok(redirect(&to).header("set-cookie", cookie));
        }
        let detail = format!("with {}, {}", p.name, from.whence());
        self.audit(&u.team_id, &u.email, "user.signin", &u.email, &detail)
            .await;
        Ok(redirect(safe_next(next)).header("set-cookie", cookie))
    }

    async fn audit(&self, team: &str, actor: &str, action: &str, target: &str, detail: &str) {
        let recorder = self.accounts.recorder();
        recorder.audit_in(team, actor, action, target, detail).await;
    }

    /// Finds or makes the account for who the provider vouched for: Go's
    /// `ssoAccount`.
    async fn account(&self, db: &AsyncPgDb, p: &Provider, claims: &Claims) -> Result<User, No> {
        let who = Identity {
            issuer: claims.issuer.clone(),
            subject: claims.subject.clone(),
            email: normalize_email(&claims.email),
        };
        if who.issuer.is_empty() || who.subject.is_empty() {
            return Err(internal("sign-in", "provider gave no subject").into());
        }
        if let Some(u) = user_by_identity(db, &who).await? {
            return Ok(u);
        }
        let email = who.email.as_str();
        if email.is_empty() || !(claims.email_verified || (p.kind == OIDC && p.trust_emails)) {
            return Err(No::Refused(format!("{} didn't share an email address it has checked, so there's no telling which account is yours.", p.name)));
        }
        if let Some(u) = accounts::user_by_email(db, email).await? {
            link(db, &u.id, &who).await?;
            self.audit(&u.team_id, &u.email, "user.signin_linked", &p.name, "")
                .await;
            return Ok(u);
        }
        let Some(rule) = matching(p, email, &claims.groups) else {
            return Err(No::Refused(format!(
                "There's no account for {email} on this server. Ask an admin to add you."
            )));
        };
        if accounts::team_name(db, &rule.team_id).await?.is_none() {
            return Err(No::Refused(format!("The team for new people from {} no longer exists. Ask an owner to fix the sign-in settings.", p.name)));
        }
        let u = self.newcomer(db, p, rule, email, &claims.name).await?;
        link(db, &u.id, &who).await?;
        Ok(u)
    }

    async fn newcomer(
        &self,
        db: &AsyncPgDb,
        p: &Provider,
        rule: &Rule,
        email: &str,
        name: &str,
    ) -> Result<User, No> {
        let new = Newcomer {
            email,
            name,
            team: &rule.team_id,
            role: i32::try_from(rule.role).unwrap_or(auth::VIEWER),
            actor: &format!("sign-in with {}", p.name),
        };
        let made = self.accounts.add_newcomer(db, &new).await?;
        made.ok_or_else(|| {
            No::Refused(format!(
                "{} gave an email address this server can't use.",
                p.name
            ))
        })
    }
}

/// Where the provider sends the browser back. Providers only send people to
/// addresses registered with them, so a made-up Host header leads nowhere.
fn back(req: &Request<'_>, from: &Caller, id: &str) -> String {
    let scheme = if from.https { "https" } else { "http" };
    let host = req.header("host").unwrap_or_default();
    format!("{scheme}://{host}{PATH}{id}/callback")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn paths() {
        assert_eq!(parts("/auth/sso/okta/start"), Some(("okta", "start")));
        assert_eq!(parts("/auth/sso/okta/callback"), Some(("okta", "callback")));
        for other in [
            "/auth/sso/",
            "/auth/sso/okta",
            "/auth/sso//start",
            "/auth/sso/a/b/start",
            "/auth/okta/start",
        ] {
            assert_eq!(parts(other), None, "{other}");
        }
        assert!(is_callback("/auth/sso/okta/callback") && !is_callback("/auth/sso/okta/start"));
    }

    #[test]
    fn nobody_is_sent_elsewhere() {
        for outside in [
            "",
            "models",
            "//evil.test",
            "/\\evil.test",
            "https://evil.test",
        ] {
            assert_eq!(safe_next(outside), "/", "{outside}");
        }
        assert_eq!(safe_next("/models?x=1"), "/models?x=1");
        assert_eq!(safe_next(&format!("/{}", "a".repeat(2000))), "/");
        // What a browser would drop from an address is escaped instead.
        let to = redirect(safe_next("/\t/evil.test\r\nx: y"));
        let (_, headers, _) = to.into_parts();
        assert_eq!(headers.get("location"), Some("/%09/evil.test%0D%0Ax:%20y"));
    }

    #[test]
    fn the_state_survives_its_cookie() {
        let state = State {
            start: Start {
                state: "s".into(),
                nonce: "n".into(),
                verifier: "v".into(),
            },
            provider: "okta".into(),
            next: "/models".into(),
        };
        let back = State::from_cookie(&state.to_cookie());
        assert_eq!(
            (back.start, back.provider, back.next),
            (state.start, state.provider, state.next)
        );
        assert!(State::from_cookie("not base64!").start.state.is_empty());
        assert_eq!(
            state_cookie("x", true),
            "mimir_sso=x; Path=/auth/sso/; Max-Age=600; HttpOnly; Secure; SameSite=Lax"
        );
    }
}
