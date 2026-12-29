// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! internal/conns: a connection's fields checked and filled in, turned
//! into the driver and DSN the data sources take, and a pasted connection
//! string read back into fields. Each follows the Go code line by line, so
//! both servers accept the same connections, word the same refusals and
//! write the same DSNs into the rows that read through a connection.
//!
//! The errors are the text after Go's `conns: bad connection: `, for the
//! service to turn into a sentence.

use std::collections::HashMap;
use std::time::Duration;

use serde_json::{json, Map, Value};

use super::Settings;
use crate::gourl::{self, atoi, join_host_port, split_host_port};
use crate::text::go_quote;
use crate::visits::zone;

/// The most workers one connection reads through (`conns.MaxVia`).
pub const MAX_VIA: usize = 8;

/// Whether workers can read a database of this kind
/// (`dbsource.RemoteDriver`).
pub fn remote_driver(kind: &str) -> bool {
    kind == "postgres" || kind == "mysql"
}

/// Whether a kind is a database (`conns.Database`).
pub fn is_database(kind: &str) -> bool {
    matches!(kind, "postgres" | "mysql" | "sqlite")
}

/// Whether a kind is S3-compatible storage (`conns.Storage`).
pub fn is_storage(kind: &str) -> bool {
    matches!(kind, "s3" | "r2" | "other")
}

/// The port a database kind listens on unless changed.
pub fn default_port(kind: &str) -> i64 {
    match kind {
        "postgres" => 5432,
        "mysql" => 3306,
        _ => 0,
    }
}

fn clean_via(kind: &str, via: &[String]) -> Result<Vec<String>, String> {
    let mut out: Vec<String> = Vec::new();
    for id in via {
        let id = id.trim();
        if !id.is_empty() && !out.iter().any(|o| o == id) {
            out.push(id.to_owned());
        }
    }
    if out.is_empty() {
        return Ok(out);
    }
    if !remote_driver(kind) {
        return Err("only a PostgreSQL or MySQL database can be read through a worker".to_owned());
    }
    if out.len() > MAX_VIA {
        return Err(format!("pick at most {MAX_VIA} workers to read it"));
    }
    Ok(out)
}

/// Go's `conns.Clean`: the fields trimmed, defaults filled in, and what the
/// kind needs checked. `secret` is the password, key or connection string
/// that goes with them.
pub fn clean(kind: &str, s: &Settings, secret: &str) -> Result<Settings, String> {
    let mut s = s.clone();
    for f in [
        &mut s.host,
        &mut s.database,
        &mut s.user,
        &mut s.ssl,
        &mut s.path,
        &mut s.endpoint,
        &mut s.region,
        &mut s.account_id,
        &mut s.bucket,
        &mut s.access_key_id,
        &mut s.address,
        &mut s.auth,
        &mut s.key_in,
        &mut s.key_name,
        &mut s.username,
    ] {
        *f = f.trim().to_owned();
    }
    let via = clean_via(kind, &s.via)?;
    match kind {
        "postgres" | "mysql" => {
            if s.raw {
                if secret.is_empty() {
                    return Err("the connection string is empty".to_owned());
                }
                return Ok(Settings {
                    raw: true,
                    via,
                    ..Settings::default()
                });
            }
            if s.host.is_empty() {
                return Err("give the server address".to_owned());
            }
            if s.host.contains(['/', '@', ' ']) {
                return Err(
                    "the server address is just a host name or IP address, like db.example.com"
                        .to_owned(),
                );
            }
            if s.port == 0 {
                s.port = default_port(kind);
            }
            if !(1..=65535).contains(&s.port) {
                return Err("the port is a number from 1 to 65535".to_owned());
            }
            if s.database.is_empty() {
                return Err("name the database".to_owned());
            }
            if s.user.is_empty() {
                return Err("give the user name".to_owned());
            }
            match s.ssl.as_str() {
                "" => s.ssl = "prefer".to_owned(),
                "prefer" | "require" | "disable" => {}
                _ => return Err("choose whether to use a secure connection".to_owned()),
            }
            Ok(Settings {
                host: s.host,
                port: s.port,
                database: s.database,
                user: s.user,
                ssl: s.ssl,
                via,
                ..Settings::default()
            })
        }
        "sqlite" => {
            if s.path.is_empty() {
                return Err("give the path to the database file on the server".to_owned());
            }
            Ok(Settings {
                path: s.path,
                ..Settings::default()
            })
        }
        "s3" | "r2" | "other" => {
            let mut out = Settings {
                bucket: s.bucket,
                access_key_id: s.access_key_id,
                region: s.region,
                ..Settings::default()
            };
            match kind {
                "r2" => out.account_id = s.account_id,
                "other" => out.endpoint = s.endpoint,
                _ => {}
            }
            resolve_storage(&storage(kind, &out, secret))?;
            Ok(out)
        }
        "webapi" => {
            if s.auth.is_empty() {
                s.auth = "none".to_owned();
            }
            let mut out = Settings {
                address: s.address,
                auth: s.auth.clone(),
                headers: s.headers,
                ..Settings::default()
            };
            match s.auth.as_str() {
                "key" => {
                    out.key_in = s.key_in;
                    out.key_name = s.key_name;
                }
                "basic" => out.username = s.username,
                _ => {}
            }
            check_api(&out, secret)?;
            Ok(out)
        }
        _ => Err("choose what to connect".to_owned()),
    }
}

