// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! A MySQL connection string as go-sql-driver/mysql writes them, turned
//! into dbio's settings, and the dates and times `parseTime` asks for. A
//! setting dbio can't follow is refused by name, with what to do instead.
//! Those that change nothing about reading rows as text are taken and left
//! at that: `charset` (rows are always read as UTF-8), `multiStatements`,
//! `interpolateParams`, `maxAllowedPacket` and the like.

use std::time::Duration;

use dbio_mysql::{Config, SslMode};

use super::conns::{self, MysqlDsn, MysqlParams};
use super::govalue::{day_number, rfc3339};
use super::source::{trusted_roots, CONNECT_TIMEOUT, TIMEOUT};
use crate::visits::zone::{self, Found, Zone};

/// What a MySQL connection string asks for.
pub(super) struct MySettings {
    pub cfg: Config,
    /// How long one wait for the server may take, when the string says.
    pub wait: Option<Duration>,
    /// Statements to run before anything else.
    pub start: Vec<String>,
    /// The zone dates and times are in when they are to be read as times
    /// (`parseTime`) rather than left as the server writes them.
    pub times: Option<Zone>,
}

/// A setting this server can't follow, and what to do instead.
fn unsupported(setting: &str, instead: &str) -> String {
    format!("the connection setting {setting} isn't supported here; {instead}")
}

/// The settings a connection string holds.
pub(super) fn config(dsn: &str) -> Result<MySettings, String> {
    let d = conns::parse_mysql(dsn)?;
    refuse(&d.params)?;
    let mut cfg = Config::new();
    address(&mut cfg, &d)?;
    let ssl = ssl_mode(&d.params.tls)?;
    cfg.user(&d.user)
        .password(&d.passwd)
        .ssl_mode(ssl)
        // Go's driver asks a server without encryption for its key too, or
        // a login with caching_sha2_password could never succeed there.
        .allow_public_key_retrieval(true)
        .allow_cleartext_passwords(d.params.cleartext_passwords)
        .compress(d.params.compress)
        .connect_timeout(d.params.timeout.unwrap_or(CONNECT_TIMEOUT).min(TIMEOUT));
    if !d.db_name.is_empty() {
        cfg.database(&d.db_name);
    }
    if ssl == SslMode::VerifyIdentity {
        // The roots this machine trusts, a company's own among them.
        if let Some(file) = trusted_roots() {
            cfg.ssl_ca(file);
        }
    }
    for pair in d.params.attributes.split(',') {
        if let Some((name, value)) = pair.split_once(':') {
            cfg.connection_attribute(name, value);
        }
    }
    Ok(MySettings {
        cfg,
        wait: d.params.read_timeout,
        start: start(&d.params)?,
        times: times(&d.params)?,
    })
}

/// Settings dbio has no way to follow.
fn refuse(p: &MysqlParams) -> Result<(), String> {
    if p.columns_with_alias {
        return Err(unsupported(
            "columnsWithAlias",
            "take it out, and name the columns in the query with AS",
        ));
    }
    if p.fallback_to_plaintext && matches!(p.tls.as_str(), "true" | "skip-verify") {
        return Err(unsupported(
            "allowFallbackToPlaintext",
            "use tls=preferred to go on without encryption when the server has none",
        ));
    }
    if p.no_native_passwords {
        return Err(unsupported("allowNativePasswords=false", "take it out"));
    }
    Ok(())
}

fn address(cfg: &mut Config, d: &MysqlDsn) -> Result<(), String> {
    match d.net.as_str() {
        "unix" => {
            cfg.socket(&d.addr);
        }
        "tcp" | "tcp4" | "tcp6" => {
            let (host, port) = crate::gourl::split_host_port(&d.addr).map_err(|_| {
                let addr = &d.addr;
                format!("the address {addr} isn't host:port, like db.example.com:3306")
            })?;
            let port: u16 = port
                .parse()
                .map_err(|_| format!("the port {port} isn't a number from 1 to 65535"))?;
            cfg.host(if host.is_empty() { "localhost" } else { host }, port);
        }
        other => {
            return Err(format!(
                "the network {other} isn't supported here; \
                 write tcp(db.example.com:3306), or unix(/path/to/mysql.sock)"
            ))
        }
    }
    Ok(())
}

