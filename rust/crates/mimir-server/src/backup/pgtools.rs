// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! PostgreSQL's own client programs, which make and load the dumps of a
//! backup: internal/store/backup.go. They run from PATH, without a shell;
//! the password reaches them through PGPASSWORD rather than the command
//! line, where other users of the machine could read it.

use std::io::Read as _;
use std::os::unix::fs::PermissionsExt as _;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::Duration;

use crate::config::plain;
use crate::gourl::{self, Mode};

/// Why a dump wasn't made or loaded.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Error {
    /// The program isn't installed here; holds what to say.
    Missing(&'static str),
    Failed(String),
}

impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Error::Missing(why) => f.write_str(why),
            Error::Failed(why) => f.write_str(why),
        }
    }
}

const NO_DUMP: &str = "store: pg_dump is not installed on this server; back up the database with pg_dump --format=custom";
const NO_RESTORE: &str = "store: pg_restore is not installed here; install the PostgreSQL client tools (the same major version as the database or newer)";

/// Writes a consistent copy of the database at `url` to `path`, in
/// pg_dump's custom format (restore it with pg_restore). It doesn't change
/// the database. `stopped` is asked now and then whether to give up.
pub fn dump(url: &str, path: &str, stopped: impl Fn() -> bool) -> Result<(), Error> {
    let bin = find("pg_dump").ok_or(Error::Missing(NO_DUMP))?;
    let file = format!("--file={path}");
    run(
        &bin,
        url,
        &["--format=custom", "--no-owner", &file],
        stopped,
    )?;
    // pg_dump makes the file by the umask; it holds every account's
    // password hash, so it is the owner's alone.
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600))
        .map_err(|e| Error::Failed(format!("chmod {path}: {}", plain(&e))))
}

/// Loads a dump into the database at `url`, in one transaction, so a
/// restore that fails half way leaves the database as it was. With
/// `replace` the objects the dump holds are dropped first; without it the
/// database should be empty. Tables the dump doesn't hold stay. Ownership
/// and grants are left out, so the restored tables belong to the role in
/// `url`, as the server expects.
pub fn restore(
    url: &str,
    path: &str,
    replace: bool,
    stopped: impl Fn() -> bool,
) -> Result<(), Error> {
    let bin = find("pg_restore").ok_or(Error::Missing(NO_RESTORE))?;
    let mut args = vec![
        "--no-owner",
        "--no-privileges",
        "--exit-on-error",
        "--single-transaction",
    ];
    if replace {
        args.extend(["--clean", "--if-exists"]);
    }
    args.push(path);
    run(&bin, url, &args, stopped)
}

/// The program `name` on PATH.
fn find(name: &str) -> Option<PathBuf> {
    std::env::split_paths(&std::env::var_os("PATH")?)
        .map(|dir| dir.join(name))
        .find(|p| {
            p.metadata()
                .is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
        })
}

/// How often a running program is looked at.
const POLL: Duration = Duration::from_millis(50);

/// The most of a program's complaints that is kept.
const MOST_SAID: u64 = 64 << 10;

/// Runs one of the programs against `url` to its end, or until `stopped`.
/// There is no other bound: a large database takes hours.
fn run(bin: &Path, url: &str, args: &[&str], stopped: impl Fn() -> bool) -> Result<(), Error> {
    let name = bin.file_name().and_then(|n| n.to_str()).unwrap_or_default();
    let failed = |why: &str, said: &str| Error::Failed(format!("store: {name}: {why}: {said}"));
    let (conn, password) = libpq_url(url).map_err(Error::Failed)?;
    let mut cmd = Command::new(bin);
    cmd.arg(format!("--dbname={conn}"))
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped());
    if !password.is_empty() {
        cmd.env("PGPASSWORD", password);
    }
    let mut child = cmd.spawn().map_err(|e| failed(&plain(&e), ""))?;
    let said = child.stderr.take().map(|err| {
        std::thread::spawn(move || {
            let mut said = Vec::new();
            let mut err = err;
            let _ = err.by_ref().take(MOST_SAID).read_to_end(&mut said);
            // What is left is read all the same, or the program would wait.
            let _ = std::io::copy(&mut err, &mut std::io::sink());
            String::from_utf8_lossy(&said).trim().to_owned()
        })
    });
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break Ok(status),
            Ok(None) if stopped() => {
                let _ = child.kill();
                break child.wait();
            }
            Ok(None) => std::thread::sleep(POLL),
            Err(e) => {
                let _ = child.kill();
                break Err(e);
            }
        }
    };
    let said = said.and_then(|t| t.join().ok()).unwrap_or_default();
    match status {
        Ok(status) if status.success() => Ok(()),
        Ok(status) => Err(failed(&exit(status), &said)),
        Err(e) => Err(failed(&plain(&e), &said)),
    }
}