/// An S3-compatible storage connection (`s3source.Conn`).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Storage {
    pub provider: String,
    pub endpoint: String,
    pub region: String,
    pub account_id: String,
    pub bucket: String,
    pub access_key_id: String,
    pub secret_access_key: String,
}

impl Storage {
    /// `s3source.Conn.JSON`.
    pub fn json(&self) -> String {
        let mut f = vec![
            ("provider", go_string(&self.provider)),
            ("endpoint", go_string(&self.endpoint)),
            ("region", go_string(&self.region)),
        ];
        if !self.account_id.is_empty() {
            f.push(("account_id", go_string(&self.account_id)));
        }
        f.push(("bucket", go_string(&self.bucket)));
        f.push(("access_key_id", go_string(&self.access_key_id)));
        f.push(("secret_access_key", go_string(&self.secret_access_key)));
        go_object(&f)
    }
}

pub fn storage(kind: &str, s: &Settings, secret: &str) -> Storage {
    Storage {
        provider: kind.to_owned(),
        endpoint: s.endpoint.clone(),
        region: s.region.clone(),
        account_id: s.account_id.clone(),
        bucket: s.bucket.clone(),
        access_key_id: s.access_key_id.clone(),
        secret_access_key: secret.to_owned(),
    }
}

/// `s3source.Conn.Resolve`, which `s3source.New` checks a connection with.
/// The error is the text after `s3source: bad request: `.
pub fn resolve_storage(c: &Storage) -> Result<Storage, String> {
    let mut c = Storage {
        provider: c.provider.trim().to_owned(),
        endpoint: c.endpoint.trim().trim_end_matches('/').to_owned(),
        region: c.region.trim().to_owned(),
        account_id: c.account_id.trim().to_owned(),
        bucket: c.bucket.trim().to_owned(),
        access_key_id: c.access_key_id.trim().to_owned(),
        secret_access_key: c.secret_access_key.trim().to_owned(),
    };
    match c.provider.as_str() {
        "s3" => {
            if c.region.is_empty() {
                c.region = "us-east-1".to_owned();
            }
            let region_ok = (1..=32).contains(&c.region.len())
                && c.region
                    .bytes()
                    .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-');
            if !region_ok {
                return Err(format!(
                    "{} isn't an AWS region; it looks like us-east-1",
                    go_quote(&c.region)
                ));
            }
            if c.endpoint.is_empty() {
                c.endpoint = format!("https://s3.{}.amazonaws.com", c.region);
            }
        }
        "r2" => {
            let id_ok = (1..=64).contains(&c.account_id.len())
                && c.account_id.bytes().all(|b| b.is_ascii_alphanumeric());
            if !id_ok {
                return Err(
                    "add the Cloudflare account ID; it's on the R2 page of the Cloudflare dashboard"
                        .to_owned(),
                );
            }
            c.endpoint = format!(
                "https://{}.r2.cloudflarestorage.com",
                c.account_id.to_lowercase()
            );
            c.region = "auto".to_owned();
        }
        "other" | "" => {
            c.provider = "other".to_owned();
            if c.endpoint.is_empty() {
                return Err("add the storage address, like https://minio.example.com".to_owned());
            }
            if c.region.is_empty() {
                c.region = "us-east-1".to_owned();
            }
        }
        _ => {
            return Err("choose AWS S3, Cloudflare R2 or another S3-compatible storage".to_owned())
        }
    }
    let ok = match gourl::parse(&c.endpoint) {
        Ok(u) => {
            (u.scheme == "https" || u.scheme == "http")
                && !u.host.is_empty()
                && u.user.is_none()
                && (u.path.is_empty() || u.path == "/")
                && u.raw_query.is_empty()
        }
        Err(_) => false,
    };
    if !ok {
        return Err(
            "the storage address should look like https://storage.example.com, with nothing after the name"
                .to_owned(),
        );
    }
    if c.bucket.is_empty() || c.bucket.contains(['/', ' ']) || c.bucket.len() > 255 {
        return Err("add the bucket's name, without slashes".to_owned());
    }
    if c.access_key_id.is_empty() || c.secret_access_key.is_empty() {
        return Err("add the access key ID and secret access key".to_owned());
    }
    Ok(c)
}

