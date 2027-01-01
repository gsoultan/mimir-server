// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! The built-in handwritten digits, fetched to the data folder the first time
//! a run wants them.

use std::path::Path;
use std::time::Duration;

use mimir_cluster::Stop;
use mimir_training::digits::{missing, FILES, MIRRORS};

use super::fetch::{self, Wanted};

/// How long one file may take from one mirror; the largest is 10 MB.
const TIMEOUT: Duration = Duration::from_secs(300);

/// Fetches the files `folder` lacks, until `stop`. It waits on this thread,
/// which must not be a core's.
pub fn fetch(folder: &Path, stop: &Stop) -> Result<(), String> {
    let lacks = missing(folder);
    for (name, sum) in FILES.into_iter().filter(|(name, _)| lacks.contains(name)) {
        let from = MIRRORS.iter().map(|mirror| format!("{mirror}{name}"));
        let file = Wanted {
            name,
            sum,
            from: from.collect(),
            within: TIMEOUT,
        };
        fetch::fetch(&file, folder, stop)
            .map_err(|e| format!("couldn't download the handwritten digits: datasets: {e}"))?;
    }
    Ok(())
}
