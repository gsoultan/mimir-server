// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! `SettingsService`'s `UpdateLimits` and `GetUsage`, answered as
//! internal/api's limits.go answers them.

use std::rc::Rc;
use std::sync::Arc;

use chrono::Utc;
use kakarot::grpcx;
use kakarot::{Ctx, Endpoint, Result};
use mimir_api::mimir::v1 as pb;

use super::store::{self, Whose};
use super::{month, Limits, Meter, KEY_LIMITS};
use crate::accounts::service::{Recorder, SettingsService};
use crate::auth::{internal, TEAMS_MANAGE, USERS_READ};
use crate::db::Database;
use crate::settings::service::{caller, invalid};
use crate::settings::store as settings;

/// What the calls read and change.
struct Calls {
    db: Database,
    meter: Arc<Meter>,
    record: Recorder,
}

/// Adds `UpdateLimits` and `GetUsage` to `svc`. They read `meter`, so they
/// are for the server that answers the predictions it counts.
pub fn add_calls(
    svc: &grpcx::Service<SettingsService>,
    db: Database,
    meter: Arc<Meter>,
    record: Recorder,
) {
    let calls = Rc::new(Calls { db, meter, record });
    let c = calls.clone();
    svc.unary(
        "UpdateLimits",
        Endpoint::new(async move |ctx: Ctx, req: pb::UpdateLimitsRequest| {
            c.update_limits(ctx, req).await
        }),
    );
    let c = calls;
    svc.unary(
        "GetUsage",
        Endpoint::new(async move |ctx: Ctx, req: pb::GetUsageRequest| c.get_usage(ctx, req).await),
    );
}

impl Calls {
    async fn update_limits(
        &self,
        ctx: Ctx,
        req: pb::UpdateLimitsRequest,
    ) -> Result<pb::UpdateLimitsResponse> {
        let p = caller(&ctx)?;
        let l = req.limits.unwrap_or_default();
        let l = Limits {
            per_minute: i64::from(l.predictions_per_minute),
            per_month: l.predictions_per_month,
            training_at_once: i64::from(l.training_runs_per_person),
        }
        .check()
        .map_err(invalid)?;
        let db = self.db.get().await.map_err(|e| internal("database", e))?;
        settings::set(&db, None, KEY_LIMITS, &l.to_json()).await?;
        drop(db);
        self.meter.changed();
        let detail = format!(
            "{} a minute, {} a month, {} training runs at once",
            l.per_minute, l.per_month, l.training_at_once
        );
        self.record.audit(p, "settings.limits", "", &detail).await;
        Ok(pb::UpdateLimitsResponse {
            limits: Some(limits_proto(l)),
        })
    }

    /// A month's counts: owners see everyone's, admins their team's,
    /// others their own.
    async fn get_usage(&self, ctx: Ctx, req: pb::GetUsageRequest) -> Result<pb::GetUsageResponse> {
        let p = caller(&ctx)?;
        let month = if req.month.is_empty() {
            month(Utc::now())
        } else {
            req.month
        };
        if !is_month(&month) {
            return Err(invalid("Month looks like 2026-10."));
        }
        let db = self.db.get().await.map_err(|e| internal("database", e))?;
        self.meter.flush(&db).await?;
        let whose = if p.can(TEAMS_MANAGE) {
            Whose::Everyone
        } else if p.can(USERS_READ) {
            Whose::Team(p.team())
        } else {
            Whose::Person(&p.user.id)
        };
        let rows = store::list(&db, &month, whose).await?;
        let limit = self.meter.limits(&db).await?.per_month;
        Ok(pb::GetUsageResponse {
            month,
            limit,
            total: rows
                .iter()
                .fold(0i64, |n, r| n.saturating_add(r.usage.predictions)),
            rows: rows.into_iter().map(row_proto).collect(),
        })
    }
}

/// The limits as the API gives them.
pub fn limits_proto(l: Limits) -> pb::Limits {
    pb::Limits {
        predictions_per_minute: i32::try_from(l.per_minute).unwrap_or(i32::MAX),
        predictions_per_month: l.per_month,
        training_runs_per_person: i32::try_from(l.training_at_once).unwrap_or(i32::MAX),
    }
}

fn row_proto(r: store::Row) -> pb::UsageRow {
    pb::UsageRow {
        user_id: r.usage.user_id,
        user_name: r.user_name,
        email: r.email,
        key_name: r.usage.key_name,
        predictions: r.usage.predictions,
    }
}

/// Whether `s` reads as a year and a month, as Go's time.Parse takes
/// "2006-01".
fn is_month(s: &str) -> bool {
    let Some((y, m)) = s.split_once('-') else {
        return false;
    };
    let digits = |s: &str, n: usize| s.len() == n && s.bytes().all(|b| b.is_ascii_digit());
    digits(y, 4) && digits(m, 2) && m.parse().is_ok_and(|m: u8| (1..=12).contains(&m))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn months_people_write() {
        assert!(is_month("2026-10") && is_month("0001-01"));
        for s in [
            "October",
            "2026-13",
            "2026-00",
            "2026-1",
            "26-10",
            "2026-10-01",
            "",
        ] {
            assert!(!is_month(s), "{s}");
        }
    }
}
