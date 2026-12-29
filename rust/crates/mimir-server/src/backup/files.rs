// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! The data folder in a backup, as a tar.gz file.

use std::collections::HashSet;
use std::fs::File;
use std::io::{self, BufReader, BufWriter, Write as _};
use std::path::{Path, PathBuf};
use std::time::UNIX_EPOCH;

use flate2::read::MultiGzDecoder;
use flate2::write::GzEncoder;
use flate2::Compression;
use mimir_os::files::{group_folder, mode, new_private, set_mode};

use crate::config::plain;
use crate::stop;
use crate::tar::{Entry, Kind, Reader, Writer};

/// Writes the data folder to the tar.gz file at `dst` and says how many
/// files it holds. Paths in `skip`, files or folders, are left out, along
/// with anything that is not a regular file or a folder (a link could point
/// anywhere). The files are read as they are at the time, so for a copy
/// that matches the database dump, take the dump first: a model file
/// written after it is harmless, one missing from it is not. What the
/// console deletes meanwhile is left out.
pub fn archive(data: &str, dst: &str, skip: &[&str]) -> Result<usize, String> {
    let absolute = |p: &str| std::path::absolute(p).map_err(|e| format!("backup: {}", plain(&e)));
    let root = absolute(data)?;
    let mut skipped = HashSet::new();
    for path in skip.iter().filter(|p| !p.is_empty()) {
        skipped.insert(absolute(path)?);
    }
    let out =
        new_private(Path::new(dst)).map_err(|e| format!("backup: open {dst}: {}", plain(&e)))?;
    write(&root, out, &skipped)
        .map_err(|e| format!("backup: archive the data folder: {}", plain(&e)))
}

fn write(root: &Path, out: File, skipped: &HashSet<PathBuf>) -> io::Result<usize> {
    let gz = GzEncoder::new(BufWriter::new(out), Compression::default());
    let mut tar = Writer::new(gz);
    let files = folder(&mut tar, root, "", skipped)?;
    let mut out = tar.finish()?.finish()?;
    out.flush()?;
    out.get_ref().sync_all()?;
    Ok(files)
}

/// Adds what a folder holds, by name, folders with what is in them.
fn folder<W: io::Write>(
    tar: &mut Writer<W>,
    dir: &Path,
    inside: &str,
    skipped: &HashSet<PathBuf>,
) -> io::Result<usize> {
    let mut entries = std::fs::read_dir(dir)?.collect::<io::Result<Vec<_>>>()?;
    entries.sort_by_key(std::fs::DirEntry::file_name);
    let mut files = 0;
    for entry in entries {
        if stop::interrupted() {
            return Err(io::Error::other("interrupted"));
        }
        let path = entry.path();
        if skipped.contains(&path) {
            continue;
        }
        // Not the metadata of what a link points at.
        let Some(meta) = still_there(entry.metadata())? else {
            continue;
        };
        let name = entry
            .file_name()
            .into_string()
            .map_err(|n| io::Error::other(format!("{}: not a name in UTF-8", n.display())))?;
        let name = if inside.is_empty() {
            name
        } else {
            format!("{inside}/{name}")
        };
        let mode = mode(&meta);
        let modified = meta
            .modified()
            .ok()
            .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
            .and_then(|d| i64::try_from(d.as_secs()).ok())
            .unwrap_or(0);
        if meta.is_dir() {
            tar.folder(&name, mode, modified)?;
            files += still_there(folder(tar, &path, &name, skipped))?.unwrap_or(0);
        } else if meta.is_file() {
            let Some(content) = still_there(File::open(&path))? else {
                continue;
            };
            tar.file(&name, mode, modified, meta.len(), BufReader::new(content))
                .map_err(|e| io::Error::new(e.kind(), format!("{name}: {}", plain(&e))))?;
            files += 1;
        }
    }
    Ok(files)
}

/// None for what was deleted since the folder it was in was listed.
fn still_there<T>(found: io::Result<T>) -> io::Result<Option<T>> {
    match found {
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
        found => found.map(Some),
    }
}

/// Puts the files [`archive`] wrote back into `data` and says how many it
/// wrote. Unless `replace` is set it first checks that none of them is
/// there already, and writes nothing if one is. Entries that would land
/// outside `data`, and anything but files and folders, are refused.
pub fn extract(src: &str, data: &str, replace: bool) -> Result<usize, String> {
    let root = Path::new(data);
    if !replace {
        let mut clash = Vec::new();
        each(src, |name, entry, _| {
            if entry.kind == Kind::File && root.join(name).symlink_metadata().is_ok() {
                clash.push(name.to_owned());
            }
            Ok(())
        })?;
        refuse(&clash)?;
    }
    crate::config_file::private_dir(root).map_err(|e| format!("backup: {}", plain(&e)))?;
    let mut files = 0;
    each(src, |name, entry, content| {
        let dst = root.join(name);
        if entry.kind == Kind::Folder {
            return group_folder(&dst);
        }
        put(&dst, entry.mode & 0o750, content)
            .map_err(|e| io::Error::new(e.kind(), format!("{name}: {}", plain(&e))))?;
        files += 1;
        Ok(())
    })?;
    Ok(files)
}