/// go-sql-driver's words: true checks the certificate and the name,
/// skip-verify and preferred check neither. Any other names a TLS setup
/// that a program would have registered.
fn ssl_mode(tls: &str) -> Result<SslMode, String> {
    Ok(match tls {
        "true" => SslMode::VerifyIdentity,
        "skip-verify" => SslMode::Required,
        "preferred" => SslMode::Preferred,
        "" | "false" => SslMode::Disabled,
        other => return Err(conns::unknown_tls(other)),
    })
}

/// What the session starts with: its collation and the server's own
/// settings (system variables), whose values are written as SQL.
fn start(p: &MysqlParams) -> Result<Vec<String>, String> {
    let word = |s: &str| {
        !s.is_empty()
            && s.bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'.' | b'@'))
    };
    let mut out = Vec::new();
    if !p.collation.is_empty() {
        if !word(&p.collation) {
            return Err(format!("{} isn't a collation", p.collation));
        }
        out.push(format!("SET collation_connection = '{}'", p.collation));
    }
    let mut set = Vec::new();
    for (name, value) in &p.variables {
        // SET PASSWORD would change how everyone logs in.
        if !word(name) || name.eq_ignore_ascii_case("password") {
            return Err(unsupported(
                name,
                "it isn't one of the MySQL server's settings, so take it out",
            ));
        }
        set.push(format!("{name} = {value}"));
    }
    if !set.is_empty() {
        out.push(format!("SET {}", set.join(", ")));
    }
    Ok(out)
}

/// The zone times are in, when they are to be read as times.
fn times(p: &MysqlParams) -> Result<Option<Zone>, String> {
    if !p.parse_time {
        return Ok(None);
    }
    if p.loc == "Local" {
        return Ok(Some(Zone::here()));
    }
    match zone::find(&p.loc) {
        Found::Zone(z) => Ok(Some(z)),
        _ => Err(format!("unknown time zone {}", p.loc)),
    }
}

/// What a date nobody filled in reads as: Go's zero time.
const ZERO: &str = "0001-01-01T00:00:00Z";

/// Whether a column holds dates or times: TIMESTAMP, DATE, DATETIME,
/// NEWDATE.
pub(super) fn is_time(column_type: u8) -> bool {
    matches!(column_type, 7 | 10 | 12 | 14)
}

/// The numbers of a date or time as MySQL writes one:
/// `2024-01-02 03:04:05.678`.
fn numbers(s: &str) -> Option<[i64; 6]> {
    let b = s.as_bytes();
    if !matches!(b.len(), 10 | 19 | 21..=26) {
        return None;
    }
    let mut out = [0; 6];
    for (i, (from, to, after)) in [
        (0, 4, b'-'),
        (5, 7, b'-'),
        (8, 10, b' '),
        (11, 13, b':'),
        (14, 16, b':'),
        (17, 19, b'.'),
    ]
    .into_iter()
    .enumerate()
    {
        let digits = b.get(from..to)?;
        if !digits.iter().all(u8::is_ascii_digit) {
            return None;
        }
        if let Some(n) = out.get_mut(i) {
            *n = digits.iter().fold(0, |n, d| n * 10 + i64::from(d - b'0'));
        }
        match b.get(to) {
            None => return Some(out),
            Some(c) if *c == after => {}
            Some(_) => return None,
        }
    }
    let part = b.get(20..)?;
    part.iter().all(u8::is_ascii_digit).then_some(out)
}

