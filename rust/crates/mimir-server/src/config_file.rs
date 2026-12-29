// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! The console's configuration file, as internal/config reads and writes
//! it: the databases it keeps its records in and where its secret key
//! lives. First-run setup writes it; flags and environment variables still
//! come first when they are set.
//!
//! The file holds credentials, so it is written atomically and readable
//! only by its owner, and one that others can read is refused. A database
//! URL may be kept out of it: `env:NAME` is read from the variable NAME
//! and `file:PATH` from the file at PATH. Setup seals the URLs it writes
//! with the secret key, so a copy of the file alone gives no password away.

use std::fmt;
use std::io::Write as _;
use std::path::{Component, Path, PathBuf};

use serde_json::Value;

use crate::config::plain;
use crate::secret::{self, SecretBox};

/// The variable that may name the file.
pub const ENV: &str = "MIMIR_CONFIG";

/// The file's name in the data folder.
pub const DEFAULT_NAME: &str = "mimir.json";

/// The names of the two values that are sealed.
pub const DATABASE_URL: &str = "database_url";
pub const LOG_DATABASE_URL: &str = "log_database_url";

/// The most of a file that is read: far more than any real one holds.
const MOST: u64 = 1 << 20;

/// What the file holds. Empty is not set.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct File {
    /// The PostgreSQL database for the server's records.
    pub database_url: String,
    /// A second PostgreSQL database for the audit log.
    pub log_database_url: String,
    /// The file holding the secret key, when it isn't the data folder's.
    pub secret_key_file: String,
    /// Where the console listens, such as `:8080`.
    pub listen: String,
    /// Reverse proxies whose forwarded headers to believe, added to
    /// `-trusted-proxies`.
    pub trusted_proxies: String,
}

/// Why the file could not be read or written.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Error {
    /// There is none.
    Missing,
    /// There is one already, and it was left alone.
    Exists,
    /// Anything else, in words.
    Other(String),
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Error::Missing => f.write_str("no such file or directory"),
            Error::Exists => f.write_str("config: a configuration file is already there"),
            Error::Other(why) => f.write_str(why),
        }
    }
}

impl std::error::Error for Error {}

/// The file's path: `explicit` when set, else `mimir.json` in the data
/// folder.
pub fn path(explicit: Option<&str>, data: &str) -> String {
    match explicit {
        Some(path) if !path.is_empty() => path.to_owned(),
        _ => join(data, DEFAULT_NAME),
    }
}

/// Go's `filepath.Join`: the two joined, with no `.` or `..` left that
/// needn't be.
pub fn join(dir: &str, name: &str) -> String {
    let mut out = PathBuf::new();
    for part in Path::new(dir).join(name).components() {
        match part {
            Component::CurDir => {}
            Component::ParentDir => match out.components().next_back() {
                Some(Component::Normal(_)) => {
                    out.pop();
                }
                Some(Component::RootDir) => {}
                _ => out.push(".."),
            },
            part => out.push(part),
        }
    }
    match out.to_string_lossy() {
        p if p.is_empty() => ".".to_owned(),
        p => p.into_owned(),
    }
}

/// Reads the file at `path`. On Unix one that its group or others may read
/// or write is refused, the way ssh refuses a private key anyone can read.
pub fn read(path: &str) -> Result<File, Error> {
    let io = |what: &str, e: &std::io::Error| match e.kind() {
        std::io::ErrorKind::NotFound => Error::Missing,
        _ => Error::Other(format!("{what} {path}: {}", plain(e))),
    };
    let info = std::fs::metadata(path).map_err(|e| io("stat", &e))?;
    if !info.is_file() {
        return Err(Error::Other(format!(
            "config: {path} is not a regular file"
        )));
    }
    if let Some(mode) = open_to_others(&info) {
        return Err(Error::Other(format!("config: {path} holds database passwords but other users can open it (mode {mode:04o}); run chmod 600 {path}")));
    }
    if info.len() > MOST {
        return Err(Error::Other(format!("config: {path}: file too large")));
    }
    let text = std::fs::read(path).map_err(|e| io("open", &e))?;
    parse(&text).map_err(|why| Error::Other(format!("config: {path}: {why}")))
}

