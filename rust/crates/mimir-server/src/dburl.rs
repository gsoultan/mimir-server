// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! The PostgreSQL URLs of the settings, as dbio's driver reads them. The versions before 0.8 also took settings for its pool (`pool_max_conns` and the like)
//! and any setting of the database's sessions, which dbio refuses to read in a
//! URL: the first become a [`PoolConfig`], the second go in the `options` a
//! connection starts with.
//!
//! What bounds the connections of a server: the cores that answer calls
//! share what the URL allows ([`Target::per_core`]), and each thread that
//! works beside them holds [`PER_POOL_LEAST`] at most.

use std::time::Duration;

use dbio_postgres::PoolConfig;

use crate::flags::parse_duration;
use crate::gourl::{self, Url};

/// The most connections the calls of a server hold open, when the URL names
/// no other number. The cores share it out.
const MAX_CONNS: usize = 16;

/// The most a URL can ask for: PostgreSQL slows down long before, and a
/// pool sets room aside for all it may hold.
const MAX_CONNS_ASKED: usize = 10_000;

/// The fewest connections a pool may hold, so that whoever holds one can
/// still get another.
const PER_POOL_LEAST: usize = 2;

const MAX_LIFETIME: Duration = Duration::from_secs(60 * 60);
const IDLE_TIMEOUT: Duration = Duration::from_secs(5 * 60);
const CONNECT_TIMEOUT_SECS: &str = "10";

/// How long a database that was asked something may stay silent. A
/// connection cut off without a word, as when its machine goes, would
/// otherwise be waited on for good.
const IO_TIMEOUT: Duration = Duration::from_secs(120);

/// The least a URL may set for it.
const IO_TIMEOUT_LEAST: Duration = Duration::from_secs(1);

const APPLICATION: &str = "mimir-server";

/// The settings dbio's driver reads in a URL itself.
const DRIVER: [&str; 22] = [
    "host",
    "port",
    "user",
    "password",
    "dbname",
    "application_name",
    "fallback_application_name",
    "krbsrvname",
    "max_protocol_version",
    "min_protocol_version",
    "gsslib",
    "gssencmode",
    "replication",
    "sslmode",
    "channel_binding",
    "sslrootcert",
    "sslcert",
    "sslkey",
    "connect_timeout",
    "statement_cache_capacity",
    "target_session_attrs",
    "load_balance_hosts",
];

/// A database to connect to, as the driver takes it.
#[derive(Clone, Debug)]
pub struct Target {
    pub url: String,
    /// The pool's limits for all cores that answer calls.
    pub pool: PoolConfig,
    /// How long one read or write may take. The driver doesn't read it in
    /// a URL, so whoever opens a connection says it.
    pub io_timeout: Duration,
}

impl Target {
    /// Reads a URL.
    pub fn parse(raw: &str) -> Result<Target, String> {
        let raw = raw.trim();
        let url = gourl::parse(raw)?;
        if url.scheme != "postgres" && url.scheme != "postgresql" {
            return Err("not a PostgreSQL URL".to_owned());
        }
        let bare = raw.split('#').next().unwrap_or(raw);
        let bare = bare.split('?').next().unwrap_or(bare);
        let mut to = Target {
            url: String::new(),
            pool: PoolConfig {
                max_size: MAX_CONNS,
                acquire_timeout: Duration::from_secs(30),
                max_lifetime: Some(MAX_LIFETIME),
                idle_timeout: Some(IDLE_TIMEOUT),
            },
            io_timeout: IO_TIMEOUT,
        };
        let query = settings(&url, &mut to)?;
        to.url = format!("{bare}?{query}");
        Ok(to)
    }

    /// The pool's limits for one of `cores` cores that answer calls. All of
    /// them together stay within what the URL allows, unless that is less
    /// than [`PER_POOL_LEAST`] for each.
    pub fn per_core(&self, cores: usize) -> PoolConfig {
        self.pool_of(self.pool.max_size / cores.max(1))
    }

    /// The pool's limits for a thread that works beside them.
    pub fn beside(&self) -> PoolConfig {
        self.pool_of(PER_POOL_LEAST)
    }

    fn pool_of(&self, most: usize) -> PoolConfig {
        PoolConfig {
            max_size: most.max(PER_POOL_LEAST),
            ..self.pool.clone()
        }
    }
}

