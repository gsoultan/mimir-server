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
  --log-database-url URL
                        the audit log's database, when the Go server keeps it apart from
                        the main one ($MIMIR_LOG_DATABASE_URL; default the main one)
  --upstream URL        the Go mimir-server this one stands in front of, such as
                        http://127.0.0.1:8081: every call not served here yet goes to it,
                        over HTTP/2 without TLS ($MIMIR_UPSTREAM)
  --web-dir DIR         the built web app to serve ($MIMIR_WEB_DIR; default web/dist)
  --trusted-proxies LIST
                        comma-separated addresses and CIDR ranges of reverse proxies whose
                        X-Forwarded-For and X-Forwarded-Proto headers to believe, such as
                        10.0.0.0/8,127.0.0.1; by default no one's are ($MIMIR_TRUSTED_PROXIES)
  --data DIR            the Go server's data folder, where it keeps secret.key (default ./data)
  --secret-key-file FILE
                        the key the Go server seals stored secrets with, when it isn't the
                        data folder's ($MIMIR_SECRET_KEY_FILE); $MIMIR_SECRET_KEY, the key
                        itself, comes first
  --allow-private-webhooks
                        let webhooks point at local and private addresses (for development)
  --role ROLE           the Go server's -role: standalone (the default), console or worker;
                        some calls go to the Go server when it leaves models to workers
  --max-uploads N       how many dataset and model uploads to read at once; each is held in
                        memory, so more are refused until one finishes ($MIMIR_MAX_UPLOADS;
                        default 4)
  --help                show this
";

