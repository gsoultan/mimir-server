// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! The settings page, whose training part this process keeps in memory:
//! Go's `GetSettings` and `UpdateTraining`.

use std::rc::Rc;

use kakarot::{grpcx, Ctx, Result};
use mimir_api::mimir::v1 as pb;

use super::setting::{Setting, MAX_GROUP_WORKERS};
use crate::accounts::service::{two_factor_policy, SettingsService};
use crate::accounts::store::policy;
use crate::app::Shared;
use crate::models::service::{caller, invalid};
use crate::scorings::models::endpoint;
use crate::settings::service::{email_proto, retention_proto, telegram_proto, Settings};
use crate::usage::service::limits_proto;
use crate::{alerts, usage};

struct Calls {
    settings: Settings,
    shared: Shared,
}

/// Adds the calls to `svc`, for the server whose queue reads the setting.
pub fn add_calls(svc: &grpcx::Service<SettingsService>, settings: Settings, shared: Shared) {
    let s = Rc::new(Calls { settings, shared });
    svc.unary("GetSettings", endpoint(&s, Calls::get_settings));
    svc.unary("UpdateTraining", endpoint(&s, Calls::update_training));
}

impl Calls {
    fn training(&self) -> pb::Training {
        let teacher = &self.shared.teacher;
        teacher.setting().now().proto(teacher.standalone())
    }

    async fn get_settings(
        &self,
        ctx: Ctx,
        _req: pb::GetSettingsRequest,
    ) -> Result<pb::GetSettingsResponse> {
        caller(&ctx)?;
        let db = self.settings.db().await?;
        let (email, telegram) = alerts::load(&db, self.shared.secrets.as_ref()).await?;
        let retention = self.settings.load_retention(&db).await?;
        let who = policy(&db).await?;
        let limits = usage::load(&db).await?;
        Ok(pb::GetSettingsResponse {
            email: Some(email_proto(&email)),
            telegram: Some(telegram_proto(&telegram)),
            retention: Some(retention_proto(retention)),
            security: Some(pb::Security {
                two_factor: two_factor_policy(who),
            }),
            limits: Some(limits_proto(limits)),
            training: Some(self.training()),
            ..pb::GetSettingsResponse::default()
        })
    }

    async fn update_training(
        &self,
        ctx: Ctx,
        req: pb::UpdateTrainingRequest,
    ) -> Result<pb::UpdateTrainingResponse> {
        let p = caller(&ctx)?;
        let kept = self.shared.teacher.setting();
        let now = kept.now();
        let group_workers = match req.group_workers {
            None => now.group_workers,
            Some(n) => usize::try_from(n)
                .ok()
                .filter(|n| *n <= MAX_GROUP_WORKERS)
                .ok_or_else(|| {
                    invalid(&format!(
                        "A run can train on 1 to {MAX_GROUP_WORKERS} workers together."
                    ))
                })?,
        };
        let new = Setting {
            train_here: req.train_here,
            group_workers,
            stop_on_bad_data: req.stop_on_bad_data.unwrap_or(now.stop_on_bad_data),
        };
        let db = self.settings.db().await?;
        new.store(&db, self.shared.secrets.as_ref()).await?;
        kept.set(new);
        self.settings
            .record
            .audit(p, "settings.training", "", &new.said())
            .await;
        self.shared.machines.kick();
        Ok(pb::UpdateTrainingResponse {
            training: Some(self.training()),
        })
    }
}
