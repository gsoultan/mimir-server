// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! Starting a version kept by an update in place of the installed one.
//!
//! The kept version and what is known of it, `current.json`, are in the data
//! folder's `updates` folder. Both are, since either server may find what the
//! other left.

use std::io::{self, Read as _, Write};
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use serde_json::{json, Value};
use sha2::{Digest, Sha256};

use super::version::{bare, newer};
use crate::config::{plain, PROGRAM};

const FOLDER: &str = "updates";
const MANIFEST: &str = "current.json";

/// What the kept programs' names start with.
pub const BINARY_PREFIX: &str = "mimir-server-";

/// How many starts a kept version gets before it is set aside, when it
/// never says it started well.
const MAX_TRIES: i64 = 3;

/// Set when the updater runs a new program to see that it works; keeps
/// that run from switching to a kept version.
pub const TEST_ENV: &str = "MIMIR_UPDATE_TEST";

/// The version kept in the updates folder.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Manifest {
    pub version: String,
    /// The program's name in the updates folder.
    pub file: String,
    pub sha256: String,
    /// The version it replaced.
    pub from: String,
    /// How many starts since it was kept didn't reach [`confirm`].
    pub tries: i64,
    /// Whether it is kept for good: it served once, or changed the database,
    /// which the version before can't start with any more.
    pub ok: bool,
}

/// Why there is no manifest to go by.
#[derive(Debug, PartialEq, Eq)]
enum Unread {
    Missing,
    Broken(String),
}

/// Where updates are kept in the data folder.
pub fn folder(data: &str) -> PathBuf {
    Path::new(data).join(FOLDER)
}

impl Manifest {
    fn read(dir: &Path) -> Result<Manifest, Unread> {
        let path = dir.join(MANIFEST);
        let text = std::fs::read(&path).map_err(|e| match e.kind() {
            io::ErrorKind::NotFound => Unread::Missing,
            _ => Unread::Broken(format!("open {}: {}", path.display(), plain(&e))),
        })?;
        let v: Value = serde_json::from_slice(&text).map_err(|e| Unread::Broken(e.to_string()))?;
        let text = |key: &str| v.get(key).and_then(Value::as_str).unwrap_or_default();
        let m = Manifest {
            version: text("version").to_owned(),
            file: text("file").to_owned(),
            sha256: text("sha256").to_owned(),
            from: text("from").to_owned(),
            tries: v.get("tries").and_then(Value::as_i64).unwrap_or_default(),
            ok: v.get("ok").and_then(Value::as_bool).unwrap_or_default(),
        };
        // The file name comes from the folder, never a path elsewhere.
        let own = Path::new(&m.file)
            .file_name()
            .is_some_and(|n| n == m.file.as_str());
        if !own || m.file == MANIFEST {
            return Err(Unread::Broken(
                "updates: the kept version names no file".to_owned(),
            ));
        }
        Ok(m)
    }

    pub fn write(&self, dir: &Path) -> io::Result<()> {
        let mut v = json!({
            "version": self.version, "file": self.file, "sha256": self.sha256,
            "tries": self.tries, "ok": self.ok,
        });
        if let (Some(v), false) = (v.as_object_mut(), self.from.is_empty()) {
            v.insert("from".to_owned(), self.from.as_str().into());
        }
        let tmp = dir.join(format!("{MANIFEST}.tmp"));
        let mut out = mimir_os::files::private_anew(&tmp)?;
        out.write_all(format!("{v:#}").as_bytes())?;
        // A power cut may not leave it empty: the version before would start.
        out.sync_all()?;
        drop(out);
        std::fs::rename(tmp, dir.join(MANIFEST))
    }

    /// Deletes the kept version and what was known of it.
    fn forget(&self, dir: &Path) {
        let _ = std::fs::remove_file(dir.join(MANIFEST));
        let _ = std::fs::remove_file(dir.join(&self.file));
    }
}

/// The SHA-256 of a file, in hex.
pub fn file_sha256(path: &Path) -> io::Result<String> {
    let mut file = std::fs::File::open(path)?;
    let mut hash = Sha256::new();
    let mut chunk = vec![0; 256 << 10];
    loop {
        match file.read(&mut chunk) {
            Ok(0) => return Ok(hex(&hash.finalize())),
            Ok(n) => hash.update(chunk.get(..n).unwrap_or_default()),
            Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
            Err(e) => return Err(e),
        }
    }
}

pub fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

