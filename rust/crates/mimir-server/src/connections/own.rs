// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! The server's own database and files, which a connection may not point
//! at: they hold password hashes and sessions. Go's `checkSource`, with
//! `store.IsOwnDatabase` and `sqlitePath`.

use std::net::{IpAddr, Ipv6Addr, ToSocketAddrs};
use std::path::{Component, Path, PathBuf};

use super::pgdsn;
use crate::gourl;

/// Where a PostgreSQL connection string leads: the first host, its port and
/// the database, as caduceus's `wire.ParseConfig` reads them, environment
/// defaults included. `None` when it doesn't read.
pub fn pg_target(dsn: &str) -> Option<(String, u16, String)> {
    let all = pgdsn::settings(dsn).ok()?;
    let first = pgdsn::ends(&all).ok()?.into_iter().next()?;
    let (_, database) = pgdsn::login(&all).ok()?;
    Some((first.host, first.port, database))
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
    ends: Vec<pgdsn::End>,
}

/// What [`OwnDatabase::reached`] refuses with.
pub const OWN_DATABASE: &str = "that is this server's own database; point at another database";

impl OwnDatabase {
    /// Ours, from the URL the server keeps its records at.
    pub fn new(url: &str) -> Option<OwnDatabase> {
        let all = pgdsn::settings(url).ok()?;
        let (_, database) = pgdsn::login(&all).ok()?;
        let ends = pgdsn::ends(&all).ok()?;
        Some(OwnDatabase { database, ends })
    }

    /// Whether a connection that reached `database` at `ip` (`None`: a
    /// socket) and `port` is ours.
    pub fn reached(&self, ip: Option<IpAddr>, port: u16, database: &str) -> bool {
        if database != self.database {
            return false;
        }
        let ip = ip.map(unmap);
        for end in &self.ends {
            if end.port != port {
                continue;
            }
            let host = end.dialled();
            let mut local = host.starts_with('/');
            if !local {
                let addrs: Vec<IpAddr> = match host.parse::<IpAddr>() {
                    Ok(a) => vec![a],
                    Err(_) => (host, end.port)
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
    ip.is_loopback() || ip.is_unspecified() || interface_addrs().contains(&ip)
}

/// This machine's own addresses, as Linux lists them: the local routes of
/// /proc/net/fib_trie and the addresses in /proc/net/if_inet6.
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

        // Settings that go to the server don't hide where a URL leads.
        let set =
            OwnDatabase::new("postgres://u@db.invalid/mimir?hostaddr=192.0.2.7&work_mem=64MB")
                .unwrap();
        assert!(set.reached(ip("192.0.2.7"), 5432, "mimir"));
    }
}