/// How to call a web API (`dbsource.APIConn`).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Api {
    pub address: String,
    pub auth: String,
    pub key_in: String,
    pub key_name: String,
    pub username: String,
    pub secret: String,
    pub headers: HashMap<String, String>,
}

impl Api {
    /// `dbsource.APIConn.JSON`.
    pub fn json(&self) -> String {
        let mut f = vec![
            ("address", go_string(&self.address)),
            ("auth", go_string(&self.auth)),
        ];
        for (k, v) in [
            ("key_in", &self.key_in),
            ("key_name", &self.key_name),
            ("username", &self.username),
            ("secret", &self.secret),
        ] {
            if !v.is_empty() {
                f.push((k, go_string(v)));
            }
        }
        if !self.headers.is_empty() {
            f.push(("headers", go_map(&self.headers)));
        }
        go_object(&f)
    }
}

fn api(s: &Settings, secret: &str) -> Api {
    Api {
        address: s.address.clone(),
        auth: s.auth.clone(),
        key_in: s.key_in.clone(),
        key_name: s.key_name.clone(),
        username: s.username.clone(),
        secret: secret.to_owned(),
        headers: s.headers.clone(),
    }
}

/// `dbsource.APIConn.Check` for a connection's fields. The error is the
/// text after `dbsource: bad query: `.
pub(super) fn check_api(s: &Settings, secret: &str) -> Result<(), String> {
    let ok = match gourl::parse(s.address.trim()) {
        Ok(u) => {
            if (u.scheme == "https" || u.scheme == "http") && !u.host.is_empty() {
                if u.user.is_some() {
                    return Err(
                        "put the user and password in their own fields, not in the address"
                            .to_owned(),
                    );
                }
                true
            } else {
                false
            }
        }
        Err(_) => false,
    };
    if !ok {
        return Err("the address should start with https:// and name a server".to_owned());
    }
    match s.auth.as_str() {
        "" | "none" => {}
        "key" => {
            if s.key_name.trim().is_empty() {
                return Err("name the header or address parameter the key goes in".to_owned());
            }
            if s.key_in != "header" && s.key_in != "query" {
                return Err("send the key in a header or in the address".to_owned());
            }
            if secret.is_empty() {
                return Err("the key is empty".to_owned());
            }
        }
        "bearer" => {
            if secret.is_empty() {
                return Err("the token is empty".to_owned());
            }
        }
        "basic" => {
            if s.username.is_empty() {
                return Err("the user name is empty".to_owned());
            }
        }
        _ => return Err("choose how the API signs in".to_owned()),
    }
    // Go ranges over a map, so which bad name it reports first is chance;
    // here it is the first in order.
    let mut keys: Vec<&String> = s.headers.keys().collect();
    keys.sort();
    for k in keys {
        if !valid_header(k) {
            return Err(format!("{} isn't a header name", go_quote(k)));
        }
    }
    Ok(())
}

fn valid_header(k: &str) -> bool {
    !k.is_empty()
        && k.chars()
            .all(|r| r == '-' || r == '_' || r.is_ascii_alphanumeric())
        && !matches!(
            k.to_ascii_lowercase().as_str(),
            "host" | "content-length" | "transfer-encoding" | "connection" | "cookie"
        )
}

/// `dbsource.Remote`: a database read through workers.
pub const REMOTE: &str = "worker";