/// The program to run in place of this one, version `current`, with `data`
/// as the data folder: a newer version kept there, or `None` to carry on.
/// It writes what it decides to `say`.
pub fn launch(data: &str, current: &str, say: &mut dyn Write) -> Option<PathBuf> {
    if std::env::var_os(TEST_ENV).is_some_and(|v| !v.is_empty()) || data.is_empty() {
        return None;
    }
    let dir = folder(data);
    let mut say = |what: String| {
        let _ = writeln!(say, "{PROGRAM}: {what}");
    };
    let mut m = match Manifest::read(&dir) {
        Ok(m) => m,
        Err(Unread::Missing) => return None,
        Err(Unread::Broken(why)) => {
            say(format!(
                "setting aside the kept update, which can't be read: {why}"
            ));
            let _ = std::fs::remove_file(dir.join(MANIFEST));
            return None;
        }
    };
    if !newer(&m.version, current) {
        if newer(current, &m.version) {
            // The installed program was upgraded past it.
            m.forget(&dir);
        }
        return None;
    }
    if !m.ok && m.tries >= MAX_TRIES {
        say(format!(
            "version {} didn't start after {} tries; running version {current} instead",
            m.version, m.tries
        ));
        m.forget(&dir);
        return None;
    }
    let path = dir.join(&m.file);
    if !file_sha256(&path).is_ok_and(|sum| sum.eq_ignore_ascii_case(&m.sha256)) {
        say(format!(
            "setting aside version {}, whose file is missing or changed",
            m.version
        ));
        m.forget(&dir);
        return None;
    }
    if !m.ok {
        m.tries += 1;
        if let Err(e) = m.write(&dir) {
            say(format!(
                "not switching to version {}: {}",
                m.version,
                plain(&e)
            ));
            return None;
        }
    }
    Some(path)
}

/// Whether an update brought version `current`, which has yet to serve.
pub fn on_trial(data: &str, current: &str) -> bool {
    Manifest::read(&folder(data)).is_ok_and(|m| m.version == bare(current) && !m.ok)
}

/// Keeps version `current`, which is [`on_trial`], however its starts go: it
/// is about to change the database, and the version it replaced can't start
/// with what it makes of it. From there on a backup is the only way back.
pub fn settle(data: &str, current: &str) -> Result<(), String> {
    settled(data, current, true)
}

/// Puts version `current` back on trial, when it couldn't change the
/// database after all.
pub fn unsettle(data: &str, current: &str) -> Result<(), String> {
    settled(data, current, false)
}

fn settled(data: &str, current: &str, ok: bool) -> Result<(), String> {
    let dir = folder(data);
    let mut m = match Manifest::read(&dir) {
        Ok(m) => m,
        Err(Unread::Missing) => return Ok(()),
        Err(Unread::Broken(why)) => return Err(why),
    };
    if m.version != bare(current) || m.ok == ok {
        return Ok(());
    }
    // The tries stay, for confirm to know that it has yet to serve. And the
    // program has to outlast a power cut: version 0.7.1, which fetched it,
    // leaves it to the system when to put it on the disk.
    m.ok = ok;
    mimir_os::files::sync(&dir.join(&m.file))
        .and_then(|()| m.write(&dir))
        .map_err(|e| plain(&e))
}

/// Records that version `current` started and serves, so a kept version is
/// kept for good. Gives the version it replaced when this is the first
/// start after an update.
pub fn confirm(data: &str, current: &str) -> Result<Option<String>, String> {
    let dir = folder(data);
    let mut m = match Manifest::read(&dir) {
        Ok(m) => m,
        Err(Unread::Missing) => return Ok(None),
        Err(Unread::Broken(why)) => return Err(why),
    };
    if m.version != bare(current) || m.ok && m.tries == 0 {
        return Ok(None);
    }
    (m.ok, m.tries) = (true, 0);
    m.write(&dir).map_err(|e| plain(&e))?;
    // Older kept versions are no longer needed.
    for entry in std::fs::read_dir(&dir).into_iter().flatten().flatten() {
        let name = entry.file_name();
        let old = name.to_str().is_some_and(|n| n.starts_with(BINARY_PREFIX));
        if old && name != m.file.as_str() {
            let _ = std::fs::remove_file(entry.path());
        }
    }
    Ok(Some(m.from).filter(|from| !from.is_empty()))
}

