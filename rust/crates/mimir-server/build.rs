// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! Puts the built web app (web/dist) inside the server, so one file is all
//! there is to install. Without one, as in a build for tests, the server
//! says that the web app isn't built. It also notes which compiler built
//! the server, for the About page.

use std::fmt::Write as _;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::{env, fs, io};

fn main() {
    println!("cargo::rustc-env=MIMIR_BUILT_WITH={}", compiler());
    if let Err(err) = embed() {
        println!("cargo::error=the web app: {err}");
    }
}

/// The compiler, such as "Rust 1.100.0"; empty when it doesn't say.
fn compiler() -> String {
    let rustc = env::var_os("RUSTC").unwrap_or_else(|| "rustc".into());
    let said = Command::new(rustc).arg("--version").output();
    let said = said.map(|out| String::from_utf8_lossy(&out.stdout).into_owned());
    let said = said.unwrap_or_default();
    let version = said.split_whitespace().nth(1);
    version.map(|v| format!("Rust {v}")).unwrap_or_default()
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
    let kept: Vec<&String> = names.iter().filter(|n| !spare(n, &names)).collect();
    let mut table = format!("static FILES: [File; {}] = [\n", kept.len());
    for name in kept {
        let path = root.join(name).canonicalize()?;
        let path = path.to_string_lossy();
        let bytes = format!("include_bytes!({path:?})");
        // Writing to a String can't fail.
        let _ = writeln!(
            table,
            "    File {{ name: {name:?}, bytes: {bytes}, unpacked: OnceLock::new() }},"
        );
    }
    table.push_str("];\n");
    let out = env::var_os("OUT_DIR").map(PathBuf::from);
    let out = out.ok_or_else(|| io::Error::other("no OUT_DIR"))?;
    fs::write(out.join("web.rs"), table)
}

/// Whether the plain `name` is left out: a gzip copy is there for browsers,
/// and the server unpacks that, once, for the few that take none. index.html
/// stays, as it goes out plain.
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