#[cfg(unix)]
fn open_to_others(info: &std::fs::Metadata) -> Option<u32> {
    use std::os::unix::fs::PermissionsExt as _;
    let mode = info.permissions().mode() & 0o777;
    (mode & 0o077 != 0).then_some(mode)
}

#[cfg(not(unix))]
fn open_to_others(_: &std::fs::Metadata) -> Option<u32> {
    None
}

fn parse(text: &[u8]) -> Result<File, String> {
    let value: Value = serde_json::from_slice(text).map_err(|e| e.to_string())?;
    let Value::Object(fields) = value else {
        return Err("json: the file isn't an object".to_owned());
    };
    let mut file = File::default();
    for (name, value) in fields {
        // Go's decoder matches names whatever their case.
        let slot = match name.to_ascii_lowercase().as_str() {
            DATABASE_URL => &mut file.database_url,
            LOG_DATABASE_URL => &mut file.log_database_url,
            "secret_key_file" => &mut file.secret_key_file,
            "listen" => &mut file.listen,
            "trusted_proxies" => &mut file.trusted_proxies,
            _ => return Err(format!("json: unknown field {name:?}")),
        };
        match value {
            Value::String(s) => *slot = s,
            Value::Null => {}
            _ => return Err(format!("json: field {name:?} isn't text")),
        }
    }
    Ok(file)
}

impl File {
    /// The file's text: `database_url` always, the rest when set.
    fn to_json(&self) -> String {
        let fields = [
            (DATABASE_URL, &self.database_url),
            (LOG_DATABASE_URL, &self.log_database_url),
            ("secret_key_file", &self.secret_key_file),
            ("listen", &self.listen),
            ("trusted_proxies", &self.trusted_proxies),
        ];
        let lines: Vec<String> = fields
            .iter()
            .filter(|(name, value)| *name == DATABASE_URL || !value.is_empty())
            .map(|(name, value)| format!("  \"{name}\": {}", Value::from(value.as_str())))
            .collect();
        format!("{{\n{}\n}}\n", lines.join(",\n"))
    }

    /// The file with its database URLs sealed, leaving empty values and
    /// `env:` and `file:` references as they are.
    pub fn seal(mut self, key: &SecretBox) -> Result<File, String> {
        for (value, field) in [
            (&mut self.database_url, DATABASE_URL),
            (&mut self.log_database_url, LOG_DATABASE_URL),
        ] {
            let sealed = value.starts_with(secret::PREFIX);
            if !value.is_empty() && !sealed && !is_reference(value) {
                *value = key
                    .seal(value, &context(field))
                    .map_err(|e| e.to_string())?;
            }
        }
        Ok(self)
    }

    /// The file with its database URLs resolved; see [`resolve`].
    pub fn open(mut self, key: Option<&SecretBox>) -> Result<File, String> {
        self.database_url = resolve(key, &self.database_url, DATABASE_URL)?;
        self.log_database_url = resolve(key, &self.log_database_url, LOG_DATABASE_URL)?;
        Ok(self)
    }
}

/// Saves `file` at `path` atomically, readable only by its owner: it is
/// written beside its place, synced, then linked there, so a crash leaves
/// either no file or the whole one. One already there is never replaced.
pub fn write(path: &str, file: &File) -> Result<(), Error> {
    let other = |e: std::io::Error| Error::Other(format!("config: {}", plain(&e)));
    let target = Path::new(path);
    let dir = match target.parent() {
        Some(p) if !p.as_os_str().is_empty() => p,
        _ => Path::new("."),
    };
    private_dir(dir).map_err(other)?;
    let name = target.file_name().unwrap_or_default().to_string_lossy();
    let mut salt = [0u8; 8];
    getrandom::fill(&mut salt)
        .map_err(|_| Error::Other("config: no randomness for a file name".into()))?;
    let temporary = dir.join(format!(".{name}.{}", u64::from_le_bytes(salt)));
    let written = write_private(&temporary, file.to_json().as_bytes());
    let placed = written
        .map_err(|e| {
            Error::Other(format!(
                "config: write {}: {}",
                temporary.display(),
                plain(&e)
            ))
        })
        .and_then(|()| place(&temporary, target));
    let _ = std::fs::remove_file(&temporary);
    placed?;
    // The new entry is made durable where the platform allows.
    if let Ok(d) = std::fs::File::open(dir) {
        let _ = d.sync_all();
    }
    Ok(())
}

