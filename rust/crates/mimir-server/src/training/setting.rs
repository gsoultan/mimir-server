// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! How this console trains, which the owner sets under Settings and every
//! core reads: Go's `Training` in internal/api's settings.go.

use std::sync::{Arc, PoisonError, RwLock};

use mimir_api::mimir::v1 as pb;
use serde::{Deserialize, Serialize};
use stormbreaker::driver::postgres::AsyncPgDb;

use crate::auth::internal;
use crate::secret::SecretBox;
use crate::settings::store;

/// The setting's key.
const KEY: &str = "training";

/// The most workers one run may train on together: Go's
/// `MaxGroupWorkers`.
pub const MAX_GROUP_WORKERS: usize = 16;

/// The setting, as it is stored.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Setting {
    /// Whether this console teaches runs itself when no worker takes them.
    pub train_here: bool,
    /// How many workers a run that asks for no number is split between;
    /// below 2, none is split.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub group_workers: usize,
    /// Whether a run on data with a serious problem is refused.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub stop_on_bad_data: bool,
}

fn is_zero(n: &usize) -> bool {
    *n == 0
}

impl Setting {
    /// As the API gives it. `standalone` says whether this process runs
    /// models itself.
    pub fn proto(self, standalone: bool) -> pb::Training {
        pb::Training {
            train_here: self.train_here,
            can_train_here: standalone,
            group_workers: i32::try_from(self.group_workers).unwrap_or(i32::MAX),
            stop_on_bad_data: self.stop_on_bad_data,
            ..pb::Training::default()
        }
    }

    /// What the audit log says of it.
    pub fn said(self) -> String {
        let mut out = String::from(match self.train_here {
            true => "this console trains runs itself when no worker takes them",
            false => "training runs wait for a worker; this console trains none itself",
        });
        match self.group_workers {
            n if n > 1 => {
                out.push_str(&format!("; a run trains on up to {n} workers together"));
            }
            _ => out.push_str("; each run trains on one worker"),
        }
        if self.stop_on_bad_data {
            out.push_str("; a run doesn't start on data with a serious problem");
        }
        out
    }

    /// The one stored, or `usual` when there is none.
    pub async fn load(
        db: &AsyncPgDb,
        secrets: Option<&SecretBox>,
        usual: Setting,
    ) -> kakarot::Result<Setting> {
        let stored = store::get(db, secrets, KEY).await?;
        if stored.is_empty() {
            return Ok(usual);
        }
        serde_json::from_str(&stored).map_err(|e| internal("read training setting", e))
    }

    pub async fn store(self, db: &AsyncPgDb, secrets: Option<&SecretBox>) -> kakarot::Result<()> {
        let v = serde_json::to_string(&self).map_err(|e| internal("write training setting", e))?;
        store::set(db, secrets, KEY, &v).await
    }
}

/// The setting as every core and the queue see it. Clones are the same.
#[derive(Clone, Debug, Default)]
pub struct Kept(Arc<RwLock<Setting>>);

impl Kept {
    pub fn new(s: Setting) -> Kept {
        Kept(Arc::new(RwLock::new(s)))
    }

    pub fn now(&self) -> Setting {
        *self.0.read().unwrap_or_else(PoisonError::into_inner)
    }

    pub fn set(&self, s: Setting) {
        *self.0.write().unwrap_or_else(PoisonError::into_inner) = s;
    }
}