/// The server's settings.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Config {
    /// Where to listen, as a socket address (`:8080` becomes `0.0.0.0:8080`).
    pub addr: String,
    /// The database for the server's records, if one is set.
    pub database_url: Option<String>,
    /// A second database for the audit log, if the Go server keeps it
    /// apart from the main one.
    pub log_database_url: Option<String>,
    /// The Go server's base URL, if this one stands in front of it.
    pub upstream: Option<String>,
    /// Where the built web app is.
    pub web_dir: String,
    /// The reverse proxies whose forwarding headers are believed, unparsed.
    pub trusted_proxies: String,
    /// The Go server's data folder.
    pub data: String,
    /// The file holding the key stored secrets are sealed with, if set.
    pub secret_key_file: Option<String>,
    /// Whether webhooks may point at local and private addresses.
    pub allow_private_webhooks: bool,
    /// The Go server's `-role`.
    pub role: String,
    /// How many uploads are read at once: Go's `-max-uploads`.
    pub max_uploads: usize,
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
    /// A flag whose value isn't of its kind, such as a number.
    Invalid(String, String),
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Error::Help => f.write_str("help asked for"),
            Error::Unknown(flag) => write!(f, "unknown flag {flag}"),
            Error::Missing(flag) => write!(f, "{flag} needs a value"),
            Error::Invalid(flag, value) => write!(f, "invalid value {value:?} for {flag}"),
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
        let mut log_database_url = None;
        let mut upstream = None;
        let mut web_dir = None;
        let mut trusted_proxies = None;
        let mut data = None;
        let mut secret_key_file = None;
        let mut allow_private_webhooks = false;
        let mut role = None;
        let mut max_uploads = None;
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
            // A switch, as Go's boolean flags: bare, or =true / =false.
            if name == "allow-private-webhooks" {
                allow_private_webhooks = match inline.as_deref() {
                    None | Some("true" | "1" | "t" | "T" | "TRUE" | "True") => true,
                    Some("false" | "0" | "f" | "F" | "FALSE" | "False") => false,
                    Some(_) => return Err(Error::Unknown(arg)),
                };
                continue;
            }
            let slot = match name {
                "h" | "help" => return Err(Error::Help),
                "addr" => &mut addr,
                "database-url" => &mut database_url,
                "log-database-url" => &mut log_database_url,
                "upstream" => &mut upstream,
                "web-dir" => &mut web_dir,
                "trusted-proxies" => &mut trusted_proxies,
                "data" => &mut data,
                "secret-key-file" => &mut secret_key_file,
                "role" => &mut role,
                "max-uploads" => &mut max_uploads,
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
        let log_database_url = log_database_url
            .or_else(|| env("MIMIR_LOG_DATABASE_URL"))
            .filter(|v| !v.is_empty());
        let upstream = upstream
            .or_else(|| env("MIMIR_UPSTREAM"))
            .filter(|v| !v.is_empty());
        let web_dir = web_dir
            .or_else(|| env("MIMIR_WEB_DIR").filter(|v| !v.is_empty()))
            .unwrap_or_else(|| "web/dist".to_owned());
        let trusted_proxies = trusted_proxies
            .or_else(|| env("MIMIR_TRUSTED_PROXIES"))
            .unwrap_or_default();
        let data = data.unwrap_or_else(|| "./data".to_owned());
        let secret_key_file = secret_key_file
            .or_else(|| env("MIMIR_SECRET_KEY_FILE"))
            .filter(|v| !v.is_empty());
        // Go's flag.Int, else its env.int (a whole number, not negative);
        // the gate takes zero or less as its default.
        let max_uploads = match (max_uploads, env("MIMIR_MAX_UPLOADS")) {
            (Some(v), _) => match v.parse::<i64>() {
                Ok(n) => n,
                Err(_) => return Err(Error::Invalid("-max-uploads".to_owned(), v)),
            },
            (None, Some(v)) if !v.is_empty() => match v.parse::<i64>() {
                Ok(n) if n >= 0 => n,
                _ => return Err(Error::Invalid("$MIMIR_MAX_UPLOADS".to_owned(), v)),
            },
            _ => 0,
        };
        let max_uploads = match usize::try_from(max_uploads) {
            Ok(n) if n > 0 => n,
            _ => crate::uploads::DEFAULT_MAX_UPLOADS,
        };
        Ok(Config {
            addr: socket_addr(&addr),
            database_url,
            log_database_url,
            upstream,
            web_dir,
            trusted_proxies,
            data,
            secret_key_file,
            allow_private_webhooks,
            role: role.unwrap_or_else(|| "standalone".to_owned()),
            max_uploads,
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
                database_url: None,
                log_database_url: None,
                upstream: None,
                web_dir: "web/dist".into(),
                trusted_proxies: String::new(),
                data: "./data".into(),
                secret_key_file: None,
                allow_private_webhooks: false,
                role: "standalone".into(),
                max_uploads: 4,
            })
        );
    }

    #[test]
    fn flags_come_before_the_environment() {
        let env = |name: &str| match name {
            "MIMIR_ADDR" => Some("127.0.0.1:9000".to_owned()),
            "MIMIR_DATABASE_URL" => Some("postgres://env/db".to_owned()),
            "MIMIR_LOG_DATABASE_URL" => Some("postgres://env/log".to_owned()),
            "MIMIR_UPSTREAM" => Some("http://127.0.0.1:8081".to_owned()),
            "MIMIR_WEB_DIR" => Some("/srv/web".to_owned()),
            "MIMIR_TRUSTED_PROXIES" => Some("10.0.0.0/8".to_owned()),
            "MIMIR_SECRET_KEY_FILE" => Some("/etc/mimir/key".to_owned()),
            _ => None,
        };
        let cfg = Config::parse(args(&["-addr", ":7000"]), env);
        assert_eq!(
            cfg,
            Ok(Config {
                addr: "0.0.0.0:7000".into(),
                database_url: Some("postgres://env/db".into()),
                log_database_url: Some("postgres://env/log".into()),
                upstream: Some("http://127.0.0.1:8081".into()),
                web_dir: "/srv/web".into(),
                trusted_proxies: "10.0.0.0/8".into(),
                data: "./data".into(),
                secret_key_file: Some("/etc/mimir/key".into()),
                allow_private_webhooks: false,
                role: "standalone".into(),
                max_uploads: 4,
            })
        );
        let cfg = Config::parse(args(&["--database-url=postgres://flag/db"]), env);
        assert_eq!(
            cfg,
            Ok(Config {
                addr: "127.0.0.1:9000".into(),
                database_url: Some("postgres://flag/db".into()),
                log_database_url: Some("postgres://env/log".into()),
                upstream: Some("http://127.0.0.1:8081".into()),
                web_dir: "/srv/web".into(),
                trusted_proxies: "10.0.0.0/8".into(),
                data: "./data".into(),
                secret_key_file: Some("/etc/mimir/key".into()),
                allow_private_webhooks: false,
                role: "standalone".into(),
                max_uploads: 4,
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

    #[test]
    fn switches_as_go_reads_them() {
        let on = |list: &[&str]| {
            Config::parse(args(list), |_| None).map(|c| (c.allow_private_webhooks, c.addr))
        };
        assert_eq!(
            on(&["--allow-private-webhooks", "--addr", ":1"]),
            Ok((true, "0.0.0.0:1".into()))
        );
        assert_eq!(
            on(&["-allow-private-webhooks=false"]),
            Ok((false, "0.0.0.0:8080".into()))
        );
        assert_eq!(
            on(&["-allow-private-webhooks=maybe"]),
            Err(Error::Unknown("-allow-private-webhooks=maybe".into()))
        );
    }

    #[test]
    fn max_uploads_as_go_reads_it() {
        let none = |_: &str| None;
        let of = |a: &[&str]| Config::parse(args(a), none).map(|c| c.max_uploads);
        assert_eq!(of(&[]), Ok(4));
        assert_eq!(of(&["-max-uploads", "9"]), Ok(9));
        assert_eq!(of(&["-max-uploads=0"]), Ok(4));
        assert_eq!(of(&["-max-uploads=-2"]), Ok(4));
        assert_eq!(
            of(&["-max-uploads=x"]),
            Err(Error::Invalid("-max-uploads".into(), "x".into()))
        );
        let env =
            |v: &'static str| move |name: &str| (name == "MIMIR_MAX_UPLOADS").then(|| v.to_owned());
        assert_eq!(
            Config::parse(args(&[]), env("7")).map(|c| c.max_uploads),
            Ok(7)
        );
        assert_eq!(
            Config::parse(args(&[]), env("-1")).map(|c| c.max_uploads),
            Err(Error::Invalid("$MIMIR_MAX_UPLOADS".into(), "-1".into()))
        );
        assert_eq!(
            Config::parse(args(&["-max-uploads", "2"]), env("x")).map(|c| c.max_uploads),
            Ok(2)
        );
    }
}