/// Puts the file at `from` at `to`, unless there is one.
fn place(from: &Path, to: &Path) -> Result<(), Error> {
    // A hard link fails when the target exists, which a rename would not.
    match std::fs::hard_link(from, to) {
        Ok(()) => Ok(()),
        Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => Err(Error::Exists),
        // No hard links here (some network and FUSE file systems): look,
        // then rename, which is still atomic but could race another writer.
        Err(_) if std::fs::symlink_metadata(to).is_ok() => Err(Error::Exists),
        Err(_) => {
            std::fs::rename(from, to).map_err(|e| Error::Other(format!("config: {}", plain(&e))))
        }
    }
}

/// Makes a folder only its owner can open, and those above it.
pub fn private_dir(dir: &Path) -> std::io::Result<()> {
    let mut make = std::fs::DirBuilder::new();
    make.recursive(true);
    #[cfg(unix)]
    std::os::unix::fs::DirBuilderExt::mode(&mut make, 0o700);
    make.create(dir)
}

/// Writes a new file only its owner can read, and syncs it. Fails when
/// there is one.
pub fn write_private(path: &Path, content: &[u8]) -> std::io::Result<()> {
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    let mut f = options.open(path)?;
    f.write_all(content)?;
    f.sync_all()
}

fn is_reference(v: &str) -> bool {
    v.starts_with("env:") || v.starts_with("file:")
}

/// Binds a sealed value to its field, so one can't be moved to another.
fn context(field: &str) -> String {
    format!("config:{field}")
}