/// Go's `conns.Source`: the driver as datasets store it and the DSN, which
/// holds the secret. A database read through workers is [`REMOTE`], its DSN
/// naming them and their own.
pub fn source(kind: &str, s: &Settings, secret: &str) -> (String, String) {
    if !s.via.is_empty() && remote_driver(kind) {
        let direct = Settings {
            via: Vec::new(),
            ..s.clone()
        };
        let (driver, dsn) = source(kind, &direct, secret);
        let workers: Vec<String> = s.via.iter().map(|w| go_string(w)).collect();
        let v = go_object(&[
            ("workers", format!("[{}]", workers.join(","))),
            ("driver", go_string(&driver)),
            ("dsn", go_string(&dsn)),
        ]);
        return (REMOTE.to_owned(), v);
    }
    match kind {
        "postgres" => {
            if s.raw {
                return (kind.to_owned(), secret.to_owned());
            }
            let query = if s.ssl.is_empty() {
                String::new()
            } else {
                format!("sslmode={}", s.ssl)
            };
            let host = join_host_port(&s.host, &s.port.to_string());
            let dsn = gourl::authority_url(
                "postgres",
                &gourl::user_password(&s.user, secret),
                &host,
                &format!("/{}", s.database),
                &query,
            );
            (kind.to_owned(), dsn)
        }
        "mysql" => {
            if s.raw {
                return (kind.to_owned(), secret.to_owned());
            }
            // go-sql-driver/mysql's FormatDSN of a fresh config.
            let mut dsn = String::new();
            if !s.user.is_empty() {
                dsn.push_str(&s.user);
                if !secret.is_empty() {
                    dsn.push(':');
                    dsn.push_str(secret);
                }
                dsn.push('@');
            }
            let addr = join_host_port(&s.host, &s.port.to_string());
            dsn.push_str(&format!("tcp({addr})/{}", gourl::path_escape(&s.database)));
            let tls = match s.ssl.as_str() {
                "prefer" => "preferred",
                "require" => "true",
                "disable" => "false",
                _ => "",
            };
            if !tls.is_empty() {
                dsn.push_str("?tls=");
                dsn.push_str(tls);
            }
            (kind.to_owned(), dsn)
        }
        "sqlite" => (kind.to_owned(), s.path.clone()),
        "s3" | "r2" | "other" => ("s3".to_owned(), storage(kind, s, secret).json()),
        "webapi" => ("webapi".to_owned(), api(s, secret).json()),
        _ => (String::new(), String::new()),
    }
}

/// Go's `conns.Parse`: a pasted connection string read into fields and
/// the secret. A PostgreSQL string that isn't a URL (key=value form) is
/// kept whole.
pub fn parse(kind: &str, dsn: &str) -> Result<(Settings, String), String> {
    let dsn = dsn.trim();
    if dsn.is_empty() {
        return Err("paste a connection string".to_owned());
    }
    let raw = || {
        Ok((
            Settings {
                raw: true,
                ..Settings::default()
            },
            dsn.to_owned(),
        ))
    };
    match kind {
        "postgres" => {
            let u = match gourl::parse(dsn) {
                Ok(u) if u.scheme == "postgres" || u.scheme == "postgresql" => u,
                _ => {
                    if dsn.contains('=') {
                        return raw();
                    }
                    return Err("a PostgreSQL connection string starts with postgres://".to_owned());
                }
            };
            let mut s = Settings {
                host: u.hostname().to_owned(),
                database: u.path.strip_prefix('/').unwrap_or(&u.path).to_owned(),
                ssl: "prefer".to_owned(),
                ..Settings::default()
            };
            let p = u.port();
            if !p.is_empty() {
                s.port = atoi(p).unwrap_or(0);
            }
            let mut q = u.query();
            if s.host.contains(',') || q.iter().any(|(k, _)| k == "host") {
                return raw();
            }
            let mut pass = String::new();
            if let Some((name, password)) = &u.user {
                s.user = name.clone();
                pass = password.clone().unwrap_or_default();
            }
            let sslmode = q
                .iter()
                .find(|(k, _)| k == "sslmode")
                .map(|(_, v)| v.as_str())
                .unwrap_or("");
            match sslmode {
                "require" | "verify-ca" | "verify-full" => s.ssl = "require".to_owned(),
                "disable" => s.ssl = "disable".to_owned(),
                _ => {}
            }
            // Anything else the string sets would be lost as fields.
            q.retain(|(k, _)| k != "sslmode");
            if !q.is_empty() {
                return raw();
            }
            Ok((s, pass))
        }
        "mysql" => {
            let Ok(c) = parse_mysql(dsn.strip_prefix("mysql://").unwrap_or(dsn)) else {
                return Err(
                    "that isn't a MySQL connection string, like user:password@tcp(db.example.com:3306)/shop"
                        .to_owned(),
                );
            };
            if c.net != "tcp" {
                return raw();
            }
            let (host, port) = match split_host_port(&c.addr) {
                Ok((h, p)) => (h.to_owned(), p.to_owned()),
                Err(_) => (c.addr.clone(), "3306".to_owned()),
            };
            let mut s = Settings {
                host,
                database: c.db_name,
                user: c.user,
                ssl: "prefer".to_owned(),
                ..Settings::default()
            };
            s.port = atoi(&port).unwrap_or(0);
            match c.params.tls.as_str() {
                "true" | "skip-verify" => s.ssl = "require".to_owned(),
                "false" => s.ssl = "disable".to_owned(),
                _ => {}
            }
            Ok((s, c.passwd))
        }
        "sqlite" => Ok((
            Settings {
                path: dsn.strip_prefix("file:").unwrap_or(dsn).to_owned(),
                ..Settings::default()
            },
            String::new(),
        )),
        _ => Err("only databases have a connection string".to_owned()),
    }
}