fn refuse(clash: &[String]) -> Result<(), String> {
    if clash.is_empty() {
        return Ok(());
    }
    let more = match clash.len().saturating_sub(3) {
        0 => String::new(),
        n => format!(" and {n} more"),
    };
    let first: Vec<&str> = clash.iter().take(3).map(String::as_str).collect();
    Err(format!(
        "backup: the data folder already has {}{more}; restore into an empty one, or pass -replace",
        first.join(", ")
    ))
}

/// Writes a file beside its place and renames it there, so a restore that
/// stops half way never leaves a cut-off model under its own name.
fn put(dst: &Path, mode: u32, content: &mut dyn io::Read) -> io::Result<()> {
    let dir = dst.parent().unwrap_or(Path::new("."));
    group_folder(dir)?;
    let temp = dir.join(format!(".restore-{}", uuid::Uuid::new_v4().simple()));
    let written = (|| {
        let mut out = new_private(&temp)?;
        io::copy(content, &mut out)?;
        set_mode(&out, mode)?;
        out.sync_all()?;
        drop(out);
        std::fs::rename(&temp, dst)
    })();
    if written.is_err() {
        let _ = std::fs::remove_file(&temp);
    }
    written
}

/// Calls `f` for each entry of the tar.gz at `src`, with its name checked,
/// refusing any it shouldn't hold.
fn each(
    src: &str,
    mut f: impl FnMut(&str, &Entry, &mut dyn io::Read) -> io::Result<()>,
) -> Result<(), String> {
    let name = Path::new(src).file_name().and_then(|n| n.to_str());
    let name = name.unwrap_or(src);
    let file = File::open(src).map_err(|e| format!("backup: open {src}: {}", plain(&e)))?;
    let mut tar = Reader::new(MultiGzDecoder::new(BufReader::new(file)));
    let bad = |e: io::Error| format!("backup: {name}: {}", plain(&e));
    while let Some(entry) = tar.next_entry().map_err(bad)? {
        if stop::interrupted() {
            return Err("backup: interrupted".to_owned());
        }
        let quoted = || crate::text::go_quote(&entry.name);
        if entry.kind == Kind::Other {
            return Err(format!(
                "backup: {name} holds {}, which is neither a file nor a folder",
                quoted()
            ));
        }
        let inside = safe_name(&entry.name).ok_or_else(|| {
            format!(
                "backup: {name} holds {}, which would land outside the data folder",
                quoted()
            )
        })?;
        f(&inside, &entry, &mut tar).map_err(|e| format!("backup: {}", plain(&e)))?;
    }
    Ok(())
}