/// The URL's query for the driver, with the settings that are ours to keep
/// taken out of it into `to`.
fn settings(url: &Url, to: &mut Target) -> Result<String, String> {
    let mut kept: Vec<(String, String)> = Vec::new();
    let mut options = String::new();
    for (key, value) in url.query() {
        if key.starts_with("pool_") {
            pool_setting(to, &key, &value)?;
        } else if key == "options" {
            push_option(&mut options, &value);
        } else if DRIVER.contains(&key.as_str()) {
            kept.push((key, value));
        } else {
            // A session's own setting, such as search_path.
            push_option(&mut options, &format!("-c {}", session(&key, &value)));
        }
    }
    let mut unless_set = |key: &str, value: &str| {
        if !kept.iter().any(|(k, _)| k == key) {
            kept.push((key.to_owned(), value.to_owned()));
        }
    };
    unless_set("connect_timeout", CONNECT_TIMEOUT_SECS);
    unless_set("application_name", APPLICATION);
    if !options.is_empty() {
        kept.push(("options".to_owned(), options));
    }
    let pairs: Vec<String> = kept
        .iter()
        // The driver reads %20, not +, as a space.
        .map(|(k, v)| {
            format!(
                "{}={}",
                gourl::query_escape(k),
                gourl::query_escape(v).replace('+', "%20")
            )
        })
        .collect();
    Ok(pairs.join("&"))
}

fn push_option(options: &mut String, more: &str) {
    if !options.is_empty() {
        options.push(' ');
    }
    options.push_str(more);
}

/// `key=value` as the server splits `options`: a space or a backslash in
/// it needs a backslash.
fn session(key: &str, value: &str) -> String {
    format!("{key}={value}")
        .replace('\\', "\\\\")
        .replace(' ', "\\ ")
}

/// One of Go's `pool_*` settings, or `pool_io_timeout`, which Go didn't
/// have: it gave each call a deadline.
fn pool_setting(to: &mut Target, key: &str, value: &str) -> Result<(), String> {
    let time = || parse_duration(value).ok_or_else(|| format!("{key}: not a time such as 5m"));
    match key {
        "pool_max_conns" => {
            let asked = value.parse().ok().filter(|n: &usize| *n > 0);
            let asked = asked.ok_or_else(|| format!("{key}: not a number of at least 1"))?;
            to.pool.max_size = asked.min(MAX_CONNS_ASKED);
        }
        "pool_max_conn_lifetime" => to.pool.max_lifetime = Some(time()?),
        "pool_max_conn_idle_time" => to.pool.idle_timeout = Some(time()?),
        "pool_io_timeout" => {
            to.io_timeout = Some(time()?)
                .filter(|t| *t >= IO_TIMEOUT_LEAST)
                .ok_or_else(|| format!("{key}: not a time of at least a second, such as 5m"))?;
        }
        // A pool here opens connections as they are asked for and checks
        // them as they are lent, so these have nothing to set.
        "pool_min_conns"
        | "pool_min_idle_conns"
        | "pool_health_check_period"
        | "pool_max_conn_lifetime_jitter" => {}
        _ => return Err(format!("unknown connection setting {key:?}")),
    }
    Ok(())
}

/// The URL without its password and settings, for logs and screens.
pub fn redact(raw: &str) -> String {
    let Ok(url) = gourl::parse(raw) else {
        return "(database)".to_owned();
    };
    if url.scheme.is_empty() {
        return "(database)".to_owned();
    }
    if !url.opaque.is_empty() {
        return format!("{}:{}", url.scheme, url.opaque);
    }
    let user = match &url.user {
        Some((user, Some(_))) => format!("{}@", gourl::user_password(user, "xxxxx")),
        Some((user, None)) => format!("{}@", gourl::escape(user, gourl::Mode::UserPassword)),
        None => String::new(),
    };
    format!(
        "{}://{user}{}{}",
        url.scheme,
        url.host,
        gourl::escape(&url.path, gourl::Mode::Path)
    )
}

/// `msg` without the password in `raw`, for errors shown or logged.
pub fn scrub(msg: &str, raw: &str) -> String {
    let Ok(url) = gourl::parse(raw) else {
        return msg.to_owned();
    };
    let Some((_, Some(password))) = url.user else {
        return msg.to_owned();
    };
    if password.is_empty() {
        return msg.to_owned();
    }
    msg.replace(&password, "xxxxx")
        .replace(&gourl::query_escape(&password), "xxxxx")
        .replace(&gourl::path_escape(&password), "xxxxx")
}

