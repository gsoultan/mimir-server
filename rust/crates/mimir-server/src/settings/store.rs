// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! The `settings` table as internal/store's `GetSetting` and `SetSetting`
//! keep it: the alert, cloud and sign-in settings sealed with the
//! server's key, bound to `settings.value:<key>`, the rest as they are.

use kakarot::Error;
use mimir_store as tables;
use stormbreaker::aio::{AsyncCrud, AsyncDatabase, AsyncTransaction};
use stormbreaker::driver::postgres::{AsyncPgDb, AsyncPgTx};
use stormbreaker::prelude::*;

use crate::auth::internal;
use crate::secret::SecretBox;

/// Whether the store seals `key`: Go's `secretSetting`.
pub fn sealed(key: &str) -> bool {
    key.starts_with("alerts.") || key.starts_with("cloud.") || key.starts_with("signin.")
}

/// What a sealed setting is bound to: Go's `settingContext`.
pub fn context(key: &str) -> String {
    format!("settings.value:{key}")
}

fn no_key() -> Error {
    internal(
        "settings",
        "no secret key yet: the Go server makes it on its first start",
    )
}

fn open(secrets: Option<&SecretBox>, key: &str, value: String) -> Result<String, Error> {
    if !sealed(key) || value.is_empty() {
        return Ok(value);
    }
    let Some(b) = secrets else {
        // Plaintext from before sealing reads as it is, as in Go.
        if !value.starts_with(crate::secret::PREFIX) {
            return Ok(value);
        }
        return Err(no_key());
    };
    b.open(&value, &context(key))
        .map_err(|e| internal(&format!("open setting {key}"), format!("{e:?}")))
}

fn seal(secrets: Option<&SecretBox>, key: &str, value: &str) -> Result<String, Error> {
    if !sealed(key) {
        return Ok(value.to_owned());
    }
    let b = secrets.ok_or_else(no_key)?;
    b.seal(value, &context(key))
        .map_err(|e| internal(&format!("seal setting {key}"), format!("{e:?}")))
}

/// A setting, or "" when unset: Go's `GetSetting`.
pub async fn get(db: &AsyncPgDb, secrets: Option<&SecretBox>, key: &str) -> Result<String, Error> {
    let row = tables::Setting::query()
        .filter(tables::Setting::KEY.eq(key.to_owned()))
        .first_async(db)
        .await
        .map_err(|e| internal("get setting", e))?;
    open(secrets, key, row.map(|r| r.value).unwrap_or_default())
}

/// Stores a setting: Go's `SetSetting`.
pub async fn set(
    db: &AsyncPgDb,
    secrets: Option<&SecretBox>,
    key: &str,
    value: &str,
) -> Result<(), Error> {
    let value = seal(secrets, key, value)?;
    upsert(db, key, value).await
}

async fn upsert<E>(db: &E, key: &str, value: String) -> Result<(), Error>
where
    E: stormbreaker::aio::AsyncExecutor
        + stormbreaker::shard::Reaches<<tables::Setting as stormbreaker::Model>::Shard>
        + ?Sized,
{
    tables::Setting {
        key: key.to_owned(),
        value,
    }
    .upsert_async(
        db,
        stormbreaker::OnConflict::columns([tables::Setting::KEY.any()]).update_all(),
    )
    .await
    .map_err(|e| internal("set setting", e))?;
    Ok(())
}

/// A setting read to be changed: its row stays locked until [`Locked::set`]
/// or drop, so two changes on this server can't lose one another, as Go's
/// `signInMu` keeps them apart.
pub struct Locked {
    tx: AsyncPgTx,
    key: String,
    pub value: String,
}

pub async fn lock(db: &AsyncPgDb, secrets: Option<&SecretBox>, key: &str) -> Result<Locked, Error> {
    let tx = db.begin().await.map_err(|e| internal("begin", e))?;
    let row = tables::Setting::query()
        .filter(tables::Setting::KEY.eq(key.to_owned()))
        .for_update()
        .first_async(&tx)
        .await
        .map_err(|e| internal("lock setting", e))?;
    let value = open(secrets, key, row.map(|r| r.value).unwrap_or_default())?;
    Ok(Locked {
        tx,
        key: key.to_owned(),
        value,
    })
}

impl Locked {
    /// Stores the new value and lets the row go.
    pub async fn set(self, secrets: Option<&SecretBox>, value: &str) -> Result<(), Error> {
        let sealed = seal(secrets, &self.key, value)?;
        upsert(&self.tx, &self.key, sealed).await?;
        self.tx.commit().await.map_err(|e| internal("commit", e))
    }

    /// Lets the row go unchanged.
    pub async fn release(self) {
        let _ = self.tx.rollback().await;
    }
}

/// How many accounts there are: Go's `CountUsers`.
pub async fn count_users(db: &AsyncPgDb) -> Result<i64, Error> {
    tables::User::query()
        .count_async(db)
        .await
        .map_err(|e| internal("count users", e))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sealed_as_go_seals() {
        assert!(sealed("alerts.email") && sealed("signin.providers") && sealed("cloud.x"));
        assert!(!sealed("retention") && !sealed("company.days_off") && !sealed("security"));
        assert_eq!(context("alerts.email"), "settings.value:alerts.email");
    }
}
