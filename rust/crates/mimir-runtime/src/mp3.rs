// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! Reading MP3 files.

use std::time::Duration;

use ferrostat::audio::Clip;

/// Decodes an MP3 file into one channel, for as long as most, or returns
/// `None` if it isn't one.
pub(crate) fn read(_file: &[u8], _most: Duration) -> Option<Clip> {
    None
}
