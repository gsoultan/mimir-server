// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! The server's own database and files, which a connection may not point
//! at: they hold password hashes and sessions. Go's `checkSource`, with
//! `store.IsOwnDatabase` and `sqlitePath`.

use std::collections::HashMap;
use std::net::{IpAddr, Ipv6Addr, ToSocketAddrs};
use std::path::{Component, Path, PathBuf};

use crate::gourl;

/// Where a PostgreSQL connection string leads: the first host, its port and
/// the database, as caduceus's `wire.ParseConfig` reads them, environment
/// defaults included. `None` when it doesn't read.
pub fn pg_target(dsn: &str) -> Option<(String, u16, String)> {
    let mut settings = if dsn.starts_with("postgres://") || dsn.starts_with("postgresql://") {
        pg_url(dsn)?
    } else {
        pg_keywords(dsn)?
    };
    for (env, key) in [
        ("PGHOST", "host"),
        ("PGPORT", "port"),
        ("PGDATABASE", "dbname"),
        ("PGUSER", "user"),
        ("PGHOSTADDR", "hostaddr"),
    ] {
        if !settings.contains_key(key) {
            if let Ok(v) = std::env::var(env) {
                settings.insert(key.to_owned(), v);
            }
        }
    }
    let get = |k: &str| settings.get(k).cloned().unwrap_or_default();
    let mut hosts: Vec<String> = get("host").split(',').map(str::to_owned).collect();
    let ports: Vec<String> = get("port").split(',').map(str::to_owned).collect();
    let addr_text = get("hostaddr");
    let mut addrs = vec![String::new(); hosts.len()];
    if !addr_text.is_empty() {
        addrs = addr_text.split(',').map(str::to_owned).collect();
        if hosts.len() == 1 && hosts[0].is_empty() {
            hosts = vec![String::new(); addrs.len()];
        }
        if addrs.len() != hosts.len()
            || addrs
                .iter()
                .any(|a| !a.is_empty() && a.parse::<std::net::IpAddr>().is_err())
        {
            return None;
        }
    }
    if ports.len() != 1 && ports.len() != hosts.len() {
        return None;
    }
    let port_text = ports.first()?;
    let port = if port_text.is_empty() {
        5432
    } else {
        match port_text.parse::<u16>() {
            Ok(p) if p != 0 && port_text.bytes().all(|b| b.is_ascii_digit()) => p,
            _ => return None,
        }
    };
    let host = match (hosts.first()?.as_str(), addrs.first()?.as_str()) {
        ("", "") => "localhost".to_owned(),
        ("", a) => a.to_owned(),
        (h, _) => h.to_owned(),
    };
    let mut user = get("user");
    if user.is_empty() {
        user = std::env::var("USER")
            .or_else(|_| std::env::var("LOGNAME"))
            .ok()?;
    }
    let mut database = get("dbname");
    if database.is_empty() {
        database = user;
    }
    Some((host, port, database))
}

fn pg_url(text: &str) -> Option<HashMap<String, String>> {
    // caduceus cuts the hosts out first: url.Parse refuses several.
    let (scheme, rest) = text.split_once("://")?;
    let end = rest.find(['/', '?']).unwrap_or(rest.len());
    let authority = &rest[..end];
    let at = authority.rfind('@').map_or(0, |i| i + 1);
    let host_part = &authority[at..];
    let without = format!("{scheme}://{}{}", &authority[..at], &rest[end..]);
    let parsed = gourl::parse(&without).ok()?;
    let mut settings = HashMap::new();
    if let Some((user, password)) = parsed.user.clone() {
        settings.insert("user".to_owned(), user);
        if let Some(p) = password {
            settings.insert("password".to_owned(), p);
        }
    }
    if !host_part.is_empty() {
        let mut hosts = Vec::new();
        let mut ports = Vec::new();
        for part in host_part.split(',') {
            let (host, port) = match part.strip_prefix('[') {
                Some(rest) => {
                    let (h, p) = rest.split_once(']').unwrap_or((rest, ""));
                    (h, p.strip_prefix(':').unwrap_or(p))
                }
                None => part.split_once(':').unwrap_or((part, "")),
            };
            hosts.push(gourl::path_unescape(host).unwrap_or_else(|_| host.to_owned()));
            ports.push(port.to_owned());
        }
        let hosts = hosts.join(",");
        let ports = ports.join(",");
        if !hosts.is_empty() {
            settings.insert("host".to_owned(), hosts);
            if !ports.trim_matches(',').is_empty() {
                settings.insert("port".to_owned(), ports);
            }
        }
    }
    let database = parsed.path.strip_prefix('/').unwrap_or(&parsed.path);
    if !database.is_empty() {
        settings.insert("dbname".to_owned(), database.to_owned());
    }
    for (k, v) in parsed.query() {
        settings.insert(k, v);
    }
    Some(settings)
}