/// Finds the flag `name` in a command line, as the server and its commands
/// take it.
fn flag<'a>(args: &'a [String], name: &str) -> Option<&'a str> {
    let mut args = args.iter().take_while(|a| *a != "--");
    while let Some(arg) = args.next() {
        let Some(rest) = arg.strip_prefix('-') else {
            continue;
        };
        let rest = rest.trim_start_matches('-');
        match rest.split_once('=') {
            Some((n, value)) if n == name => return Some(value),
            None if rest == name => return args.next().map(String::as_str),
            _ => {}
        }
    }
    None
}

/// The data folder a command line names, or the default, ./data.
pub fn data_dir(args: &[String]) -> &str {
    flag(args, "data").unwrap_or("./data")
}

/// Runs the program at `path` in this process's place, with the same
/// arguments and environment. It comes back only when that failed.
pub fn exec(path: &Path) -> io::Error {
    mimir_os::programs::replace(path, std::env::args_os().skip(1))
}

/// Runs a newer version kept in the data folder in place of this one,
/// before anything else happens. It comes back when there is none.
pub fn switch(args: &[String]) {
    if let Some(bin) = launch(data_dir(args), crate::VERSION, &mut io::stderr()) {
        eprintln!(
            "{PROGRAM}: couldn't start the updated version: {}",
            plain(&exec(&bin))
        );
    }
}