/// What `v` stands for: the variable an `env:NAME` names, the trimmed
/// content of the file a `file:PATH` names, `v` opened when it is sealed,
/// or `v` itself.
pub fn resolve(key: Option<&SecretBox>, v: &str, field: &str) -> Result<String, String> {
    if let Some(name) = v.strip_prefix("env:") {
        let value = std::env::var(name).unwrap_or_default();
        return match value.trim() {
            "" => Err(format!("config: {field} names ${name}, which is not set")),
            value => Ok(value.to_owned()),
        };
    }
    if let Some(path) = v.strip_prefix("file:") {
        return std::fs::read_to_string(path)
            .map(|text| text.trim().to_owned())
            .map_err(|e| format!("config: {field}: open {path}: {}", plain(&e)));
    }
    if !v.starts_with(secret::PREFIX) {
        return Ok(v.to_owned());
    }
    let Some(key) = key else {
        return Err(format!(
            "config: {field} is sealed, and there is no secret key to open it"
        ));
    };
    key.open(v, &context(field))
        .map_err(|e| format!("config: {field}: {e}"))
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    fn folder(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("mimir-config-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn text(p: &Path) -> String {
        p.to_str().unwrap().to_owned()
    }

    #[test]
    fn joins_as_go() {
        for (dir, want) in [
            ("./data", "data/mimir.json"),
            ("/var/lib/mimir/", "/var/lib/mimir/mimir.json"),
            ("", "mimir.json"),
            ("a/../b", "b/mimir.json"),
            ("../x", "../x/mimir.json"),
            ("/..", "/mimir.json"),
        ] {
            assert_eq!(path(None, dir), want, "{dir}");
        }
        assert_eq!(path(Some("./x.json"), "d"), "./x.json");
        assert_eq!(join(".", ""), ".");
    }

    #[test]
    #[cfg(unix)]
    fn written_private_and_never_replaced() {
        use std::os::unix::fs::PermissionsExt as _;
        let dir = folder("write");
        let path = text(&dir.join("sub").join(DEFAULT_NAME));
        let want = File {
            database_url: "postgres://mimir:hunter2@db/mimir".into(),
            log_database_url: "postgres://log@db/log".into(),
            ..File::default()
        };
        write(&path, &want).unwrap();
        let mode = |p: &str| std::fs::metadata(p).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode(&path), 0o600);
        assert_eq!(mode(&text(&dir.join("sub"))), 0o700);
        assert_eq!(read(&path).unwrap(), want);
        let other = File {
            database_url: "postgres://other@db/x".into(),
            ..File::default()
        };
        assert_eq!(write(&path, &other), Err(Error::Exists));
        assert_eq!(read(&path).unwrap(), want);
        // No temporary files are left behind.
        assert_eq!(std::fs::read_dir(dir.join("sub")).unwrap().count(), 1);
        assert_eq!(
            std::fs::read_to_string(&path).unwrap(),
            "{\n  \"database_url\": \"postgres://mimir:hunter2@db/mimir\",\n  \"log_database_url\": \"postgres://log@db/log\"\n}\n"
        );
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    #[cfg(unix)]
    fn refuses_files_others_can_open() {
        use std::os::unix::fs::PermissionsExt as _;
        let dir = folder("read");
        let path = text(&dir.join(DEFAULT_NAME));
        std::fs::write(&path, r#"{"database_url":"postgres://a@b/c"}"#).unwrap();
        let chmod = |mode| {
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(mode)).unwrap();
        };
        chmod(0o644);
        let err = read(&path).unwrap_err().to_string();
        assert!(err.contains("(mode 0644); run chmod 600"), "{err}");
        assert_eq!(read(&text(&dir.join("missing"))), Err(Error::Missing));
        chmod(0o600);
        assert!(read(&path).is_ok());
        std::fs::write(&path, r#"{"database_url":"x","password":"y"}"#).unwrap();
        let err = read(&path).unwrap_err().to_string();
        assert!(err.ends_with("json: unknown field \"password\""), "{err}");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn passwords_stay_out_of_the_file() {
        let key = SecretBox::new(&[1; 32]);
        let plain = File {
            database_url: "postgres://mimir:hunter2@db/mimir".into(),
            log_database_url: "env:MIMIR_TEST_NOT_SET".into(),
            ..File::default()
        };
        let sealed = plain.clone().seal(&key).unwrap();
        assert!(sealed.database_url.starts_with(secret::PREFIX));
        assert_eq!(sealed.log_database_url, plain.log_database_url);
        assert!(!sealed.to_json().contains("hunter2"));
        let mut file = sealed.clone();
        file.log_database_url.clear();
        let opened = file.clone().open(Some(&key)).unwrap();
        assert_eq!(opened.database_url, plain.database_url);
        let other = SecretBox::new(&[2; 32]);
        assert!(file
            .clone()
            .open(Some(&other))
            .unwrap_err()
            .contains("does not open with this key"));
        assert!(file.open(None).unwrap_err().contains("no secret key"));
        // A sealed value moved to the other field does not open there.
        let swapped = File {
            database_url: "postgres://x@y/z".into(),
            log_database_url: sealed.database_url,
            ..File::default()
        };
        assert!(swapped.open(Some(&key)).is_err());
    }

    /// What the Go server's setup wrote opens here.
    #[test]
    fn opens_what_go_sealed() {
        // config.File{DatabaseURL: "postgres://mimir:hunter2@db/mimir"}.Seal
        // with the key bytes.Repeat([]byte{1}, 32).
        let file = File {
            database_url: include_str!("../testdata/config_sealed.txt")
                .trim()
                .to_owned(),
            ..File::default()
        };
        assert_eq!(
            file.open(Some(&SecretBox::new(&[1; 32])))
                .unwrap()
                .database_url,
            "postgres://mimir:hunter2@db/mimir"
        );
    }

    #[test]
    fn references() {
        let dir = folder("refs");
        let file = text(&dir.join("db-url"));
        std::fs::write(&file, "postgres://f@db/f\n").unwrap();
        // PATH is set wherever tests run.
        let path = std::env::var("PATH").unwrap();
        for (v, want) in [
            ("env:PATH", path.trim()),
            (&format!("file:{file}"), "postgres://f@db/f"),
            ("postgres://p@db/p", "postgres://p@db/p"),
            ("", ""),
        ] {
            assert_eq!(resolve(None, v, DATABASE_URL).unwrap(), want, "{v}");
        }
        assert_eq!(
            resolve(None, "env:MIMIR_TEST_UNSET_VAR", DATABASE_URL),
            Err("config: database_url names $MIMIR_TEST_UNSET_VAR, which is not set".into())
        );
        assert!(resolve(None, "file:/nonexistent/x", DATABASE_URL).is_err());
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