fn pg_keywords(text: &str) -> Option<HashMap<String, String>> {
    let mut settings = HashMap::new();
    let ws = |c: char| matches!(c, ' ' | '\t' | '\n' | '\r');
    let mut text = text.trim();
    while !text.is_empty() {
        let equals = text.find('=')?;
        if equals == 0 {
            return None;
        }
        let key = text[..equals].trim().to_owned();
        let rest = text[equals + 1..].trim_start_matches(ws);
        let quoted = rest.starts_with('\'');
        let rest = if quoted { &rest[1..] } else { rest };
        let mut value = Vec::new();
        let b = rest.as_bytes();
        let mut i = 0;
        let mut end = None;
        while i < b.len() {
            let c = b[i];
            if c == b'\\' && i + 1 < b.len() {
                i += 1;
                value.push(b[i]);
            } else if quoted && c == b'\'' {
                end = Some(i + 1);
                break;
            } else if !quoted && matches!(c, b' ' | b'\t' | b'\n' | b'\r') {
                end = Some(i);
                break;
            } else {
                value.push(c);
            }
            i += 1;
        }
        if quoted && end.is_none() {
            return None;
        }
        settings.insert(key, String::from_utf8_lossy(&value).into_owned());
        text = rest[end.unwrap_or(b.len())..].trim();
    }
    Some(settings)
}

/// Go's `sameHost`: the loopback names and a local socket directory are
/// one machine.
fn same_host(a: &str, b: &str) -> bool {
    let local = |h: &str| matches!(h, "localhost" | "127.0.0.1" | "::1") || h.starts_with('/');
    a.eq_ignore_ascii_case(b) || (local(a) && local(b))
}

/// Go's `IsOwnDatabase`: whether `theirs` opens the database at `ours`.
pub fn is_own_database(ours: &str, theirs: &str) -> bool {
    let (Some(t), Some(o)) = (pg_target(theirs), pg_target(ours)) else {
        return false;
    };
    t.2 == o.2 && t.1 == o.1 && same_host(&t.0, &o.0)
}

/// The server's own PostgreSQL database, judged by the address a
/// connection actually reached (Go's `RefuseOwnDatabase`): a fallback
/// host, a resolved name or another spelling of this machine (127.0.0.2, a
/// socket, the machine's own address) reaches the same answer as the name
/// in our own URL. Another database on the same server is fine.
pub struct OwnDatabase {
    database: String,
    ends: Vec<dbio_postgres::Host>,
}

/// What [`OwnDatabase::reached`] refuses with.
pub const OWN_DATABASE: &str = "that is this server's own database; point at another database";

impl OwnDatabase {
    /// Ours, from the URL the server keeps its records at.
    pub fn new(url: &str) -> Option<OwnDatabase> {
        let (_, _, database) = pg_target(url)?;
        let cfg: dbio_postgres::Config = url.parse().ok()?;
        Some(OwnDatabase {
            database,
            ends: cfg.hosts().to_vec(),
        })
    }