/// An entry's name without what a path may do besides naming a file below the
/// folder.
fn safe_name(name: &str) -> Option<String> {
    if name.starts_with('/') || name.contains('\\') || name.contains('\0') {
        return None;
    }
    // "C:x" is a place of its own on Windows.
    if cfg!(windows) && name.contains(':') {
        return None;
    }
    let mut parts: Vec<&str> = Vec::new();
    for part in name.split('/') {
        match part {
            "" | "." => {}
            ".." => {
                parts.pop()?;
            }
            part => parts.push(part),
        }
    }
    (!parts.is_empty()).then(|| parts.join("/"))
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
mod tests {
    use super::*;
    use crate::config_file::join;

    fn folder(name: &str) -> String {
        let dir = std::env::temp_dir().join(format!("mimir-files-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir.to_str().unwrap().to_owned()
    }

    fn put_file(dir: &str, name: &str, content: &str) {
        let path = join(dir, name);
        std::fs::create_dir_all(Path::new(&path).parent().unwrap()).unwrap();
        std::fs::write(path, content).unwrap();
    }

    #[test]
    fn archives_and_puts_back() {
        let (from, to, work) = (folder("from"), folder("to"), folder("work"));
        put_file(&from, "secret.key", "key");
        put_file(&from, "mimir.json", "{}");
        put_file(&from, "models/a.mim", "weights");
        put_file(&from, "models/versions/a/1.mim", "older");
        put_file(&from, "backups/x", "a backup");
        std::fs::create_dir(join(&from, "empty")).unwrap();
        #[cfg(unix)]
        std::os::unix::fs::symlink("/etc/passwd", join(&from, "link")).unwrap();
        let model = std::fs::OpenOptions::new()
            .write(true)
            .open(join(&from, "models/a.mim"));
        set_mode(&model.unwrap(), 0o666).unwrap();
        let tgz = join(&work, "files.tar.gz");
        let skip = [
            join(&from, "secret.key"),
            join(&from, "mimir.json"),
            join(&from, "backups"),
        ];
        let skip: Vec<&str> = skip.iter().map(String::as_str).chain([""]).collect();
        assert_eq!(archive(&from, &tgz, &skip), Ok(2));
        let again = archive(&from, &tgz, &skip).unwrap_err();
        assert!(again.contains("file exists") || cfg!(windows), "{again}");
        // The system's tools read it.
        if let Some(tar) = mimir_os::programs::find("tar") {
            let list = std::process::Command::new(tar)
                .args(["-tzf", &tgz])
                .output()
                .unwrap();
            assert_eq!(
                String::from_utf8(list.stdout)
                    .unwrap()
                    .lines()
                    .collect::<Vec<_>>(),
                [
                    "empty/",
                    "models/",
                    "models/a.mim",
                    "models/versions/",
                    "models/versions/a/",
                    "models/versions/a/1.mim"
                ]
            );
        }

        assert_eq!(extract(&tgz, &to, false), Ok(2));
        let back = |name: &str| std::fs::read_to_string(join(&to, name)).unwrap();
        assert_eq!(back("models/a.mim"), "weights");
        assert_eq!(back("models/versions/a/1.mim"), "older");
        let got = std::fs::metadata(join(&to, "models/a.mim")).unwrap();
        assert_eq!(mode(&got) & 0o777, if cfg!(unix) { 0o640 } else { 0o666 });
        assert!(Path::new(&join(&to, "empty")).is_dir());
        // Again it is refused, and with replace it isn't.
        put_file(&to, "models/a.mim", "changed");
        assert_eq!(
            extract(&tgz, &to, false).unwrap_err(),
            "backup: the data folder already has models/a.mim, models/versions/a/1.mim; restore into an empty one, or pass -replace"
        );
        assert_eq!(back("models/a.mim"), "changed");
        assert_eq!(extract(&tgz, &to, true), Ok(2));
        assert_eq!(back("models/a.mim"), "weights");
        for dir in [&from, &to, &work] {
            std::fs::remove_dir_all(dir).unwrap();
        }
    }

    /// Where an archive goes while the console goes on: once a file or a
    /// folder is written to it, what is beside it is deleted.
    struct Meanwhile(String);

    impl io::Write for Meanwhile {
        fn write(&mut self, b: &[u8]) -> io::Result<usize> {
            // Each starts with its name.
            if b.starts_with(b"a\0") {
                std::fs::remove_file(join(&self.0, "b"))?;
            }
            if b.starts_with(b"c/\0") {
                std::fs::remove_dir_all(join(&self.0, "c"))?;
            }
            Ok(b.len())
        }

        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    #[test]
    fn what_is_deleted_meanwhile_is_left_out() {
        let from = folder("meanwhile");
        for name in ["a", "b", "c/d", "e"] {
            put_file(&from, name, "x");
        }
        let none = HashSet::new();
        let root = Path::new(&from);
        let mut tar = Writer::new(Meanwhile(from.clone()));
        assert_eq!(super::folder(&mut tar, root, "", &none).unwrap(), 2);
        assert!(!root.join("b").exists() && !root.join("c").exists());
        std::fs::remove_dir_all(root).unwrap();
        // The data folder itself has to be there.
        assert!(super::folder(&mut tar, root, "", &none).is_err());
    }

    #[test]
    fn refuses_what_would_land_elsewhere() {
        for (name, want) in [
            ("a/b", Some("a/b")),
            ("./a//b/", Some("a/b")),
            ("a/../b", Some("b")),
            ("../a", None),
            ("a/../../b", None),
            ("/etc/passwd", None),
            ("a\\b", None),
            (".", None),
            ("", None),
            ("C:x", (!cfg!(windows)).then_some("C:x")),
        ] {
            assert_eq!(safe_name(name).as_deref(), want, "{name}");
        }
        let work = folder("refuse");
        let tgz = join(&work, "bad.tar.gz");
        let gz = GzEncoder::new(File::create(&tgz).unwrap(), Compression::fast());
        let mut tar = Writer::new(gz);
        tar.file("../out", 0o600, 0, 1, &b"x"[..]).unwrap();
        tar.finish().unwrap().finish().unwrap();
        for replace in [false, true] {
            assert_eq!(
                extract(&tgz, &join(&work, "data"), replace).unwrap_err(),
                "backup: bad.tar.gz holds \"../out\", which would land outside the data folder"
            );
        }
        assert!(!Path::new(&join(&work, "out")).exists());
        std::fs::write(&tgz, "not a gzip file").unwrap();
        assert!(extract(&tgz, &work, false).is_err());
        std::fs::remove_dir_all(&work).unwrap();
    }
}
