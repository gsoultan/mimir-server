// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! Puts the built web app (web/dist) inside the server, so one file is all
//! there is to install. Without one, as in a build for tests, the server
//! says that the web app isn't built.

use std::fmt::Write as _;
use std::path::{Path, PathBuf};
use std::{env, fs, io};

fn main() {
    if let Err(err) = embed() {
        println!("cargo::error=the web app: {err}");
    }
}

fn embed() -> io::Result<()> {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../web/dist");
    let mut names = Vec::new();
    if root.is_dir() {
        walk(&root, "", &mut names)?;
    } else {
        // Seen again once it is built.
        println!("cargo::rerun-if-changed={}", root.display());
    }
    names.sort();
    let mut table = String::from("&[\n");
    for name in &names {
        if spare(name, &names) {
            continue;
        }
        let path = root.join(name).canonicalize()?;
        let path = path.to_string_lossy();
        // Writing to a String can't fail.
        let _ = writeln!(table, "    ({name:?}, include_bytes!({path:?})),");
    }
    table.push_str("]\n");
    let out = env::var_os("OUT_DIR").map(PathBuf::from);
    let out = out.ok_or_else(|| io::Error::other("no OUT_DIR"))?;
    fs::write(out.join("web.rs"), table)
}

/// Whether the plain `name` is left out: a gzip copy is there for browsers,
/// and the few that take none are sent it unpacked. index.html stays, as it
/// goes out plain.
fn spare(name: &str, names: &[String]) -> bool {
    name != "index.html" && names.binary_search(&format!("{name}.gz")).is_ok()
}

fn walk(dir: &Path, at: &str, names: &mut Vec<String>) -> io::Result<()> {
    println!("cargo::rerun-if-changed={}", dir.display());
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        let name = entry.file_name();
        let Some(name) = name.to_str().filter(|n| !n.starts_with('.')) else {
            continue;
        };
        let name = format!("{at}{name}");
        if entry.file_type()?.is_dir() {
            walk(&entry.path(), &format!("{name}/"), names)?;
        } else {
            names.push(name);
        }
    }
    Ok(())
}
