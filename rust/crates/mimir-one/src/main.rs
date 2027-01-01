// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! mimir-one answers with one model over HTTP, without the rest of the
//! server. Download a model's pack from its page on the server (Where it
//! runs > Run it on its own), then run this program in the pack's folder.
//!
//! - `POST /predict`: `{"fields": {"column": "value"}}` or
//!   `{"input": [numbers]}`
//! - `GET /`: what the model reads and answers
//! - `GET /healthz`: ok

use std::path::PathBuf;
use std::process::ExitCode;
use std::time::Duration;

use kinetio_http::{Config, Shutdown};
use mimir_one::{App, Pack, INFO_FILE, MAX_QUESTION};
use mimir_os::serve::{self, Server};
use mimir_os::stop::{self, Asked};
use mimir_os::{cpus, heap};

const USAGE: &str = "\
Usage of mimir-one:
  -addr string
        address to listen on ($MIMIR_ONE_ADDR) (default \":8080\")
  -dir string
        folder holding model.json and model.mim (default: this program's folder, else the current one) ($MIMIR_ONE_DIR)
  -token string
        when set, questions must send Authorization: Bearer <token> ($MIMIR_ONE_TOKEN)
";

#[derive(Debug, PartialEq, Eq)]
struct Flags {
    addr: String,
    dir: String,
    token: String,
}

/// Reads the flags, each -name value, -name=value or either with two
/// dashes, over the environment's. None asks for help.
fn flags(
    args: impl IntoIterator<Item = String>,
    env: impl Fn(&str) -> Option<String>,
) -> Result<Option<Flags>, String> {
    let var = |name: &str| env(name).filter(|v| !v.is_empty());
    let mut f = Flags {
        addr: var("MIMIR_ONE_ADDR").unwrap_or_else(|| ":8080".into()),
        dir: var("MIMIR_ONE_DIR").unwrap_or_default(),
        token: var("MIMIR_ONE_TOKEN").unwrap_or_default(),
    };
    let mut args = args.into_iter();
    while let Some(arg) = args.next() {
        let Some(flag) = arg.strip_prefix("--").or_else(|| arg.strip_prefix('-')) else {
            return Err(format!("what is {arg}?"));
        };
        let (name, value) = match flag.split_once('=') {
            Some((name, value)) => (name, Some(value.to_owned())),
            None => (flag, None),
        };
        let to = match name {
            "addr" => &mut f.addr,
            "dir" => &mut f.dir,
            "token" => &mut f.token,
            "h" | "help" => return Ok(None),
            _ => return Err(format!("there is no flag -{name}")),
        };
        *to = value
            .or_else(|| args.next())
            .ok_or_else(|| format!("-{name} needs a value"))?;
    }
    if let Some(port) = f.addr.strip_prefix(':') {
        f.addr = format!("0.0.0.0:{port}");
    }
    Ok(Some(f))
}

/// The folder to read the model from: dir when set, else this program's own
/// folder when it holds one, else the current folder.
fn folder(dir: &str) -> PathBuf {
    if !dir.is_empty() {
        return dir.into();
    }
    std::env::current_exe()
        .ok()
        .and_then(|exe| Some(exe.parent()?.to_owned()))
        .filter(|d| d.join(INFO_FILE).exists())
        .unwrap_or_else(|| ".".into())
}

fn run(f: &Flags) -> Result<(), String> {
    let pack = Pack::read(&folder(&f.dir)).map_err(|e| format!("can't read the model: {e}"))?;
    let name = pack.name.clone();
    let app = App::new(pack, &f.token).map_err(|e| format!("can't load the model: {e}"))?;
    let mut config = Config::default();
    config.max_body_size = MAX_QUESTION;
    config.shutdown_grace = Duration::from_secs(10);
    let stop = Shutdown::new();
    let server = serve::free(&f.addr)
        .and_then(Server::bind)
        .map_err(|e| format!("can't listen on {}: {e}", f.addr))?
        .config(config)
        .with_shutdown(stop.clone());
    eprintln!("mimir-one: answering with {name} on {}", f.addr);
    cpus::start_pool().map_err(|e| format!("can't start threads: {e}"))?;
    server
        .serve(|core| {
            if core == 0 {
                kinetio::spawn(stop_on_signal(stop.clone()));
            }
            app.router()
        })
        .map_err(|e| e.to_string())
}

/// Stops on Ctrl-C or SIGTERM: no new connections, and the questions in
/// flight get their answers. A second signal ends it at once.
async fn stop_on_signal(stop: Shutdown) {
    let Ok(mut asked) = Asked::new() else {
        return;
    };
    if asked.again().await.is_ok() {
        stop.shutdown();
    }
    if asked.again().await.is_ok() {
        std::process::exit(1);
    }
}

fn main() -> ExitCode {
    heap::set_up();
    // Before any other thread starts, so that every one leaves them to
    // stop_on_signal.
    if let Err(e) = stop::block() {
        eprintln!("mimir-one: signals: {e}");
        return ExitCode::FAILURE;
    }
    let f = match flags(std::env::args().skip(1), |name| std::env::var(name).ok()) {
        Ok(Some(f)) => f,
        Ok(None) => {
            print!("{USAGE}");
            return ExitCode::SUCCESS;
        }
        Err(why) => {
            eprintln!("mimir-one: {why}\n{USAGE}");
            return ExitCode::from(2);
        }
    };
    match run(&f) {
        Ok(()) => ExitCode::SUCCESS,
        Err(why) => {
            eprintln!("mimir-one: {why}");
            ExitCode::FAILURE
        }
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    fn read(args: &[&str]) -> Result<Option<Flags>, String> {
        flags(args.iter().map(|&a| a.to_owned()), |name| {
            (name == "MIMIR_ONE_TOKEN").then(|| "from env".to_owned())
        })
    }

    #[test]
    fn flags_are_read() {
        let f = read(&[]).unwrap().unwrap();
        assert_eq!(
            (&*f.addr, &*f.dir, &*f.token),
            ("0.0.0.0:8080", "", "from env")
        );
        let f = read(&["-dir", "/app", "--addr=127.0.0.1:9000", "-token="])
            .unwrap()
            .unwrap();
        assert_eq!(
            (&*f.addr, &*f.dir, &*f.token),
            ("127.0.0.1:9000", "/app", "")
        );
        assert_eq!(read(&["-h"]), Ok(None));
        for bad in [&["-port", "1"][..], &["-addr"], &["8080"]] {
            assert!(read(bad).is_err());
        }
    }
}