    /// Whether a connection that reached `database` at `ip` (`None`: a
    /// socket) and `port` is ours.
    pub fn reached(&self, ip: Option<IpAddr>, port: u16, database: &str) -> bool {
        if database != self.database {
            return false;
        }
        let ip = ip.map(unmap);
        for end in &self.ends {
            let (host, end_port, mut local) = match end {
                dbio_postgres::Host::Tcp(h, p) => (h.as_str(), *p, false),
                dbio_postgres::Host::Unix(_, p) => ("", *p, true),
            };
            if end_port != port {
                continue;
            }
            if !local {
                let addrs: Vec<IpAddr> = match host.parse::<IpAddr>() {
                    Ok(a) => vec![a],
                    Err(_) => (host, end_port)
                        .to_socket_addrs()
                        .map(|a| a.map(|s| s.ip()).collect())
                        .unwrap_or_default(),
                };
                for a in addrs {
                    let a = unmap(a);
                    if Some(a) == ip {
                        return true;
                    }
                    local = local || on_this_machine(a);
                }
            }
            // Our database is on this machine: so is anything reached
            // through a socket or at one of this machine's own addresses.
            if local && ip.is_none_or(on_this_machine) {
                return true;
            }
        }
        false
    }
}

fn unmap(a: IpAddr) -> IpAddr {
    match a {
        IpAddr::V6(v) => v.to_ipv4_mapped().map_or(a, IpAddr::V4),
        v4 => v4,
    }
}

/// Go's `onThisMachine`: loopback, the unspecified address, or one of this
/// machine's interface addresses.
pub fn on_this_machine(ip: IpAddr) -> bool {
    ip.is_loopback()
        || ip.is_unspecified()
        || interface_addrs().contains(&ip)
        || (!cfg!(target_os = "linux") && mimir_os::machine::has_address(ip))
}

/// This machine's own addresses, as Linux lists them: the local routes of
/// /proc/net/fib_trie and the addresses in /proc/net/if_inet6. Other
/// systems have neither.
fn interface_addrs() -> Vec<IpAddr> {
    let mut out = Vec::new();
    if let Ok(trie) = std::fs::read_to_string("/proc/net/fib_trie") {
        let mut last: Option<IpAddr> = None;
        for line in trie.lines() {
            let t = line.trim_start();
            if let Some(rest) = t.strip_prefix("|-- ") {
                last = rest.trim().parse().ok();
            } else if t.starts_with("/32 host LOCAL") {
                if let Some(a) = last {
                    if !out.contains(&a) {
                        out.push(a);
                    }
                }
            }
        }
    }
    if let Ok(v6) = std::fs::read_to_string("/proc/net/if_inet6") {
        for line in v6.lines() {
            let Some(hex) = line.split_whitespace().next() else {
                continue;
            };
            if hex.len() != 32 {
                continue;
            }
            let mut b = [0u8; 16];
            let ok = b.iter_mut().enumerate().all(|(i, x)| {
                hex.get(i * 2..i * 2 + 2)
                    .and_then(|h| u8::from_str_radix(h, 16).ok())
                    .map(|v| *x = v)
                    .is_some()
            });
            if ok {
                out.push(IpAddr::V6(Ipv6Addr::from(b)));
            }
        }
    }
    out
}

/// Go's `sqlitePath`: the file a SQLite DSN names.
pub fn sqlite_path(dsn: &str) -> Option<String> {
    let mut path = dsn.strip_prefix("file:").unwrap_or(dsn);
    path = path.split('#').next().unwrap_or("");
    path = path.split('?').next().unwrap_or("");
    let joined;
    if let Some(rest) = path.strip_prefix("//") {
        let (host, p) = rest.split_once('/')?;
        if !host.is_empty() && host != "localhost" {
            return None;
        }
        joined = format!("/{p}");
        path = &joined;
    }
    let path = gourl::path_unescape(path).ok()?;
    if path.is_empty() || path.contains('\0') {
        return None;
    }
    Some(path)
}

/// Go's `filepath.Clean`.
fn clean(p: &Path) -> PathBuf {
    let mut out: Vec<Component> = Vec::new();
    for c in p.components() {
        match c {
            Component::CurDir => {}
            Component::ParentDir => match out.last() {
                Some(Component::Normal(_)) => {
                    out.pop();
                }
                Some(Component::RootDir) => {}
                _ => out.push(c),
            },
            c => out.push(c),
        }
    }
    if out.is_empty() {
        return PathBuf::from(".");
    }
    out.iter().collect()
}

