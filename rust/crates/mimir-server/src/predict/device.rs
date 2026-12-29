// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! `GetDeviceModel`: a model someone allowed to run on devices, for a browser
//! to answer with.

use std::sync::LazyLock;
use std::time::Duration;

use kakarot::grpcx;
use kakarot::{Code, Ctx, Error, Result};
use kinetio::time::timeout;
use mimir_api::mimir::v1 as pb;

use super::places::Places;
use crate::auth::internal;
use crate::models::proto::model_proto;
use crate::models::service::{
    caller, device_refusal, endpoint, precondition, ModelService, Models,
};
use crate::models::store::{self, weights_path};
use crate::{files, keeping, memguard};

/// How many megabytes of models may be on their way to devices at once: a
/// quarter of the server's memory. A model stays in memory until the device
/// has taken it.
static SENDING: LazyLock<Places> = LazyLock::new(|| {
    let mb = usize::try_from(memguard::budget() >> 20).unwrap_or(0);
    Places::new(match mb {
        0 => usize::MAX >> 1,
        mb => (mb / 4).max(1),
    })
});

/// How long a device waits for the others to take theirs.
const PATIENCE: Duration = Duration::from_secs(30);

/// The megabytes a model of so many bytes takes while it is being sent: the
/// model, and the answer it is written into.
fn room_for(bytes: i64) -> usize {
    usize::try_from(2 * bytes.max(0)).map_or(1, |n| n.div_ceil(1 << 20).max(1))
}

fn busy() -> Error {
    Error::new(
        Code::UNAVAILABLE,
        "Many devices are fetching models right now. Try again in a minute.",
    )
}

/// Adds the call to `ModelService`.
pub fn add_calls(svc: &grpcx::Service<ModelService>, models: &Models) {
    let models = std::rc::Rc::new(models.clone());
    svc.unary("GetDeviceModel", endpoint(&models, get_device_model));
}

async fn get_device_model(
    models: &Models,
    ctx: Ctx,
    req: pb::GetDeviceModelRequest,
) -> Result<pb::GetDeviceModelResponse> {
    let p = caller(&ctx)?;
    let db = models.db().await?;
    let m = models.get(&db, p, &req.id).await?;
    if !m.on_device {
        return Err(Error::new(Code::FORBIDDEN, "This model runs on the server only. Someone who can change it can let it run on devices on its page."));
    }
    let reg = store::registry(&db).await?;
    if let Some(why) = device_refusal(&m, &reg) {
        return Err(precondition(&why));
    }
    // At most as large as `device_refusal` allows, but many devices may ask
    // at once, and each is slow to take it.
    let room = SENDING.take_many(room_for(m.size_bytes));
    let room = timeout(PATIENCE, room).await.map_err(|_| busy())?;
    keeping::keep(room);
    let weights = files::read(weights_path(models.data(), &m.id)).await;
    Ok(pb::GetDeviceModelResponse {
        model: Some(model_proto(&m, &reg)),
        weights: weights.map_err(|e| internal("read a model for a device", e))?,
    })
}
