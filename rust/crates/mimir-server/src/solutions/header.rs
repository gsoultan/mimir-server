// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! The columns of a list, and which of them people mean by a name. A list may
//! have thousands and a step may name a thousand of them, so where each is is
//! found out once for a list and not by going through them all for each name.

use std::collections::HashMap;

use super::cond::{eq_fold, one_case};
use super::plan::normal;

/// About what a name takes in memory besides its letters, in the places it is
/// known by.
const NAME: usize = 200;

#[derive(Debug, Default)]
pub(super) struct Header {
    names: Vec<String>,
    /// Where those of each [`one_case`] are, in order.
    same: HashMap<String, Vec<usize>>,
    /// Where the first is of each [`normal`] name.
    alike: HashMap<String, usize>,
    bytes: usize,
}

impl Header {
    /// Columns are known by their names without the space around them, nor the
    /// mark that some programs begin a file with.
    pub fn new(mut names: Vec<String>) -> Header {
        if let Some(first) = names.first_mut() {
            if let Some(rest) = first.strip_prefix('\u{feff}') {
                *first = rest.to_owned();
            }
        }
        let mut out = Header::default();
        for (i, name) in names.iter_mut().enumerate() {
            *name = name.trim().to_owned();
            out.same.entry(one_case(name)).or_default().push(i);
            out.alike.entry(normal(name)).or_insert(i);
            out.bytes += NAME + 3 * name.len();
        }
        Header { names, ..out }
    }

    pub fn names(&self) -> &[String] {
        &self.names
    }

    /// The first column called `name`, case and the space around it aside.
    ///
    /// The server before this one left the quote marks around the first name of
    /// a file that began with a byte order mark, and solutions made then name
    /// their column so.
    pub fn place(&self, name: &str) -> Option<usize> {
        let find = |name: &str| {
            let called = |i: &usize| self.names.get(*i).is_some_and(|n| eq_fold(n, name));
            let same = self.same.get(&one_case(name))?;
            same.iter().copied().find(called)
        };
        let name = name.trim();
        let bare = || name.strip_prefix('"')?.strip_suffix('"');
        find(name).or_else(|| find(bare()?.trim()))
    }

    /// That, or else the first with the same letters and digits.
    pub fn like(&self, name: &str) -> Option<usize> {
        let alike = || self.alike.get(&normal(name)).copied();
        self.place(name).or_else(alike)
    }

    /// How many bytes it takes. Asked for each row of a list.
    pub fn bytes(&self) -> usize {
        self.bytes
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn header(names: &[&str]) -> Header {
        Header::new(names.iter().map(|n| (*n).to_owned()).collect())
    }

    #[test]
    fn columns_are_found_as_people_write_them() {
        let h = header(&[
            "\u{feff} Name ",
            "NAME",
            "Last name",
            "last_name",
            "--",
            "\u{feff}x",
        ]);
        assert_eq!(
            h.names(),
            ["Name", "NAME", "Last name", "last_name", "--", "\u{feff}x"]
        );
        for (name, place, like) in [
            (" name ", Some(0), Some(0)),
            ("NAME", Some(0), Some(0)),
            ("Last_Name", Some(3), Some(3)),
            ("lastname", None, Some(2)),
            ("Last  name", None, Some(2)),
            ("++", None, Some(4)),
            ("city", None, None),
            ("\"name\"", Some(0), Some(0)),
            (" \"Last name \" ", Some(2), Some(2)),
            ("\"", None, Some(4)),
            ("\"city\"", None, None),
        ] {
            assert_eq!(h.place(name), place, "{name}");
            assert_eq!(h.like(name), like, "{name}");
        }
    }
}