/// Refuses what isn't a PostgreSQL URL, with an error fit to show.
pub fn check(raw: &str, what: &str) -> Result<(), String> {
    let good = gourl::parse(raw.trim()).is_ok_and(|url| {
        (url.scheme == "postgres" || url.scheme == "postgresql")
            && (!url.host.is_empty()
                || url
                    .query()
                    .iter()
                    .any(|(k, v)| k == "host" && !v.is_empty()))
    });
    if good {
        return Ok(());
    }
    Err(format!(
        "The {what} must be a PostgreSQL URL, such as postgres://mimir:secret@localhost:5432/mimir."
    ))
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
mod tests {
    use super::*;

    fn target(raw: &str) -> Target {
        Target::parse(raw).unwrap()
    }

    #[test]
    fn a_plain_url_gets_go_s_defaults() {
        let t = target("postgres://u:p%40ss@db:5432/mimir");
        assert_eq!(
            t.url,
            "postgres://u:p%40ss@db:5432/mimir?connect_timeout=10&application_name=mimir-server"
        );
        assert_eq!(t.pool.max_size, 16);
        assert_eq!(t.pool.max_lifetime, Some(MAX_LIFETIME));
        assert_eq!(t.per_core(4).max_size, 4);
        assert_eq!(t.per_core(64).max_size, 2);
        assert_eq!(t.per_core(0).max_size, 16);
        assert_eq!(t.io_timeout, Duration::from_secs(120));
    }

    #[test]
    fn the_cores_together_stay_within_the_limit() {
        for asked in [4, 10, 16, 33] {
            let t = target(&format!("postgres://db/m?pool_max_conns={asked}"));
            for cores in 1..=asked / PER_POOL_LEAST {
                let each = t.per_core(cores).max_size;
                assert!(
                    each * cores <= asked,
                    "{cores} cores hold {each} of {asked}"
                );
                assert!((each + 1) * cores > asked, "{cores} cores hold only {each}");
            }
            // The threads beside them don't get more for it.
            assert_eq!(t.beside().max_size, 2);
        }
        // Each keeps the two a call may need at once.
        let few = target("postgres://db/m?pool_max_conns=1");
        assert_eq!((few.per_core(2).max_size, few.beside().max_size), (2, 2));
        let many = target("postgres://db/m?pool_max_conns=18446744073709551615");
        assert_eq!(many.per_core(1).max_size, MAX_CONNS_ASKED);
    }

    #[test]
    fn how_long_a_silent_database_is_waited_for_can_be_set() {
        let t = target("postgres://db/m?pool_io_timeout=5m&connect_timeout=3");
        assert_eq!(t.io_timeout, Duration::from_secs(300));
        assert_eq!(
            t.url,
            "postgres://db/m?connect_timeout=3&application_name=mimir-server"
        );
        // None at all, or next to none, would hang or break every call.
        for bad in ["0", "999ms", "-1s", "soon", ""] {
            let why = Target::parse(&format!("postgres://db/m?pool_io_timeout={bad}"));
            assert!(why.unwrap_err().starts_with("pool_io_timeout: not a time"));
        }
    }

    #[test]
    fn pool_settings_leave_the_url() {
        let t = target(
            "postgres://db/m?pool_max_conns=40&sslmode=disable&pool_max_conn_lifetime=30m&pool_min_conns=2&connect_timeout=3",
        );
        assert_eq!(
            t.url,
            "postgres://db/m?sslmode=disable&connect_timeout=3&application_name=mimir-server"
        );
        assert_eq!(t.pool.max_size, 40);
        assert_eq!(t.pool.max_lifetime, Some(Duration::from_secs(1800)));
        for bad in ["pool_max_conns=0", "pool_max_conn_lifetime=x", "pool_x=1"] {
            assert!(Target::parse(&format!("postgres://db/m?{bad}")).is_err());
        }
    }

    #[test]
    fn session_settings_become_options() {
        let t = target("postgres://db/m?search_path=a b&options=-c%20x%3D1&application_name=me");
        assert_eq!(
            t.url,
            "postgres://db/m?application_name=me&connect_timeout=10&options=-c%20search_path%3Da%5C%20b%20-c%20x%3D1"
        );
        assert!(Target::parse("mysql://db/m").is_err());
        assert!(Target::parse("").is_err());
    }

    #[test]
    fn passwords_stay_out_of_logs() {
        assert_eq!(
            redact("postgres://mimir:s%2Fcret@db:5432/mimir?sslmode=disable"),
            "postgres://mimir:xxxxx@db:5432/mimir"
        );
        assert_eq!(redact("postgres://mimir@db/x"), "postgres://mimir@db/x");
        assert_eq!(redact("host=db password=x"), "(database)");
        assert_eq!(redact(":bad"), "(database)");
        let url = "postgres://u:s%2Fcret@db/m";
        assert_eq!(
            scrub("bad s/cret and s%2Fcret here", url),
            "bad xxxxx and xxxxx here"
        );
        assert_eq!(scrub("same", "postgres://db/m"), "same");
    }

    #[test]
    fn only_postgresql_urls_pass() {
        for good in [
            "postgres://a@b/c",
            " postgresql://b ",
            "postgres:///db?host=/tmp",
        ] {
            assert!(check(good, "database URL").is_ok(), "{good}");
        }
        for bad in ["", "mysql://a/b", "postgres:///db", "a b"] {
            assert_eq!(
                check(bad, "database URL").unwrap_err(),
                "The database URL must be a PostgreSQL URL, such as postgres://mimir:secret@localhost:5432/mimir."
            );
        }
    }
}
