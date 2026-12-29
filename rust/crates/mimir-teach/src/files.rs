// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! The files of an uploaded ZIP, as the models taught from photos and
//! recordings read them.

use std::collections::BTreeMap;

use crate::error::Result;

/// The files of a ZIP, by their paths in it with `/` between folders. A
/// folder that all of them share is left out of the paths.
pub trait Files {
    /// Every file's path, in any order.
    fn names(&self) -> Vec<String>;

    /// The table beside the photos, a CSV, with its path; None without
    /// one, or with several and no telling which is meant.
    fn table(&self) -> Option<(String, Vec<u8>)>;

    /// The photo a cell of the table at this path means, if it is there.
    fn find(&self, table: &str, cell: &str) -> Option<String>;

    /// The bytes of one file. It fails with [`Error::Table`] for a file
    /// that is missing, damaged or larger than limit bytes.
    ///
    /// [`Error::Table`]: crate::Error::Table
    fn read(&self, name: &str, limit: usize) -> Result<Vec<u8>>;
}

/// The files of each folder, by the folder's name, which is its answer.
/// The caller has checked that there are enough folders and files (Go's
/// `PhotoLabels` and `SoundLabels`).
pub type Folders = BTreeMap<String, Vec<String>>;
