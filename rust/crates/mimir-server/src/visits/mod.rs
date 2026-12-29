// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! Visit plans and order forecasts (`VisitService`), as internal/api's
//! visits.go, visitplans.go and visitforecasts.go answer them.

// Go's math and math/rand/v2, now shared with the template examples.
pub use crate::{gomath, gorand};
// The working out itself, apart from the server.
pub use mimir_visits::{example, forecast, gosort, reasons, records, route};
pub mod asking;
pub mod forecast_store;
pub mod history;
pub mod plan_store;
pub mod planner;
pub mod reading;
pub mod results;
pub mod runs;
pub mod sampling;
pub mod service;
pub mod store;
pub mod zone;
