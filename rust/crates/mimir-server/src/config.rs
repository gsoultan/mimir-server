// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! Settings, from flags first and environment variables second, with the
//! Go server's names and defaults.

use std::fmt;

/// What `--help` prints.
pub const USAGE: &str = "\
usage: mimir-server-rs [flags]

  --addr ADDR           address to listen on, such as :8080 for every interface
                        or 127.0.0.1:8080 for this machine only ($MIMIR_ADDR; default :8080)
  --database-url URL    the PostgreSQL database for the server's own records, such as
                        postgres://mimir:secret@localhost:5432/mimir ($MIMIR_DATABASE_URL)
  --help                show this
";

/// The server's settings.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Config {
    /// Where to listen, as a socket address (`:8080` becomes `0.0.0.0:8080`).
    pub addr: String,
    /// The database for the server's records, if one is set.
    pub database_url: Option<String>,
}

/// Why the settings could not be read.
#[derive(Debug, PartialEq, Eq)]
pub enum Error {
    /// `--help` was asked for.
    Help,
    /// A flag this server does not know.
    Unknown(String),
    /// A flag given without its value.
    Missing(String),
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Error::Help => f.write_str("help asked for"),
            Error::Unknown(flag) => write!(f, "unknown flag {flag}"),
            Error::Missing(flag) => write!(f, "{flag} needs a value"),
        }
    }
}

impl Config {
    /// Reads the flags in `args`, falling back on the environment.
    pub fn from_env_and_args(args: impl IntoIterator<Item = String>) -> Result<Config, Error> {
        Config::parse(args, |name| std::env::var(name).ok())
    }

    fn parse(
        args: impl IntoIterator<Item = String>,
        env: impl Fn(&str) -> Option<String>,
    ) -> Result<Config, Error> {
        let mut addr = None;
        let mut database_url = None;
        let mut args = args.into_iter();
        while let Some(arg) = args.next() {
            // Go's flag package takes -flag and --flag, and -flag=value.
            let flag = arg.trim_start_matches('-');
            if flag.len() == arg.len() {
                return Err(Error::Unknown(arg));
            }
            let (name, inline) = match flag.split_once('=') {
                Some((name, value)) => (name, Some(value.to_owned())),
                None => (flag, None),
            };
            let slot = match name {
                "h" | "help" => return Err(Error::Help),
                "addr" => &mut addr,
                "database-url" => &mut database_url,
                _ => return Err(Error::Unknown(arg)),
            };
            let value = match inline {
                Some(value) => value,
                None => args.next().ok_or_else(|| Error::Missing(arg.clone()))?,
            };
            *slot = Some(value);
        }
        let addr = addr
            .or_else(|| env("MIMIR_ADDR").filter(|v| !v.is_empty()))
            .unwrap_or_else(|| ":8080".to_owned());
        let database_url = database_url
            .or_else(|| env("MIMIR_DATABASE_URL"))
            .filter(|v| !v.is_empty());
        Ok(Config {
            addr: socket_addr(&addr),
            database_url,
        })
    }
}

/// Go's `:8080` means every interface; a Rust socket address needs the host.
fn socket_addr(addr: &str) -> String {
    match addr.strip_prefix(':') {
        Some(port) => format!("0.0.0.0:{port}"),
        None => addr.to_owned(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(list: &[&str]) -> Vec<String> {
        list.iter().map(|s| (*s).to_owned()).collect()
    }

    #[test]
    fn defaults() {
        let cfg = Config::parse(args(&[]), |_| None);
        assert_eq!(
            cfg,
            Ok(Config {
                addr: "0.0.0.0:8080".into(),
                database_url: None
            })
        );
    }

    #[test]
    fn flags_come_before_the_environment() {
        let env = |name: &str| match name {
            "MIMIR_ADDR" => Some("127.0.0.1:9000".to_owned()),
            "MIMIR_DATABASE_URL" => Some("postgres://env/db".to_owned()),
            _ => None,
        };
        let cfg = Config::parse(args(&["-addr", ":7000"]), env);
        assert_eq!(
            cfg,
            Ok(Config {
                addr: "0.0.0.0:7000".into(),
                database_url: Some("postgres://env/db".into())
            })
        );
        let cfg = Config::parse(args(&["--database-url=postgres://flag/db"]), env);
        assert_eq!(
            cfg,
            Ok(Config {
                addr: "127.0.0.1:9000".into(),
                database_url: Some("postgres://flag/db".into())
            })
        );
    }

    #[test]
    fn bad_flags() {
        assert_eq!(
            Config::parse(args(&["--nope"]), |_| None),
            Err(Error::Unknown("--nope".into()))
        );
        assert_eq!(
            Config::parse(args(&["--addr"]), |_| None),
            Err(Error::Missing("--addr".into()))
        );
        assert_eq!(
            Config::parse(args(&["stray"]), |_| None),
            Err(Error::Unknown("stray".into()))
        );
        assert_eq!(Config::parse(args(&["-help"]), |_| None), Err(Error::Help));
    }
}
