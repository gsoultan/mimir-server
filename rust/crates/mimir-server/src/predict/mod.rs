// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! Asking models questions through the API: `PredictService`.

use kakarot::grpcx::{self, Named};

kakarot::grpc_service!(pub PredictService = "mimir.v1.PredictService");

/// The paths of the methods served, for the front.
pub fn paths(svc: &grpcx::Service<PredictService>) -> Vec<String> {
    svc.methods()
        .into_iter()
        .map(|m| format!("/{}/{m}", PredictService::NAME))
        .collect()
}