/// Go's `filepath.Abs` and then `filepath.EvalSymlinks` when it works.
fn real(p: &str) -> Option<PathBuf> {
    let p = Path::new(p);
    let abs = if p.is_absolute() {
        clean(p)
    } else {
        clean(&std::env::current_dir().ok()?.join(p))
    };
    Some(std::fs::canonicalize(&abs).unwrap_or(abs))
}

/// Whether a SQLite file is, or is inside, the server's data directory.
/// `None` when the path isn't valid.
pub fn inside_data(path: &str, data: &str) -> Option<bool> {
    let abs = real(path)?;
    let Some(data) = real(data) else {
        return Some(false);
    };
    Some(abs == data || abs.starts_with(&data))
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    #[test]
    fn targets_as_caduceus_reads_them() {
        assert_eq!(
            pg_target("postgres://u:p@db.example.com:6543/shop?sslmode=require"),
            Some(("db.example.com".to_owned(), 6543, "shop".to_owned()))
        );
        assert_eq!(
            pg_target("postgres://u@h1:1,h2:2/d"),
            Some(("h1".to_owned(), 1, "d".to_owned()))
        );
        assert_eq!(
            pg_target("host=/tmp port=5433 dbname='my db' user=x"),
            Some(("/tmp".to_owned(), 5433, "my db".to_owned()))
        );
        assert_eq!(
            pg_target("postgres://alice@localhost"),
            Some(("localhost".to_owned(), 5432, "alice".to_owned()))
        );
        assert_eq!(pg_target("postgres://u@h:0/d"), None);
        assert!(is_own_database(
            "postgres://a:b@127.0.0.1:5432/mimir",
            "postgres://c:d@localhost/mimir?sslmode=disable"
        ));
        assert!(!is_own_database(
            "postgres://a:b@127.0.0.1:5432/mimir",
            "postgres://c:d@localhost/other"
        ));
    }

    #[test]
    fn sqlite_paths_as_go_reads_them() {
        assert_eq!(sqlite_path("file:/a/b.db?mode=ro").unwrap(), "/a/b.db");
        assert_eq!(sqlite_path("file://localhost/a%20b.db").unwrap(), "/a b.db");
        assert_eq!(sqlite_path("file://other/a.db"), None);
        assert_eq!(sqlite_path("rel.db").unwrap(), "rel.db");
        assert_eq!(
            inside_data("/srv/data/x/../mimir.db", "/srv/data"),
            Some(true)
        );
        assert_eq!(inside_data("/srv/database.db", "/srv/data"), Some(false));
    }

    #[test]
    fn our_database_is_known_by_where_a_connection_lands() {
        let ip = |s: &str| Some(s.parse::<IpAddr>().unwrap());
        let ours = OwnDatabase::new("postgres://u:p@127.0.0.1:5433/mimir").unwrap();
        assert!(ours.reached(ip("127.0.0.1"), 5433, "mimir"));
        // Another spelling of this machine, or a socket, is still ours.
        assert!(ours.reached(ip("127.0.0.2"), 5433, "mimir"));
        assert!(ours.reached(ip("::ffff:127.0.0.1"), 5433, "mimir"));
        assert!(ours.reached(None, 5433, "mimir"));
        // Another database, port or machine is not.
        assert!(!ours.reached(ip("127.0.0.1"), 5433, "shop"));
        assert!(!ours.reached(ip("127.0.0.1"), 5432, "mimir"));
        assert!(!ours.reached(ip("192.0.2.7"), 5433, "mimir"));

        let away = OwnDatabase::new("postgres://u@192.0.2.7:5432/mimir").unwrap();
        assert!(away.reached(ip("192.0.2.7"), 5432, "mimir"));
        assert!(!away.reached(ip("127.0.0.1"), 5432, "mimir"));
        assert!(!away.reached(None, 5432, "mimir"));

        let socket =
            OwnDatabase::new("host=/run/postgresql port=5432 dbname=mimir user=u").unwrap();
        assert!(socket.reached(None, 5432, "mimir"));
        assert!(socket.reached(ip("127.0.0.1"), 5432, "mimir"));
        assert!(!socket.reached(ip("192.0.2.7"), 5432, "mimir"));
    }
}
