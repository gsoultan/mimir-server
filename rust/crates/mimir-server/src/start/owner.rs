// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! The first owner of a server that has its database but no accounts yet.
//!
//! Until there is one the server would belong to whoever found it first, so
//! making one needs a one-time token that only someone who can read the
//! server's log (or set its environment) knows.

use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Instant;

use kakarot::{Code, Ctx, Error, Result};
use mimir_api::mimir::v1 as pb;

use super::setup::{create_owner, Owner};
use crate::accounts::service::{new_owner, Accounts};
use crate::auth::{caller, failed_precondition, internal, rate_limited};
use crate::limiter::{sign_in_limiter, too_many};
use crate::settings::{store, Retention, KEY_RETENTION};

/// The variable that may set the setup token.
pub const TOKEN_ENV: &str = "MIMIR_SETUP_TOKEN";

/// The shortest setup token it may set.
const LEAST: usize = 16;

/// The letters of a random token: base32.
const LETTERS: &[u8; 32] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZ234567";

/// The token setup asks for: `preset`, or a new random one when there is
/// none. Whether it was preset comes with it: one that was isn't printed.
pub fn setup_token(preset: Option<&str>) -> std::result::Result<(String, bool), String> {
    let preset = preset.unwrap_or_default().trim();
    if preset.is_empty() {
        return random_token().map(|t| (t, false));
    }
    if preset.len() < LEAST {
        return Err(format!(
            "${TOKEN_ENV}: the setup token needs at least {LEAST} characters"
        ));
    }
    Ok((preset.to_owned(), true))
}

fn random_token() -> std::result::Result<String, String> {
    // 26 letters of 5 bits hold more than 128 random bits.
    let mut bytes = [0u8; 26];
    getrandom::fill(&mut bytes).map_err(|e| format!("setup token: {e}"))?;
    Ok(bytes
        .iter()
        .filter_map(|b| LETTERS.get(usize::from(b % 32)))
        .map(|c| char::from(*c))
        .collect())
}

/// Whether `given` is `token`, taking as long whichever letter is wrong.
pub fn same_token(given: &str, token: &str) -> bool {
    let (given, token) = (given.trim().as_bytes(), token.as_bytes());
    given.len() == token.len()
        && given
            .iter()
            .zip(token)
            .fold(0, |diff, (a, b)| diff | (a ^ b))
            == 0
}

/// The token of a server without accounts, shared by its cores; empty once
/// it has its owner.
#[derive(Clone, Default)]
pub struct Opening(Arc<Mutex<String>>);

impl Opening {
    /// Setup open to whoever knows `token`.
    pub fn new(token: String) -> Opening {
        Opening(Arc::new(Mutex::new(token)))
    }

    /// The token, for one caller at a time to make an owner with; `None`
    /// while another does, and once there is one.
    fn take(&self) -> Option<Turn<'_>> {
        let token = std::mem::take(&mut *self.token());
        (!token.is_empty()).then_some(Turn {
            opening: self,
            token,
        })
    }

    fn token(&self) -> MutexGuard<'_, String> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

/// The token while an owner is made with it. Setup is open again when this
/// is dropped, unless there is an owner: a caller who hangs up part way
/// doesn't leave it shut until the server restarts.
struct Turn<'a> {
    opening: &'a Opening,
    token: String,
}

impl Turn<'_> {
    /// There is an owner: setup stays shut.
    fn made(mut self) {
        self.token.clear();
    }
}

impl Drop for Turn<'_> {
    fn drop(&mut self) {
        *self.opening.token() = std::mem::take(&mut self.token);
    }
}

/// Makes the first owner and signs them in. The caller has seen that there
/// are no accounts.
pub async fn make(
    accounts: &Accounts,
    opening: &Opening,
    ctx: &Ctx,
    req: pb::SetupRequest,
) -> Result<pb::SetupResponse> {
    let Some(turn) = opening.take() else {
        return Err(Error::new(
            failed_precondition(),
            "Setup isn't open. Restart the server and use the setup token it prints in its log.",
        ));
    };
    let made = make_with(accounts, &turn.token, ctx, req).await?;
    turn.made();
    Ok(made)
}