/// What go-sql-driver/mysql's `ParseDSN` reads that a saved connection
/// keeps.
#[derive(Debug, Default, PartialEq)]
pub struct MysqlDsn {
    pub user: String,
    pub passwd: String,
    pub net: String,
    pub addr: String,
    pub db_name: String,
    pub params: MysqlParams,
}

const UNSAFE_COLLATIONS: &[&str] = &[
    "big5_chinese_ci",
    "sjis_japanese_ci",
    "gbk_chinese_ci",
    "big5_bin",
    "gb2312_bin",
    "gbk_bin",
    "sjis_bin",
    "cp932_japanese_ci",
    "cp932_bin",
    "gb18030_chinese_ci",
    "gb18030_bin",
    "gb18030_unicode_520_ci",
];

/// go-sql-driver/mysql v1.10.1's `ParseDSN`, as far as whether it accepts
/// the string and what it reads into the fields kept.
/// `[user[:password]@][net[(addr)]]/dbname[?param1=value1&paramN=valueN]`
pub fn parse_mysql(dsn: &str) -> Result<MysqlDsn, String> {
    let mut c = MysqlDsn::default();
    let b = dsn.as_bytes();
    let Some(i) = dsn.rfind('/') else {
        if dsn.is_empty() {
            return normalize_mysql(c);
        }
        return Err("invalid DSN: missing the slash separating the database name".to_owned());
    };
    if i > 0 {
        // The last '@' before the slash ends the user and password.
        let at = dsn[..i].rfind('@');
        if let Some(j) = at {
            match dsn[..j].find(':') {
                Some(k) => {
                    c.user = dsn[..k].to_owned();
                    c.passwd = dsn[k + 1..j].to_owned();
                }
                None => c.user = dsn[..j].to_owned(),
            }
        }
        let start = at.map_or(0, |j| j + 1);
        let mut k = i;
        if let Some(open) = dsn[start..i].find('(') {
            let open = start + open;
            if b[i - 1] != b')' {
                if dsn[open + 1..i].contains(')') {
                    return Err("invalid DSN: did you forget to escape a param value?".to_owned());
                }
                return Err(
                    "invalid DSN: network address not terminated (missing closing brace)"
                        .to_owned(),
                );
            }
            c.addr = dsn[open + 1..i - 1].to_owned();
            k = open;
        }
        c.net = dsn[start..k].to_owned();
    }
    let rest = &dsn[i + 1..];
    let (dbname, query) = match rest.find('?') {
        Some(q) => (&rest[..q], Some(&rest[q + 1..])),
        None => (rest, None),
    };
    if let Some(query) = query {
        c.params = parse_mysql_params(query)?;
    }
    c.db_name = gourl::path_unescape(dbname)
        .map_err(|e| format!("invalid dbname {}: {e}", go_quote(dbname)))?;
    normalize_mysql(c)
}

