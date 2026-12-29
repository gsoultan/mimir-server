// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! Reads the text of PDF files.
//!
//! - [`object`]: what a PDF is written in.
//! - [`filter`]: unpacking its streams.
//! - [`crypt`]: opening one that is encrypted without a password.
//! - [`file`]: finding its objects.
//! - [`font`]: what the bytes of its text say.
//! - [`page`]: where a page's text stands, and the lines it makes.
//!
//! None of it panics, whatever the bytes are, and how much work a file can
//! ask for is bounded.

mod crypt;
mod file;
mod filter;
mod font;
mod object;
mod page;

pub use file::Broken;

use file::File;
use object::{Dict, Obj};
use page::Reader;

/// How deep the tree of pages may be, and the most pages it may have.
const DEPTH: usize = 32;
const PAGES: usize = 100_000;

/// The text of each page of a PDF, to at most most bytes in all; the last
/// is cut short when there is more.
pub fn pages(b: &[u8], most: usize) -> Result<Vec<String>, Broken> {
    let f = File::open(b)?;
    let root = f.root();
    let Some(root) = root.dict() else {
        return Err(Broken::Unreadable);
    };
    let mut all = Pages {
        reader: Reader::new(&f),
        file: &f,
        out: Vec::new(),
        left: most,
        seen: 0,
    };
    let tree = f.get(root, "Pages");
    let Some(tree) = tree.dict() else {
        return Err(Broken::Unreadable);
    };
    all.walk(tree, &Obj::Null, 0);
    Ok(all.out)
}

/// The most bytes [`inflate`] is asked for by the Word reader too.
pub use filter::inflate;

struct Pages<'a> {
    reader: Reader<'a>,
    file: &'a File<'a>,
    out: Vec<String>,
    left: usize,
    seen: usize,
}

impl Pages<'_> {
    /// Reads the pages below d, which take the resources of those above
    /// when they have none.
    fn walk(&mut self, d: &Dict, above: &Obj, depth: usize) {
        self.seen += 1;
        if self.seen > PAGES || self.left == 0 {
            return;
        }
        let own = match self.file.get(d, "Resources") {
            Obj::Null => above.clone(),
            r => r,
        };
        let kids = self.file.get(d, "Kids");
        if kids == Obj::Null {
            let text = self.reader.page(d, &own);
            self.left = self.left.saturating_sub(text.len());
            self.out.push(text);
            return;
        }
        if depth < DEPTH {
            for k in kids.array() {
                if let Some(k) = self.file.follow(k).dict() {
                    self.walk(k, &own, depth + 1);
                }
            }
        }
    }
}
