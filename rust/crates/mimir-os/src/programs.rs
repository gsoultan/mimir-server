// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! Other programs: finding them, how they ended, asking them to stop, and
//! starting one in this one's place.

use std::ffi::OsString;
use std::io;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, ExitStatus};

/// The program `name` on PATH.
pub fn find(name: &str) -> Option<PathBuf> {
    let file = format!("{name}{}", std::env::consts::EXE_SUFFIX);
    std::env::split_paths(&std::env::var_os("PATH")?)
        .map(|dir| dir.join(&file))
        .find(|p| runs(p))
}

/// Whether a file is there and may be run. Windows goes by its name alone.
fn runs(path: &Path) -> bool {
    path.metadata()
        .is_ok_and(|m| m.is_file() && (cfg!(windows) || crate::files::mode(&m) & 0o111 != 0))
}

/// How a program ended, in the words the server always used.
pub fn ending(status: ExitStatus) -> String {
    match status.code() {
        // Windows ends a program that breaks with a number that is known
        // by its hexadecimal form.
        #[allow(clippy::cast_sign_loss)] // it is no signed number
        Some(code) if cfg!(windows) && !(0..1 << 16).contains(&code) => {
            format!("exit status {:#x}", code as u32)
        }
        Some(code) => format!("exit status {code}"),
        None => signal(status),
    }
}

#[cfg(unix)]
fn signal(status: ExitStatus) -> String {
    use std::os::unix::process::ExitStatusExt as _;
    match status.signal() {
        Some(9) => "signal: killed".to_owned(),
        Some(15) => "signal: terminated".to_owned(),
        signal => format!("signal: {}", signal.unwrap_or_default()),
    }
}

#[cfg(not(unix))]
fn signal(_: ExitStatus) -> String {
    "ended without a status".to_owned()
}

/// Asks a program to stop. False when there is no way to ask one program
/// alone, as on Windows, or it failed.
///
/// It is asked with SIGTERM. What a script starts in the background ignores
/// SIGINT, and so does everything that starts in turn.
pub fn ask_to_stop(child: &Child) -> bool {
    #[cfg(unix)]
    {
        use rustix::process::{kill_process, Pid, Signal};
        i32::try_from(child.id())
            .ok()
            .and_then(Pid::from_raw)
            .is_some_and(|id| kill_process(id, Signal::TERM).is_ok())
    }
    #[cfg(not(unix))]
    {
        let _ = child;
        false
    }
}

/// Runs a program in this one's place, under the same process id. It comes
/// back only when that failed.
#[cfg(unix)]
pub fn replace(program: &Path, args: impl Iterator<Item = OsString>) -> io::Error {
    use std::os::unix::process::CommandExt as _;
    Command::new(program).args(args).exec()
}

/// Runs a program in this one's place. Windows can't put one in another's
/// process, so this one waits for it and then ends as it ended. It comes
/// back only when the program couldn't be started.
#[cfg(not(unix))]
pub fn replace(program: &Path, args: impl Iterator<Item = OsString>) -> io::Error {
    // Ctrl-C reaches both, and is the other's to act on.
    let _ = crate::stop::block();
    match Command::new(program).args(args).status() {
        Ok(status) => std::process::exit(status.code().unwrap_or(1)),
        Err(e) => e,
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    /// A program every system has, that ends with this status.
    fn ends_with(code: i32) -> Command {
        let (shell, say) = if cfg!(windows) {
            ("cmd", "/C")
        } else {
            ("sh", "-c")
        };
        let mut c = Command::new(shell);
        c.args([say, &format!("exit {code}")]);
        c
    }

    #[test]
    fn programs_are_found() {
        let shell = find(if cfg!(windows) { "cmd" } else { "sh" }).unwrap();
        assert!(shell.is_absolute());
        assert_eq!(find("no-such-program"), None);
    }

    #[test]
    fn endings_are_told() {
        let ended = |mut c: Command| ending(c.status().unwrap());
        assert_eq!(ended(ends_with(3)), "exit status 3");
        #[cfg(windows)]
        assert_eq!(ended(ends_with(-1_073_741_819)), "exit status 0xc0000005");
    }

    #[test]
    #[cfg(unix)]
    fn a_program_is_asked_to_stop() {
        let sleep = || Command::new("sleep").arg("60").spawn().unwrap();
        let mut child = sleep();
        assert!(ask_to_stop(&child));
        assert_eq!(ending(child.wait().unwrap()), "signal: terminated");
        child = sleep();
        child.kill().unwrap();
        assert_eq!(ending(child.wait().unwrap()), "signal: killed");
    }
}