/// The settings after a MySQL connection string's `?`, those that change
/// how rows are read.
#[derive(Debug, Default, PartialEq)]
pub struct MysqlParams {
    pub tls: String,
    pub collation: String,
    interpolate: bool,
    /// Dates and times read into Go times.
    pub parse_time: bool,
    /// The zone those are in; UTC when empty.
    pub loc: String,
    server_pub_key: String,
    pub compress: bool,
    pub cleartext_passwords: bool,
    pub fallback_to_plaintext: bool,
    pub no_native_passwords: bool,
    pub columns_with_alias: bool,
    /// How long connecting, and one wait for the server, may take.
    pub timeout: Option<Duration>,
    pub read_timeout: Option<Duration>,
    /// `name:value` pairs with commas between them.
    pub attributes: String,
    /// The server's own settings, each with a value written as SQL.
    pub variables: Vec<(String, String)>,
}

/// A duration above zero; none for others, which Go takes as no bound.
fn bound(v: &str) -> Option<Duration> {
    crate::flags::parse_duration(v).filter(|d| !d.is_zero())
}

fn read_bool(v: &str) -> Option<bool> {
    match v {
        "1" | "true" | "TRUE" | "True" => Some(true),
        "0" | "false" | "FALSE" | "False" => Some(false),
        _ => None,
    }
}

fn parse_mysql_params(params: &str) -> Result<MysqlParams, String> {
    let mut p = MysqlParams::default();
    for v in params.split('&') {
        let Some((key, value)) = v.split_once('=') else {
            continue;
        };
        let bool_value = || read_bool(value).ok_or_else(|| format!("invalid bool value: {value}"));
        match key {
            "allowAllFiles" | "allowOldPasswords" | "checkConnLiveness" | "clientFoundRows"
            | "multiStatements" | "rejectReadOnly" => {
                bool_value()?;
            }
            "allowCleartextPasswords" => p.cleartext_passwords = bool_value()?,
            "allowFallbackToPlaintext" => p.fallback_to_plaintext = bool_value()?,
            "allowNativePasswords" => p.no_native_passwords = !bool_value()?,
            "columnsWithAlias" => p.columns_with_alias = bool_value()?,
            "compress" => p.compress = bool_value()?,
            "interpolateParams" => p.interpolate = bool_value()?,
            "parseTime" => p.parse_time = bool_value()?,
            "charset" => {}
            "collation" => p.collation = value.to_owned(),
            "loc" => {
                let name = gourl::query_unescape(value)?;
                if !known_location(&name) {
                    return Err(format!("unknown time zone {name}"));
                }
                p.loc = name;
            }
            "timeTruncate" | "readTimeout" | "timeout" | "writeTimeout" => {
                if !go_duration(value) {
                    return Err(format!("time: invalid duration {}", go_quote(value)));
                }
                match key {
                    "timeout" => p.timeout = bound(value),
                    "readTimeout" => p.read_timeout = bound(value),
                    _ => {}
                }
            }
            "serverPubKey" => p.server_pub_key = gourl::query_unescape(value)?,
            // Go panics on it: strict mode was taken out of the driver.
            "strict" => return Err("strict mode has been removed".to_owned()),
            "tls" => {
                p.tls = match read_bool(value) {
                    Some(true) => "true".to_owned(),
                    Some(false) => "false".to_owned(),
                    None => {
                        let vl = value.to_lowercase();
                        if vl == "skip-verify" || vl == "preferred" {
                            vl
                        } else {
                            gourl::query_unescape(value)?
                        }
                    }
                }
            }
            "maxAllowedPacket" => {
                atoi(value).ok_or_else(|| format!("invalid syntax: {value}"))?;
            }
            "connectionAttributes" => p.attributes = gourl::query_unescape(value)?,
            _ => {
                let value = gourl::query_unescape(value)?;
                p.variables.retain(|(k, _)| k != key);
                p.variables.push((key.to_owned(), value));
            }
        }
    }
    Ok(p)
}

