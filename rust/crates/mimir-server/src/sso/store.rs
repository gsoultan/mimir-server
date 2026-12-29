// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! Which account an outside identity is tied to: internal/store's
//! identities.go.

use kakarot::Error;
use mimir_store as tables;
use stormbreaker::aio::AsyncCrud;
use stormbreaker::driver::postgres::AsyncPgDb;
use stormbreaker::prelude::*;

use crate::accounts::store::{new_id, user};
use crate::auth::{internal, User};

/// A person at an outside provider: its issuer and its own id for them.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Identity {
    pub issuer: String,
    pub subject: String,
    pub email: String,
}

fn now() -> chrono::DateTime<chrono::Utc> {
    crate::start::database::now()
}

/// The account an identity is tied to. Notes the sign-in and the address
/// the provider gave this time.
pub async fn user_by_identity(db: &AsyncPgDb, id: &Identity) -> Result<Option<User>, Error> {
    let failed = |e| internal("sign-in identity", e);
    let row = tables::SignInIdentity::query()
        .filter(tables::SignInIdentity::ISSUER.eq(id.issuer.clone()))
        .filter(tables::SignInIdentity::SUBJECT.eq(id.subject.clone()))
        .first_async(db)
        .await
        .map_err(failed)?;
    let Some(row) = row else {
        return Ok(None);
    };
    tables::SignInIdentity::query()
        .filter(tables::SignInIdentity::ID.eq(row.id))
        .update_async(
            db,
            vec![
                tables::SignInIdentity::EMAIL.set(id.email.clone()),
                tables::SignInIdentity::LAST_SIGN_IN.set(now()),
            ],
        )
        .await
        .map_err(failed)?;
    user(db, &row.user_id).await
}

/// Ties an identity to an account. One tied already, by the same sign-in
/// made twice at once, stays as it is.
pub async fn link(db: &AsyncPgDb, user_id: &str, id: &Identity) -> Result<(), Error> {
    let t = now();
    let made = tables::SignInIdentity {
        id: new_id(),
        create_time: t,
        user_id: user_id.to_owned(),
        issuer: id.issuer.clone(),
        subject: id.subject.clone(),
        email: id.email.clone(),
        last_sign_in: t,
    }
    .insert_async(db)
    .await;
    match made {
        Ok(_) | Err(stormbreaker::Error::Constraint { .. }) => Ok(()),
        Err(e) => Err(internal("link sign-in identity", e)),
    }
}