/// Starts the version an update just kept in this process's place, once it
/// has stopped serving. It comes back only when that failed.
pub fn restart(args: &[String]) -> ExitCode {
    match launch(data_dir(args), crate::VERSION, &mut io::stderr()) {
        Some(bin) => eprintln!(
            "{PROGRAM}: couldn't start the updated version: {}",
            plain(&exec(&bin))
        ),
        // With an error, so that the service manager starts it again.
        None => {
            eprintln!("{PROGRAM}: the update isn't there any more; exiting to be started again")
        }
    }
    ExitCode::FAILURE
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
mod tests {
    use super::*;

    fn args(args: &[&str]) -> Vec<String> {
        args.iter().map(|a| (*a).to_owned()).collect()
    }

    #[test]
    fn the_data_folder_of_a_command_line() {
        for (line, want) in [
            (&[][..], "./data"),
            (
                &["-addr", ":8080", "-data", "/var/lib/mimir"],
                "/var/lib/mimir",
            ),
            (&["--data=/srv/m"], "/srv/m"),
            (&["backup", "-data", "/d"], "/d"),
            (&["-database", "x"], "./data"),
            (&["--", "-data", "/d"], "./data"),
        ] {
            assert_eq!(data_dir(&args(line)), want, "{line:?}");
        }
    }

    /// A data folder with `version` kept in it, and where its program is.
    fn keep(version: &str) -> (Folder, PathBuf) {
        let data = Folder::new();
        let dir = folder(&data.0);
        std::fs::create_dir_all(&dir).unwrap();
        let file = format!("{BINARY_PREFIX}{version}");
        let path = dir.join(&file);
        std::fs::write(&path, "new").unwrap();
        let m = Manifest {
            version: version.to_owned(),
            file,
            sha256: file_sha256(&path).unwrap(),
            from: "0.3.0".to_owned(),
            ..Manifest::default()
        };
        m.write(&dir).unwrap();
        (data, path)
    }

    /// A folder of its own, gone with the test.
    pub struct Folder(pub String);

    impl Folder {
        fn new() -> Folder {
            let dir = std::env::temp_dir().join(format!("mimir-launch-{}", uuid::Uuid::new_v4()));
            std::fs::create_dir_all(&dir).unwrap();
            Folder(dir.to_str().unwrap().to_owned())
        }
    }

    impl Drop for Folder {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn start(data: &Folder, current: &str) -> (Option<PathBuf>, String) {
        let mut said = Vec::new();
        let path = launch(&data.0, current, &mut said);
        (path, String::from_utf8(said).unwrap())
    }

    #[test]
    fn switches_to_a_newer_kept_version() {
        let (data, path) = keep("0.4.0");
        assert_eq!(start(&data, "0.3.0").0, Some(path.clone()));
        // The new version, once running, doesn't switch again.
        assert_eq!(start(&data, "0.4.0").0, None);
        let older = folder(&data.0).join("mimir-server-0.2.0");
        std::fs::write(&older, "old").unwrap();
        assert_eq!(confirm(&data.0, "v0.4.0"), Ok(Some("0.3.0".to_owned())));
        assert_eq!(confirm(&data.0, "0.4.0"), Ok(None));
        assert!(path.exists() && !older.exists());
        // Once confirmed, no number of starts sets it aside.
        for _ in 0..5 {
            assert_eq!(start(&data, "0.3.0").0, Some(path.clone()));
        }
    }

    #[test]
    fn sets_aside_a_version_that_never_starts() {
        let (data, path) = keep("0.4.0");
        for _ in 0..MAX_TRIES {
            assert_eq!(start(&data, "0.3.0").0, Some(path.clone()));
        }
        assert_eq!(
            start(&data, "0.3.0"),
            (
                None,
                "mimir-server: version 0.4.0 didn't start after 3 tries; running version 0.3.0 instead\n"
                    .to_owned()
            )
        );
        assert!(!path.exists());
        assert_eq!(start(&data, "0.3.0"), (None, String::new()));
    }

    /// Version 0.7.1 refuses to start with a database that 0.8.0 changed, so
    /// stopping 0.8.0 a few times in its first minute may not bring it back.
    #[test]
    fn keeps_a_version_that_changes_the_database() {
        let (data, path) = keep("0.4.0");
        assert_eq!(start(&data, "0.3.0").0, Some(path.clone()));
        assert!(on_trial(&data.0, "v0.4.0") && !on_trial(&data.0, "0.5.0"));
        assert_eq!(settle(&data.0, "0.5.0"), Ok(()));
        assert!(on_trial(&data.0, "0.4.0"));
        assert_eq!(settle(&data.0, "v0.4.0"), Ok(()));
        assert!(!on_trial(&data.0, "v0.4.0"));
        for _ in 0..2 * MAX_TRIES {
            assert_eq!(start(&data, "0.3.0"), (Some(path.clone()), String::new()));
        }
        // It still says once where it came from.
        assert_eq!(confirm(&data.0, "v0.4.0"), Ok(Some("0.3.0".to_owned())));
        assert_eq!(confirm(&data.0, "v0.4.0"), Ok(None));
        // Without an update there is nothing to keep.
        let none = Folder::new();
        assert!(!on_trial(&none.0, "v0.4.0"));
        assert_eq!(settle(&none.0, "v0.4.0"), Ok(()));
    }

    #[test]
    fn gives_up_on_a_version_that_cannot_change_the_database() {
        let (data, path) = keep("0.4.0");
        for _ in 0..MAX_TRIES {
            assert_eq!(start(&data, "0.3.0").0, Some(path.clone()));
            assert_eq!(settle(&data.0, "0.4.0"), Ok(()));
            assert_eq!(unsettle(&data.0, "0.4.0"), Ok(()));
        }
        assert_eq!(start(&data, "0.3.0").0, None);
    }

    #[test]
    fn ignores_a_changed_file() {
        let (data, path) = keep("0.4.0");
        std::fs::write(&path, "changed").unwrap();
        let (found, said) = start(&data, "0.3.0");
        assert_eq!(found, None);
        assert!(said.contains("missing or changed"), "{said}");
    }

    #[test]
    fn drops_a_version_older_than_the_installed_one() {
        let (data, path) = keep("0.4.0");
        assert_eq!(start(&data, "0.5.0").0, None);
        assert!(!path.exists());
    }

    /// A manifest version 0.7 wrote reads the same, and one that names a
    /// path elsewhere is set aside without touching what it names.
    #[test]
    fn reads_go_s_manifest() {
        let (data, _) = keep("0.4.0");
        let dir = folder(&data.0);
        let go = "{\n  \"version\": \"0.4.0\",\n  \"file\": \"mimir-server-0.4.0\",\n  \"sha256\": \"ab\",\n  \"from\": \"0.3.0\",\n  \"tries\": 1,\n  \"ok\": false\n}";
        std::fs::write(dir.join(MANIFEST), go).unwrap();
        let read = Manifest::read(&dir).unwrap();
        assert_eq!(
            (read.tries, read.ok, read.sha256.as_str()),
            (1, false, "ab")
        );
        let other = Path::new(&data.0).join("precious");
        std::fs::write(&other, "x").unwrap();
        let elsewhere = r#"{"version":"0.4.0","file":"../precious","sha256":"ab"}"#;
        std::fs::write(dir.join(MANIFEST), elsewhere).unwrap();
        let (found, said) = start(&data, "0.3.0");
        assert_eq!(found, None);
        assert!(said.contains("names no file"), "{said}");
        assert!(other.exists() && !dir.join(MANIFEST).exists());
    }
}