/// A date or time as `parseTime` has it: RFC 3339, in the zone the
/// connection string names. A month or day of 0 counts back from the one
/// after, as in Go.
pub(super) fn time_text(s: &str, zone: &Zone) -> Result<String, String> {
    let [year, month, day, hour, minute, second] =
        numbers(s).ok_or_else(|| format!("invalid time bytes: {s}"))?;
    if s.bytes().all(|b| !b.is_ascii_digit() || b == b'0') {
        return Ok(ZERO.to_owned());
    }
    let shown = day_number(year, month, day) * 86400 + hour * 3600 + minute * 60 + second;
    let clock = chrono::DateTime::from_timestamp(shown, 0)
        .ok_or_else(|| format!("invalid time bytes: {s}"))?;
    let unix = zone.at(clock.naive_utc()).timestamp();
    Ok(rfc3339(unix, zone.offset(unix).0))
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::panic)]
mod tests {
    use super::*;

    fn asked(settings: &str) -> Result<MySettings, String> {
        config(&format!("u:p@tcp(db:3306)/shop?{settings}"))
    }

    fn refused(dsn: &str) -> String {
        config(dsn).err().unwrap_or_else(|| panic!("took {dsn}"))
    }

    #[test]
    fn addresses() {
        for dsn in [
            "u:p@tcp(db:3306)/shop?tls=true",
            "u:p@tcp6([::1]:3306)/shop",
            "u:p@tcp(:3306)/",
            "u:p@tcp(db)/shop",
            "u:p@unix(/tmp/m.sock)/shop",
            "/",
        ] {
            assert!(config(dsn).is_ok(), "{dsn}");
        }
        assert!(refused("u:p@tcp6(db)/shop").contains("isn't host:port"));
        assert!(refused("u:p@tcp(db:mysql)/shop").contains("the port mysql"));
        assert!(refused("u:p@cloudsql(a:b)/shop").contains("the network cloudsql"));
        assert!(refused("u:p@cloudsql/shop").contains("the network cloudsql"));
        assert!(refused("junk").starts_with("invalid DSN: "));
    }

    #[test]
    fn settings_nothing_here_follows_are_refused_by_name() {
        for setting in [
            "columnsWithAlias=true",
            "allowFallbackToPlaintext=true&tls=true",
            "allowNativePasswords=false",
            "tls=mine",
            "serverPubKey=mine",
            "password='x'",
        ] {
            let why = refused(&format!("u:p@tcp(db:3306)/shop?{setting}"));
            let name = setting.split('=').next().unwrap();
            assert!(
                why.contains(name) && why.contains("isn't supported here; "),
                "{why}"
            );
        }
        assert!(asked("charset=utf8mb4,utf8&multiStatements=true&maxAllowedPacket=0").is_ok());
        assert!(asked("columnsWithAlias=false&allowNativePasswords=true").is_ok());
    }

    #[test]
    fn a_session_starts_with_the_servers_settings() {
        let s = asked(
            "sql_mode=%27ANSI_QUOTES%27&collation=utf8mb4_bin&max_execution_time=5&readTimeout=3s",
        )
        .unwrap();
        assert_eq!(
            s.start,
            [
                "SET collation_connection = 'utf8mb4_bin'",
                "SET sql_mode = 'ANSI_QUOTES', max_execution_time = 5"
            ]
        );
        assert_eq!(s.wait, Some(Duration::from_secs(3)));
        assert!(asked("collation=a'b").is_err());
        assert!(asked("a b=1").is_err());
        assert!(s.times.is_none());
        assert!(asked("parseTime=true&loc=Local").unwrap().times.is_some());
        assert!(asked("parseTime=true&loc=Nowhere%2FAtall").is_err());
    }

    /// testdata/dsns.json holds what go-sql-driver and Go's `time` make of
    /// MySQL's times, in several zones.
    #[test]
    fn times_read_as_go_reads_them() {
        let all: serde_json::Value =
            serde_json::from_str(include_str!("../../testdata/dsns.json")).unwrap();
        for v in all["times"].as_array().unwrap() {
            let (name, text) = (v["zone"].as_str().unwrap(), v["text"].as_str().unwrap());
            let Found::Zone(zone) = zone::find(name) else {
                panic!("no zone {name}");
            };
            let got = time_text(text, &zone).unwrap_or_else(|_| "ERR".to_owned());
            assert_eq!(v["want"], got, "{text:?} in {name:?}");
        }
    }
}
