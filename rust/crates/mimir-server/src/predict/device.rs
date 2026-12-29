// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! `GetDeviceModel`: a model someone allowed to run on devices, for a
//! browser to answer with, as internal/api's device.go has it.

use kakarot::grpcx;
use kakarot::{Code, Ctx, Error, Result};
use mimir_api::mimir::v1 as pb;

use crate::auth::internal;
use crate::files;
use crate::models::proto::model_proto;
use crate::models::service::{
    caller, device_refusal, endpoint, precondition, ModelService, Models,
};
use crate::models::store::{self, weights_path};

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
    // At most as large as `device_refusal` allows.
    let weights = files::read(weights_path(models.data(), &m.id)).await;
    Ok(pb::GetDeviceModelResponse {
        model: Some(model_proto(&m, &reg)),
        weights: weights.map_err(|e| internal("read a model for a device", e))?,
    })
}