/// How a program ended, as Go says it.
pub(crate) fn exit(status: std::process::ExitStatus) -> String {
    use std::os::unix::process::ExitStatusExt as _;
    match (status.code(), status.signal()) {
        (Some(code), _) => format!("exit status {code}"),
        (None, Some(9)) => "signal: killed".to_owned(),
        (None, signal) => format!("signal: {}", signal.unwrap_or_default()),
    }
}

/// The server's database URL as pg_dump takes it, and its password apart:
/// without the settings only a pool understands. A string that isn't a URL
/// is passed as it is. Go's `libpqURL`.
fn libpq_url(raw: &str) -> Result<(String, String), String> {
    if !raw.starts_with("postgres://") && !raw.starts_with("postgresql://") {
        return Ok((raw.to_owned(), String::new()));
    }
    let url = gourl::parse(raw).map_err(|e| format!("store: database URL: {e}"))?;
    let (user, password) = match &url.user {
        Some((user, password)) => (
            format!("{}@", gourl::escape(user, Mode::UserPassword)),
            password.clone().unwrap_or_default(),
        ),
        None => (String::new(), String::new()),
    };
    let mut query = url.query();
    query.retain(|(k, _)| !k.starts_with("pool_"));
    query.sort();
    // libpq doesn't read a plus as a space.
    let query: Vec<String> = query
        .iter()
        .map(|(k, v)| {
            let pair = format!("{}={}", gourl::query_escape(k), gourl::query_escape(v));
            pair.replace('+', "%20")
        })
        .collect();
    let mut conn = format!(
        "{}://{user}{}{}",
        url.scheme,
        url.host,
        gourl::escape(&url.path, Mode::Path)
    );
    if !query.is_empty() {
        conn.push('?');
        conn.push_str(&query.join("&"));
    }
    Ok((conn, password))
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
mod tests {
    use super::*;

    /// internal/store's `TestLibpqURL`.
    #[test]
    fn passwords_and_pool_settings_come_out() {
        let split = |raw: &str| libpq_url(raw).unwrap();
        assert_eq!(
            split("postgres://u:p%40w@db:5432/m?sslmode=disable&pool_max_conns=4"),
            (
                "postgres://u@db:5432/m?sslmode=disable".into(),
                "p@w".into()
            )
        );
        assert_eq!(
            split("postgresql://db/m?application_name=a+b"),
            (
                "postgresql://db/m?application_name=a%20b".into(),
                String::new()
            )
        );
        assert_eq!(
            split("host=db user=u"),
            ("host=db user=u".into(), String::new())
        );
        assert!(libpq_url("postgres://%zz").is_err());
    }

    #[test]
    fn says_how_a_program_failed() {
        let sh = find("sh").unwrap();
        let ran = |script: &str, stop: bool| run(&sh, "x", &["-c", script], move || stop);
        // sh reads --dbname as an option it doesn't know.
        let Err(Error::Failed(why)) = ran("exit 0", false) else {
            panic!("sh took --dbname");
        };
        assert!(why.starts_with("store: sh: exit status 2: "), "{why}");
        assert!(find("no-such-program-here").is_none());
        let sleep = std::env::temp_dir().join(format!("mimir-sleep-{}", std::process::id()));
        std::fs::write(&sleep, "#!/bin/sh\nexec sleep 60\n").unwrap();
        std::fs::set_permissions(&sleep, std::fs::Permissions::from_mode(0o700)).unwrap();
        let stopped = run(&sleep, "x", &[], || true).unwrap_err();
        assert!(
            stopped.to_string().ends_with(": signal: killed: "),
            "{stopped}"
        );
        std::fs::remove_file(&sleep).unwrap();
    }
}