async fn make_with(
    accounts: &Accounts,
    token: &str,
    ctx: &Ctx,
    req: pb::SetupRequest,
) -> Result<pb::SetupResponse> {
    let key = format!("ip:{}", caller(ctx).ip);
    let now = Instant::now();
    let wait = sign_in_limiter().wait(&[&key], now);
    if !wait.is_zero() {
        return Err(Error::new(rate_limited(), too_many(wait)));
    }
    if !same_token(&req.setup_token, token) {
        sign_in_limiter().fail(&[&key], now);
        return Err(Error::new(
            Code::FORBIDDEN,
            "That setup token isn't right. The server prints it in its log when it starts with no accounts.",
        ));
    }
    if !(req.database_url.is_empty()
        && req.log_database_url.is_empty()
        && req.secret_key.is_empty())
    {
        return Err(Error::new(
            failed_precondition(),
            "This server already has its database and secret key; set them with its flags or environment instead.",
        ));
    }
    let retention = match &req.retention {
        Some(r) => Some(
            Retention::check(i64::from(r.audit_days), i64::from(r.delivery_days))
                .map_err(|e| Error::new(Code::INVALID, e))?,
        ),
        None => None,
    };
    let (password_hash, email, name) = new_owner(&req.email, &req.name, req.password).await?;
    let owner = Owner {
        email,
        name,
        password_hash,
    };
    let db = accounts.db().await?;
    // Taking the token kept other callers here out; this keeps out one
    // that finished since the caller looked.
    if store::count_users(&db).await? > 0 {
        return Err(Error::new(
            failed_precondition(),
            "This server is already set up. Sign in instead.",
        ));
    }
    if let Some(retention) = retention {
        store::set(&db, None, KEY_RETENTION, &retention.to_json()).await?;
    }
    let user = create_owner(&db, &owner).await?;
    let mut res = pb::SetupResponse {
        user: Some(accounts.user_with_team(&db, &user).await?),
        ..Default::default()
    };
    // The account is there: whatever fails now, they sign in instead.
    if accounts.sign_in_as(ctx, &db, &user, false).await.is_err() {
        let _ = internal("first sign-in", "no session");
        res.sign_in_next = true;
    }
    accounts
        .recorder()
        .audit_in(&user.team_id, &user.email, "server.setup", &user.email, "")
        .await;
    Ok(res)
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
mod tests {
    use std::future::Future as _;
    use std::task::{Context, Waker};

    use super::*;

    #[test]
    fn tokens() {
        let (token, preset) = setup_token(None).unwrap();
        assert!(!preset && token.len() == 26);
        assert!(token.bytes().all(|b| LETTERS.contains(&b)));
        assert_ne!(token, setup_token(Some("  ")).unwrap().0);
        assert_eq!(
            setup_token(Some(" 0123456789abcdef ")).unwrap(),
            ("0123456789abcdef".to_owned(), true)
        );
        assert_eq!(
            setup_token(Some("short")).unwrap_err(),
            "$MIMIR_SETUP_TOKEN: the setup token needs at least 16 characters"
        );
        assert!(same_token(" abc\n", "abc"));
        assert!(!same_token("abd", "abc") && !same_token("", "abc") && !same_token("abcd", "abc"));
    }

    #[test]
    fn one_owner_at_a_time() {
        let open = Opening::new("t".into());
        let turn = open.take().unwrap();
        assert_eq!(turn.token, "t");
        assert!(open.take().is_none());
        turn.made();
        assert!(open.take().is_none() && Opening::default().take().is_none());
    }

    #[test]
    fn a_caller_who_hangs_up_leaves_setup_open() {
        let open = Opening::new("t".into());
        let mut making = Box::pin(async {
            let turn = open.take().unwrap();
            std::future::pending::<()>().await;
            turn.made();
        });
        let mut cx = Context::from_waker(Waker::noop());
        assert!(making.as_mut().poll(&mut cx).is_pending());
        assert!(open.take().is_none(), "its turn");
        drop(making);
        assert_eq!(open.take().unwrap().token, "t");
        assert!(
            open.take().is_some(),
            "given back by whoever didn't make one"
        );
    }
}