fn normalize_mysql(mut c: MysqlDsn) -> Result<MysqlDsn, String> {
    let p = &c.params;
    if p.interpolate && !p.collation.is_empty() && UNSAFE_COLLATIONS.contains(&p.collation.as_str())
    {
        return Err(
            "invalid DSN: interpolateParams can not be used with unsafe collations".to_owned(),
        );
    }
    if c.net.is_empty() {
        c.net = "tcp".to_owned();
    }
    if c.addr.is_empty() {
        match c.net.as_str() {
            "tcp" => c.addr = "127.0.0.1:3306".to_owned(),
            "unix" => c.addr = "/tmp/mysql.sock".to_owned(),
            _ => {
                return Err(format!(
                    "the network {} isn't supported here; \
                     write tcp(db.example.com:3306), or unix(/path/to/mysql.sock)",
                    c.net
                ))
            }
        }
    } else if c.net == "tcp" && split_host_port(&c.addr).is_err() {
        c.addr = join_host_port(&c.addr, "3306");
    }
    // Named TLS setups and server keys are what a Go program registers.
    if !matches!(
        p.tls.as_str(),
        "" | "false" | "true" | "skip-verify" | "preferred"
    ) {
        return Err(unknown_tls(&p.tls));
    }
    if !p.server_pub_key.is_empty() {
        return Err("the connection setting serverPubKey isn't supported here; \
             use tls=true to be sure of the server"
            .to_owned());
    }
    Ok(c)
}

/// What `tls=name` is refused with.
pub(super) fn unknown_tls(name: &str) -> String {
    format!(
        "the connection setting tls={name} isn't supported here; \
         use tls=true, skip-verify, preferred or false"
    )
}

/// Whether Go's `time.LoadLocation` finds a zone by this name: UTC, Local
/// or an IANA name.
fn known_location(name: &str) -> bool {
    name == "Local" || matches!(zone::find(name), zone::Found::Zone(_))
}

/// Whether Go's `time.ParseDuration` reads `s`.
pub fn go_duration(s: &str) -> bool {
    const LIMIT: u128 = 1 << 63;
    let (neg, mut s) = match s.as_bytes().first() {
        Some(b'-') => (true, &s[1..]),
        Some(b'+') => (false, &s[1..]),
        _ => (false, s),
    };
    if s == "0" {
        return true;
    }
    if s.is_empty() {
        return false;
    }
    let mut total: u128 = 0;
    while !s.is_empty() {
        let b = s.as_bytes();
        if !(b[0] == b'.' || b[0].is_ascii_digit()) {
            return false;
        }
        let int_len = b.iter().take_while(|c| c.is_ascii_digit()).count();
        let mut v: u128 = 0;
        for &c in &b[..int_len] {
            if v > LIMIT / 10 {
                return false;
            }
            v = v * 10 + u128::from(c - b'0');
            if v > LIMIT {
                return false;
            }
        }
        s = &s[int_len..];
        let mut frac = "";
        if s.starts_with('.') {
            s = &s[1..];
            let n = s.bytes().take_while(u8::is_ascii_digit).count();
            frac = &s[..n];
            s = &s[n..];
        }
        if int_len == 0 && frac.is_empty() {
            return false;
        }
        let unit_len = s
            .bytes()
            .take_while(|c| !(*c == b'.' || c.is_ascii_digit()))
            .count();
        if unit_len == 0 {
            return false;
        }
        let unit: u128 = match &s[..unit_len] {
            "ns" => 1,
            "us" | "\u{b5}s" | "\u{3bc}s" => 1_000,
            "ms" => 1_000_000,
            "s" => 1_000_000_000,
            "m" => 60_000_000_000,
            "h" => 3_600_000_000_000,
            _ => return false,
        };
        s = &s[unit_len..];
        if v > LIMIT / unit {
            return false;
        }
        v *= unit;
        let digits = frac.trim_end_matches('0');
        if !digits.is_empty() {
            let take = digits.len().min(30);
            let f: u128 = digits[..take].parse().unwrap_or(0);
            v += f * unit / 10u128.pow(take as u32);
            if v > LIMIT {
                return false;
            }
        }
        total += v;
        if total > LIMIT {
            return false;
        }
    }
    neg || total < LIMIT
}

/// The settings column: Go's `json.Marshal` of `conns.Settings`, every
/// field `omitempty`.
pub fn settings_json(s: &Settings) -> Value {
    let mut m = Map::new();
    for (k, v) in [
        ("host", &s.host),
        ("database", &s.database),
        ("user", &s.user),
        ("ssl", &s.ssl),
        ("path", &s.path),
        ("endpoint", &s.endpoint),
        ("region", &s.region),
        ("account_id", &s.account_id),
        ("bucket", &s.bucket),
        ("access_key_id", &s.access_key_id),
        ("address", &s.address),
        ("auth", &s.auth),
        ("key_in", &s.key_in),
        ("key_name", &s.key_name),
        ("username", &s.username),
    ] {
        if !v.is_empty() {
            m.insert(k.into(), json!(v));
        }
    }
    if s.port != 0 {
        m.insert("port".into(), json!(s.port));
    }
    if s.raw {
        m.insert("raw".into(), json!(true));
    }
    if !s.headers.is_empty() {
        m.insert("headers".into(), json!(s.headers));
    }
    if !s.via.is_empty() {
        m.insert("via".into(), json!(s.via));
    }
    Value::Object(m)
}

