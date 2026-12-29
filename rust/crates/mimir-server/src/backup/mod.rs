// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! A backup of a console: a folder holding a dump of the main database, one
//! of the log database when the audit log has its own, an archive of the
//! data folder and a manifest saying what made it. `mimir-server backup`
//! writes one and `mimir-server restore` puts it back. internal/backup.
//!
//! The secret key is never in a backup. The manifest records only an id of
//! it, so a restore can tell the right key from the wrong one before it
//! writes anything.

pub mod download;
pub mod files;
pub mod pgtools;

use std::path::Path;

use chrono::{DateTime, SecondsFormat, Utc};
use serde_json::Value;

use crate::config::plain;
use crate::config_file::{join, private_dir, write_private};

// The files in a backup folder.
pub const MANIFEST: &str = "manifest.json";
pub const MAIN_DUMP: &str = "main.dump";
pub const LOG_DUMP: &str = "log.dump";
pub const FILES: &str = "files.tar.gz";

/// The layout this build writes. A restore refuses a later one.
pub const FORMAT: i64 = 1;

/// Starts the name of every backup folder.
const PREFIX: &str = "mimir-";

/// What a backup holds and what made it.
#[derive(Clone, Debug, PartialEq)]
pub struct Manifest {
    pub created: DateTime<Utc>,
    /// The server version that made it.
    pub version: String,
    /// The newest schema that version knows.
    pub schema: i64,
    /// Names the secret key the database's secrets are sealed with.
    pub key_id: String,
    /// Whether the backup holds a separate log database.
    pub log_database: bool,
    /// Whether it holds the data folder.
    pub files: bool,
}

/// An error with the package's name before it, as Go says it.
fn said(e: &std::io::Error) -> String {
    format!("backup: {}", plain(e))
}

impl Manifest {
    /// Writes it into `dir`: last, so a folder with a manifest holds a
    /// whole backup.
    pub fn write(&self, dir: &str) -> Result<(), String> {
        let json = |s: &str| Value::from(s).to_string();
        let text = format!(
            "{{\n  \"format\": {FORMAT},\n  \"created\": {},\n  \"server_version\": {},\n  \"schema_version\": {},\n  \"key_id\": {},\n  \"log_database\": {},\n  \"files\": {}\n}}\n",
            json(&self.created.to_rfc3339_opts(SecondsFormat::AutoSi, true)),
            json(&self.version),
            self.schema,
            json(&self.key_id),
            self.log_database,
            self.files,
        );
        write_private(Path::new(&join(dir, MANIFEST)), text.as_bytes()).map_err(|e| said(&e))
    }

    /// Reads the manifest in `dir`.
    pub fn read(dir: &str) -> Result<Manifest, String> {
        let path = join(dir, MANIFEST);
        let text = std::fs::read_to_string(&path).map_err(|e| {
            if e.kind() == std::io::ErrorKind::NotFound {
                return format!("backup: {dir} has no {MANIFEST}; it isn't a whole backup");
            }
            format!("backup: open {path}: {}", plain(&e))
        })?;
        let v: Value =
            serde_json::from_str(&text).map_err(|e| format!("backup: {MANIFEST}: {e}"))?;
        let text = |k: &str| {
            v.get(k)
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_owned()
        };
        let number = |k: &str| v.get(k).and_then(Value::as_i64).unwrap_or(0);
        let on = |k: &str| v.get(k).and_then(Value::as_bool).unwrap_or(false);
        let format = number("format");
        if format < 1 {
            return Err(format!("backup: {MANIFEST}: no format"));
        }
        if format > FORMAT {
            return Err(format!("backup: made by a newer mimir-server (format {format}); restore it with that version or later"));
        }
        let created = DateTime::parse_from_rfc3339(&text("created"))
            .map_err(|e| format!("backup: {MANIFEST}: created: {e}"))?;
        Ok(Manifest {
            created: created.to_utc(),
            version: text("server_version"),
            schema: number("schema_version"),
            key_id: text("key_id"),
            log_database: on("log_database"),
            files: on("files"),
        })
    }
}

/// Makes a new folder for a backup in `parent`, named for the time, such as
/// `mimir-20261022-101953`, readable only by its owner.
pub fn new_dir(parent: &str, now: DateTime<Utc>) -> Result<String, String> {
    private_dir(Path::new(parent)).map_err(|e| said(&e))?;
    let dir = join(parent, &format!("{PREFIX}{}", now.format("%Y%m%d-%H%M%S")));
    let mut builder = std::fs::DirBuilder::new();
    #[cfg(unix)]
    std::os::unix::fs::DirBuilderExt::mode(&mut builder, 0o700);
    builder
        .create(&dir)
        .map_err(|e| format!("backup: mkdir {dir}: {}", plain(&e)))?;
    Ok(dir)
}