/// A JSON object as Go's encoding/json writes a struct: the fields in the
/// order given, each value already JSON.
fn go_object(fields: &[(&str, String)]) -> String {
    let body: Vec<String> = fields
        .iter()
        .map(|(k, v)| format!("{}:{v}", go_string(k)))
        .collect();
    format!("{{{}}}", body.join(","))
}

/// A string as Go's encoding/json writes it, escaping `<`, `>` and `&` for
/// HTML as Go does.
fn go_string(s: &str) -> String {
    let q = Value::from(s).to_string();
    let mut out = String::with_capacity(q.len());
    for c in q.chars() {
        match c {
            '<' => out.push_str("\\u003c"),
            '>' => out.push_str("\\u003e"),
            '&' => out.push_str("\\u0026"),
            '\u{2028}' => out.push_str("\\u2028"),
            '\u{2029}' => out.push_str("\\u2029"),
            c => out.push(c),
        }
    }
    out
}

/// A map as Go writes one: keys sorted.
fn go_map(h: &HashMap<String, String>) -> String {
    let mut keys: Vec<&String> = h.keys().collect();
    keys.sort();
    let fields: Vec<(&str, String)> = keys
        .into_iter()
        .map(|k| (k.as_str(), go_string(&h[k])))
        .collect();
    go_object(&fields)
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::panic)]
mod tests {
    use super::*;

    /// testdata/conns.json is what the Go server's internal/conns answers
    /// for each case: `Parse`, and `Clean` with `Source` on what it
    /// accepts. Made by a throwaway Go program calling those functions.
    #[test]
    fn answers_as_go() {
        let text = include_str!(concat!(env!("CARGO_MANIFEST_DIR"), "/testdata/conns.json"));
        let v: Value = serde_json::from_str(text).unwrap();
        let mut failed = Vec::new();
        for c in v["parse"].as_array().unwrap() {
            let kind = c["Kind"].as_str().unwrap();
            let input = c["In"].as_str().unwrap();
            let want_err = c["err"].as_str().unwrap();
            let got = parse(kind, input.trim());
            let ok = match &got {
                Err(e) => e == want_err,
                Ok((s, secret)) => {
                    want_err.is_empty()
                        && *s == Settings::from_json(&c["settings"])
                        && secret == c["secret"].as_str().unwrap()
                }
            };
            if !ok {
                failed.push(format!("parse {kind} {input:?}: got {got:?}, want {c}"));
            }
        }
        for c in v["clean"].as_array().unwrap() {
            let kind = c["kind"].as_str().unwrap();
            let input = Settings::from_json(&c["in"]);
            let secret = c["secret"].as_str().unwrap();
            let want_err = c["err"].as_str().unwrap();
            let got = clean(kind, &input, secret);
            let ok = match &got {
                Err(e) => e == want_err,
                Ok(s) => {
                    let (driver, dsn) = source(kind, s, secret);
                    want_err.is_empty()
                        && *s == Settings::from_json(&c["out"])
                        && driver == c["driver"].as_str().unwrap()
                        && dsn == c["dsn"].as_str().unwrap()
                }
            };
            if !ok {
                let src = got.as_ref().map(|s| source(kind, s, secret)).ok();
                failed.push(format!(
                    "clean {kind} {input:?}: got {got:?} {src:?}, want {c}"
                ));
            }
        }
        assert!(failed.is_empty(), "{}", failed.join("\n"));
    }

    #[test]
    fn durations_as_go_reads_them() {
        for ok in [
            "0",
            "5s",
            "1m30s",
            ".5s",
            "1.5h",
            "-3ms",
            "+2us",
            "1\u{b5}s",
            "9223372036s",
        ] {
            assert!(go_duration(ok), "{ok}");
        }
        for bad in ["", "5", "s", ".s", "1x", "9223372037s", "1.s.", "--1s"] {
            assert!(!go_duration(bad), "{bad}");
        }
    }
}