/// Removes all but the newest `keep` whole backups in `parent`, and gives
/// the folders it removed. Only folders [`new_dir`] named that hold a
/// manifest count, and nothing else in `parent` is touched. 0 removes
/// nothing. An error comes with what was removed before it.
pub fn prune(parent: &str, keep: usize) -> (Vec<String>, Result<(), String>) {
    let mut removed = Vec::new();
    if keep == 0 {
        return (removed, Ok(()));
    }
    let entries = match std::fs::read_dir(parent) {
        Ok(entries) => entries,
        Err(e) => return (removed, Err(said(&e))),
    };
    let mut whole: Vec<String> = entries
        .flatten()
        .filter(|e| e.file_type().is_ok_and(|t| t.is_dir()))
        .filter_map(|e| e.file_name().into_string().ok())
        .filter(|name| name.starts_with(PREFIX))
        .map(|name| join(parent, &name))
        .filter(|dir| Path::new(&join(dir, MANIFEST)).exists())
        .collect();
    // The names sort by time.
    whole.sort();
    let extra = whole.len().saturating_sub(keep);
    for dir in whole.into_iter().take(extra) {
        if let Err(e) = std::fs::remove_dir_all(&dir) {
            return (removed, Err(said(&e)));
        }
        removed.push(dir);
    }
    (removed, Ok(()))
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
mod tests {
    use super::*;

    fn folder(name: &str) -> String {
        let dir = std::env::temp_dir().join(format!("mimir-backup-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir.to_str().unwrap().to_owned()
    }

    fn manifest() -> Manifest {
        Manifest {
            created: DateTime::parse_from_rfc3339("2026-10-22T10:19:53.5Z")
                .unwrap()
                .to_utc(),
            version: "v1.2.3".into(),
            schema: 54,
            key_id: "0011".into(),
            log_database: true,
            files: false,
        }
    }

    /// internal/backup's `TestManifest`: what Go writes and refuses.
    #[test]
    fn manifests() {
        let dir = folder("manifest");
        let says = |text: &str| {
            std::fs::write(join(&dir, MANIFEST), text).unwrap();
            Manifest::read(&dir).unwrap_err()
        };
        assert_eq!(
            Manifest::read(&dir).unwrap_err(),
            format!("backup: {dir} has no manifest.json; it isn't a whole backup")
        );
        assert!(says("{").starts_with("backup: manifest.json: "));
        assert_eq!(says("{}"), "backup: manifest.json: no format");
        assert_eq!(
            says(r#"{"format":2}"#),
            "backup: made by a newer mimir-server (format 2); restore it with that version or later"
        );
        std::fs::remove_file(join(&dir, MANIFEST)).unwrap();
        manifest().write(&dir).unwrap();
        assert_eq!(Manifest::read(&dir).unwrap(), manifest());
        assert_eq!(
            std::fs::read_to_string(join(&dir, MANIFEST)).unwrap(),
            "{\n  \"format\": 1,\n  \"created\": \"2026-10-22T10:19:53.500Z\",\n  \"server_version\": \"v1.2.3\",\n  \"schema_version\": 54,\n  \"key_id\": \"0011\",\n  \"log_database\": true,\n  \"files\": false\n}\n"
        );
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// internal/backup's `TestPrune`.
    #[test]
    fn prunes_whole_backups_only() {
        let parent = folder("prune");
        let start = manifest().created;
        let mut made = Vec::new();
        for day in 0..4 {
            let dir = new_dir(&parent, start + chrono::Duration::days(day)).unwrap();
            if day != 1 {
                manifest().write(&dir).unwrap();
            }
            made.push(dir);
        }
        assert!(made[0].ends_with("/mimir-20261022-101953"));
        assert!(new_dir(&parent, start)
            .unwrap_err()
            .ends_with("file exists"));
        std::fs::create_dir(join(&parent, "other")).unwrap();
        assert_eq!(prune(&parent, 0), (vec![], Ok(())));
        assert_eq!(prune(&parent, 5), (vec![], Ok(())));
        assert_eq!(
            prune(&parent, 1),
            (vec![made[0].clone(), made[2].clone()], Ok(()))
        );
        for (dir, there) in [(&made[0], false), (&made[1], true), (&made[3], true)] {
            assert_eq!(Path::new(dir).exists(), there, "{dir}");
        }
        assert!(Path::new(&join(&parent, "other")).exists());
        std::fs::remove_dir_all(&parent).unwrap();
    }
}
