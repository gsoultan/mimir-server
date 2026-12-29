// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! A PostgreSQL connection string, as a URL or as libpq's `key=value`
//! pairs, turned into dbio's settings: what caduceus's `wire.ParseConfig`
//! does. What the string leaves out comes from the `PG*` environment
//! variables. A setting dbio can't follow is refused by name, with what to
//! do instead, rather than left out silently: most are there to keep the
//! connection safe.

use std::collections::HashMap;
use std::net::IpAddr;
use std::path::Path;
use std::time::Duration;

use dbio_postgres::{ChannelBinding, Config, Host, SslMode, TargetSessionAttrs};

use super::source::{trusted_roots, CONNECT_TIMEOUT, TIMEOUT};
use crate::gourl::{self, atoi};
use crate::text::go_quote;

type Settings = HashMap<String, String>;

/// Settings about the connection rather than the session. Any other is one
/// of the server's own (`search_path`, `timezone`) and is sent to it.
const CONNECTION: &[&str] = &[
    "host",
    "hostaddr",
    "port",
    "user",
    "password",
    "dbname",
    "application_name",
    "fallback_application_name",
    "options",
    "client_encoding",
    "replication",
    "connect_timeout",
    "sslmode",
    "requiressl",
    "sslrootcert",
    "sslcert",
    "sslkey",
    "sslcertmode",
    "sslnegotiation",
    "sslsni",
    "sslcompression",
    "sslcrl",
    "sslcrldir",
    "ssl_min_protocol_version",
    "ssl_max_protocol_version",
    "channel_binding",
    "target_session_attrs",
    "load_balance_hosts",
    "min_protocol_version",
    "max_protocol_version",
    "gssencmode",
    "requirepeer",
    "keepalives",
    "keepalives_idle",
    "keepalives_interval",
    "keepalives_count",
    "tcp_user_timeout",
    // Kerberos and OAuth logins, which neither server has a way to do.
    "krbsrvname",
    "krbspn",
    "gsslib",
    "gssdelegation",
    "oauth_issuer",
    "oauth_client_id",
    "oauth_client_secret",
    "oauth_scope",
    // pgx's own, which say how a program should hold its connections.
    "statement_cache_capacity",
    "description_cache_capacity",
    "default_query_exec_mode",
    "min_read_buffer_size",
    "pool_max_conns",
    "pool_min_conns",
    "pool_min_idle_conns",
    "pool_max_conn_lifetime",
    "pool_max_conn_lifetime_jitter",
    "pool_max_conn_idle_time",
    "pool_health_check_period",
];

/// Settings that aren't supported whatever they say, and what to do
/// instead.
const REFUSED: &[(&str, &str)] = &[
    ("service", WRITE_THEM_OUT),
    ("servicefile", WRITE_THEM_OUT),
    ("passfile", "put the password in the connection string"),
    ("scram_client_key", "give the password instead"),
    ("scram_server_key", "give the password instead"),
    (
        "require_auth",
        "take it out, and use sslmode=verify-full to be sure of the server",
    ),
    ("sslpassword", "use a key file without a password"),
    ("sslkeylogfile", "take it out"),
];

const WRITE_THEM_OUT: &str = "write the service's settings into the connection string";

const ENVIRONMENT: &[(&str, &str)] = &[
    ("PGHOST", "host"),
    ("PGPORT", "port"),
    ("PGDATABASE", "dbname"),
    ("PGUSER", "user"),
    ("PGPASSWORD", "password"),
    ("PGSSLMODE", "sslmode"),
    ("PGSSLROOTCERT", "sslrootcert"),
    ("PGSSLCERT", "sslcert"),
    ("PGSSLKEY", "sslkey"),
    ("PGAPPNAME", "application_name"),
    ("PGCONNECT_TIMEOUT", "connect_timeout"),
    ("PGTARGETSESSIONATTRS", "target_session_attrs"),
    ("PGMINPROTOCOLVERSION", "min_protocol_version"),
    ("PGMAXPROTOCOLVERSION", "max_protocol_version"),
    ("PGREQUIREAUTH", "require_auth"),
    ("PGCHANNELBINDING", "channel_binding"),
    ("PGSSLNEGOTIATION", "sslnegotiation"),
    ("PGSSLSNI", "sslsni"),
    ("PGTCPUSERTIMEOUT", "tcp_user_timeout"),
    ("PGGSSENCMODE", "gssencmode"),
    ("PGHOSTADDR", "hostaddr"),
    ("PGSSLCRL", "sslcrl"),
    ("PGSSLCRLDIR", "sslcrldir"),
    ("PGSSLCERTMODE", "sslcertmode"),
    ("PGSSLMINPROTOCOLVERSION", "ssl_min_protocol_version"),
    ("PGSSLMAXPROTOCOLVERSION", "ssl_max_protocol_version"),
    ("PGREQUIREPEER", "requirepeer"),
    ("PGLOADBALANCEHOSTS", "load_balance_hosts"),
    ("PGOPTIONS", "options"),
    ("PGTZ", "timezone"),
    ("PGGEQO", "geqo"),
];

/// A string that can't be read, in Go's words after the driver's name.
fn invalid(why: impl std::fmt::Display) -> String {
    format!("invalid connection string: {why}")
}

/// A setting this server can't follow, and what to do instead.
fn unsupported(setting: impl std::fmt::Display, instead: &str) -> String {
    format!("the connection setting {setting} isn't supported here; {instead}")
}

/// The settings a connection string spells out, and the environment's for
/// those it leaves out.
pub(super) fn settings(text: &str) -> Result<Settings, String> {
    settings_in(text, |name| std::env::var(name).ok())
}

/// The same with an environment of the caller's.
fn settings_in(text: &str, env: impl Fn(&str) -> Option<String>) -> Result<Settings, String> {
    let url = text.starts_with("postgres://") || text.starts_with("postgresql://");
    let mut all = if url {
        from_url(text).ok_or_else(|| "invalid connection string".to_owned())?
    } else {
        from_keywords(text)?
    };
    for (name, key) in ENVIRONMENT {
        if !all.contains_key(*key) {
            if let Some(v) = env(name) {
                all.insert((*key).to_owned(), v);
            }
        }
    }
    Ok(all)
}

/// A URL's host part taken apart into hosts and ports, either of which may
/// be left out. A host in brackets is an IPv6 address, and one
/// percent-encoded a socket's directory.
fn hosts_and_ports(text: &str) -> (Vec<String>, Vec<String>) {
    text.split(',')
        .map(|part| {
            let (host, port) = match part.strip_prefix('[') {
                Some(rest) => {
                    let (h, p) = rest.split_once(']').unwrap_or((rest, ""));
                    (h, p.strip_prefix(':').unwrap_or(p))
                }
                None => part.split_once(':').unwrap_or((part, "")),
            };
            let host = gourl::path_unescape(host).unwrap_or_else(|_| host.to_owned());
            (host, port.to_owned())
        })
        .unzip()
}

fn from_url(text: &str) -> Option<Settings> {
    // The hosts are cut out first: a URL can't have several.
    let (scheme, rest) = text.split_once("://")?;
    let (authority, after) = rest.split_at(rest.find(['/', '?']).unwrap_or(rest.len()));
    let (login, hosts) = authority.split_at(authority.rfind('@').map_or(0, |i| i + 1));
    let parsed = gourl::parse(&format!("{scheme}://{login}{after}")).ok()?;
    let query = parsed.query();
    let mut all = Settings::new();
    let mut set = |key: &str, value: String| all.insert(key.to_owned(), value);
    if let Some((user, password)) = parsed.user {
        set("user", user);
        if let Some(p) = password {
            set("password", p);
        }
    }
    let (hosts, ports) = hosts_and_ports(hosts);
    let (hosts, ports) = (hosts.join(","), ports.join(","));
    if !hosts.is_empty() {
        set("host", hosts);
        if !ports.trim_matches(',').is_empty() {
            set("port", ports);
        }
    }
    let database = parsed.path.strip_prefix('/').unwrap_or(&parsed.path);
    if !database.is_empty() {
        set("dbname", database.to_owned());
    }
    for (k, v) in query {
        set(&k, v);
    }
    Some(all)
}

/// libpq's `key=value` pairs: a value may stand in single quotes, and a
/// backslash keeps the character after it.
fn from_keywords(text: &str) -> Result<Settings, String> {
    let mut all = Settings::new();
    let mut text = text.trim();
    while !text.is_empty() {
        let (key, rest) = text
            .split_once('=')
            .filter(|(key, _)| !key.is_empty())
            .ok_or_else(|| "invalid connection string".to_owned())?;
        let (value, rest) = keyword_value(rest.trim_start_matches([' ', '\t', '\n', '\r']))?;
        all.insert(key.trim().to_owned(), value);
        text = rest.trim();
    }
    Ok(all)
}

/// A value, and the text after it.
fn keyword_value(text: &str) -> Result<(String, &str), String> {
    let inside = text.strip_prefix('\'');
    let quoted = inside.is_some();
    let mut value = String::new();
    let mut chars = inside.unwrap_or(text).chars();
    loop {
        let before = chars.as_str();
        match chars.next() {
            None if quoted => return Err(invalid("unterminated quoted value")),
            None => return Ok((value, "")),
            Some('\\') => value.push(chars.next().unwrap_or('\\')),
            Some('\'') if quoted => return Ok((value, chars.as_str())),
            Some(' ' | '\t' | '\n' | '\r') if !quoted => return Ok((value, before)),
            Some(c) => value.push(c),
        }
    }
}

/// A server a string names: what it is called, the address to reach it at
/// when one is given, and its port.
#[derive(Clone, Debug, PartialEq)]
pub(super) struct End {
    pub host: String,
    pub addr: String,
    pub port: u16,
}

impl End {
    /// Where the connection goes.
    pub(super) fn dialled(&self) -> &str {
        if self.addr.is_empty() {
            &self.host
        } else {
            &self.addr
        }
    }
}

/// The servers to try, in order.
pub(super) fn ends(all: &Settings) -> Result<Vec<End>, String> {
    let list = |key: &str| -> Vec<String> {
        let text = all.get(key).map_or("", String::as_str);
        text.split(',').map(str::to_owned).collect()
    };
    let (mut hosts, ports, mut addrs) = (list("host"), list("port"), list("hostaddr"));
    if addrs.iter().all(String::is_empty) && addrs.len() == 1 {
        addrs = vec![String::new(); hosts.len()];
    } else if hosts.iter().all(String::is_empty) && hosts.len() == 1 {
        hosts = vec![String::new(); addrs.len()];
    }
    if addrs.len() != hosts.len() {
        return Err(invalid(format_args!(
            "{} addresses in hostaddr for {} hosts",
            addrs.len(),
            hosts.len()
        )));
    }
    if let Some(a) = addrs
        .iter()
        .find(|a| !a.is_empty() && a.parse::<IpAddr>().is_err())
    {
        let a = go_quote(a);
        return Err(invalid(format_args!(
            "hostaddr {a} is not a numeric IP address"
        )));
    }
    if ports.len() != 1 && ports.len() != hosts.len() {
        return Err(invalid(format_args!(
            "{} ports for {} hosts",
            ports.len(),
            hosts.len()
        )));
    }
    let ports = ports.iter().cycle();
    std::iter::zip(hosts, addrs)
        .zip(ports)
        .map(|((host, addr), port)| {
            let port = port_number(port)?;
            let host = match (host.is_empty(), addr.is_empty()) {
                (false, _) => host,
                (true, false) => addr.clone(),
                (true, true) => default_host(port),
            };
            Ok(End { host, addr, port })
        })
        .collect()
}

/// A port, 5432 when none is given.
fn port_number(text: &str) -> Result<u16, String> {
    if text.is_empty() {
        return Ok(5432);
    }
    text.parse()
        .ok()
        .filter(|p| *p != 0 && text.bytes().all(|b| b.is_ascii_digit()))
        .ok_or_else(|| invalid("port is not a port number"))
}

/// This machine: through its socket when a server listens on one.
fn default_host(port: u16) -> String {
    ["/var/run/postgresql", "/private/tmp", "/tmp"]
        .into_iter()
        .find(|dir| Path::new(&format!("{dir}/.s.PGSQL.{port}")).exists())
        .unwrap_or("localhost")
        .to_owned()
}

/// The user and the database, which is called like the user unless named.
pub(super) fn login(all: &Settings) -> Result<(String, String), String> {
    let given = |key: &str| all.get(key).filter(|v| !v.is_empty()).cloned();
    let user = given("user")
        .or_else(|| std::env::var("USER").ok())
        .or_else(|| std::env::var("LOGNAME").ok())
        .ok_or_else(|| invalid("no user given and the current one is unknown"))?;
    let database = given("dbname").unwrap_or_else(|| user.clone());
    Ok((user, database))
}

/// The settings being turned into dbio's.
struct Reader<'a> {
    all: &'a Settings,
    cfg: Config,
}

/// dbio's settings for a connection string.
pub(super) fn config(dsn: &str) -> Result<Config, String> {
    config_of(&settings(dsn)?)
}

fn config_of(all: &Settings) -> Result<Config, String> {
    for (key, instead) in REFUSED {
        if all.get(*key).is_some_and(|v| !v.is_empty()) {
            return Err(unsupported(key, instead));
        }
    }
    let mut r = Reader {
        all,
        cfg: Config::new(),
    };
    r.login()?;
    r.waits()?;
    r.protocol()?;
    r.servers()?;
    r.encryption()?;
    r.session()?;
    Ok(r.cfg)
}

impl<'a> Reader<'a> {
    /// A setting, empty when it isn't given.
    fn get(&self, key: &str) -> &'a str {
        self.all.get(key).map_or("", String::as_str)
    }

    /// What `key` says, by the words it may be; `usual` when it isn't
    /// given.
    fn choice<T: Copy>(&self, key: &str, usual: T, words: &[(&str, T)]) -> Result<T, String> {
        let v = self.get(key);
        if v.is_empty() {
            return Ok(usual);
        }
        words.iter().find(|w| w.0 == v).map(|w| w.1).ok_or_else(|| {
            let names: Vec<_> = words.iter().map(|w| w.0).collect();
            let (v, names) = (go_quote(v), names.join(", "));
            invalid(format_args!("{key} {v} is not one of {names}"))
        })
    }

    /// Checks that a setting which changes nothing here is a number.
    fn whole_number(&self, key: &str) -> Result<(), String> {
        let v = self.get(key);
        if v.is_empty() || atoi(v).is_some_and(|n| n >= 0) {
            return Ok(());
        }
        Err(invalid(format_args!(
            "{key} is not a whole number of at least 0"
        )))
    }

    fn login(&mut self) -> Result<(), String> {
        let (user, database) = login(self.all)?;
        for (what, v) in [("user", &user), ("database", &database)] {
            if v.contains('\0') {
                return Err(invalid(format_args!("the {what} name holds a NUL byte")));
            }
        }
        self.cfg.user(&user).dbname(&database);
        // None at all is told apart from an empty one by the driver, which
        // says so when the server asks for it.
        if let Some(p) = self.all.get("password") {
            self.cfg.password(p);
        }
        match self.get("replication") {
            "" | "false" | "off" | "no" | "0" => Ok(()),
            _ => Err(unsupported(
                "replication",
                "take it out: a replication connection can't run queries",
            )),
        }
    }

    /// How long connecting may take, and the settings that keep an idle
    /// connection alive: a query here has a bound of its own.
    fn waits(&mut self) -> Result<(), String> {
        let given = self.get("connect_timeout");
        let wait = match atoi(given) {
            _ if given.is_empty() => CONNECT_TIMEOUT,
            // libpq's 0 is no bound at all; here a look has one.
            Some(0) => TIMEOUT,
            Some(n) if n > 0 => Duration::from_secs(n.unsigned_abs()).min(TIMEOUT),
            _ => return Err(invalid("connect_timeout is not a number of seconds")),
        };
        self.cfg.connect_timeout(wait);
        if !matches!(self.get("keepalives"), "" | "0" | "1") {
            return Err(invalid("keepalives is not 0 or 1"));
        }
        for key in [
            "keepalives_idle",
            "keepalives_interval",
            "keepalives_count",
            "tcp_user_timeout",
        ] {
            self.whole_number(key)?;
        }
        Ok(())
    }

    fn protocol(&mut self) -> Result<(), String> {
        let version = |key: &str| match self.get(key) {
            "" => Ok(None),
            "3.0" => Ok(Some(0)),
            "3.2" | "latest" => Ok(Some(2)),
            v => Err(invalid(format_args!("{key}={v} is not 3.0, 3.2 or latest"))),
        };
        let (min, max) = (
            version("min_protocol_version")?,
            version("max_protocol_version")?,
        );
        if min.is_some_and(|min| max.is_some_and(|max| min > max)) {
            return Err(invalid(
                "min_protocol_version is newer than max_protocol_version",
            ));
        }
        let min = min.unwrap_or(0);
        self.cfg
            .min_protocol_version(min)
            .max_protocol_version(max.unwrap_or(min));
        Ok(())
    }

    fn servers(&mut self) -> Result<(), String> {
        let ends = ends(self.all)?;
        let named = |e: &&End| !e.addr.is_empty() && e.addr != e.host;
        if self.mode()? == SslMode::VerifyFull && ends.iter().any(|e| named(&e)) {
            return Err(unsupported(
                "hostaddr with sslmode=verify-full",
                "leave hostaddr out, or use sslmode=verify-ca",
            ));
        }
        for (i, e) in ends.iter().enumerate() {
            if i == 0 {
                self.cfg.host(e.dialled(), e.port);
            } else {
                self.cfg.add_host(e.dialled(), e.port);
            }
        }
        let socket = |h: &Host| matches!(h, Host::Unix(..));
        if !self.get("requirepeer").is_empty() && self.cfg.hosts().iter().any(socket) {
            return Err(unsupported("requirepeer", "take it out"));
        }
        let attrs = self.choice(
            "target_session_attrs",
            TargetSessionAttrs::Any,
            &[
                ("any", TargetSessionAttrs::Any),
                ("read-write", TargetSessionAttrs::ReadWrite),
                ("read-only", TargetSessionAttrs::ReadOnly),
                ("primary", TargetSessionAttrs::Primary),
                ("standby", TargetSessionAttrs::Standby),
                ("prefer-standby", TargetSessionAttrs::PreferStandby),
            ],
        )?;
        let random = self.choice(
            "load_balance_hosts",
            false,
            &[("disable", false), ("random", true)],
        )?;
        self.cfg
            .target_session_attrs(attrs)
            .load_balance_hosts(random);
        Ok(())
    }

    /// The TLS mode. `sslrootcert=system` checks the name too, and takes
    /// nothing weaker: the system's roots vouch for everyone.
    fn mode(&self) -> Result<SslMode, String> {
        let given = self.get("sslmode");
        if self.get("sslrootcert") == "system" {
            if !matches!(given, "" | "verify-full") {
                let v = go_quote(given);
                return Err(invalid(format_args!(
                    "sslrootcert=system needs sslmode=verify-full, not {v}"
                )));
            }
            return Ok(SslMode::VerifyFull);
        }
        let usual = match self.get("requiressl") {
            "1" => SslMode::Require,
            _ => SslMode::Prefer,
        };
        self.choice(
            "sslmode",
            usual,
            &[
                ("disable", SslMode::Disable),
                ("allow", SslMode::Disable),
                ("prefer", SslMode::Prefer),
                ("require", SslMode::Require),
                ("verify-ca", SslMode::VerifyCa),
                ("verify-full", SslMode::VerifyFull),
            ],
        )
    }

    fn encryption(&mut self) -> Result<(), String> {
        let mode = self.mode()?;
        self.cfg.ssl_mode(mode);
        let binding = self.choice(
            "channel_binding",
            ChannelBinding::Prefer,
            &[
                ("disable", ChannelBinding::Disable),
                ("prefer", ChannelBinding::Prefer),
                ("require", ChannelBinding::Require),
            ],
        )?;
        self.cfg.channel_binding(binding);
        if self.choice(
            "gssencmode",
            false,
            &[("disable", false), ("prefer", false), ("require", true)],
        )? {
            return Err(unsupported(
                "gssencmode=require",
                "use sslmode=require to keep the connection private",
            ));
        }
        if mode == SslMode::Disable {
            return Ok(());
        }
        self.tls_details()?;
        let roots = self.get("sslrootcert");
        let checked = matches!(mode, SslMode::VerifyCa | SslMode::VerifyFull);
        if checked || (mode == SslMode::Require && !roots.is_empty()) {
            self.revocation()?;
        }
        if !matches!(roots, "" | "system") {
            self.cfg.ssl_root_cert(roots);
        } else if checked {
            // The roots this machine trusts, a company's own among them.
            if let Some(file) = trusted_roots() {
                self.cfg.ssl_root_cert(file);
            }
        }
        self.certificate()
    }

    /// Revocation lists, which a checked certificate would be looked up in.
    fn revocation(&self) -> Result<(), String> {
        let given = ["sslcrl", "sslcrldir"]
            .into_iter()
            .find(|k| !self.get(k).is_empty());
        given.map_or(Ok(()), |key| Err(unsupported(key, "take it out")))
    }

    /// How TLS starts and which versions it may use.
    fn tls_details(&self) -> Result<(), String> {
        let direct = [("postgres", false), ("direct", true)];
        if self.choice("sslnegotiation", false, &direct)? {
            return Err(unsupported(
                "sslnegotiation=direct",
                "take it out: the connection asks for encryption first, as every server allows",
            ));
        }
        if self.get("sslsni") == "0" {
            return Err(unsupported("sslsni=0", "take it out"));
        }
        let versions = &[("TLSv1", 0), ("TLSv1.1", 1), ("TLSv1.2", 2), ("TLSv1.3", 3)];
        let oldest = self.choice("ssl_min_protocol_version", 2, versions)?;
        let newest = self.choice("ssl_max_protocol_version", 3, versions)?;
        if newest < oldest {
            return Err(invalid(
                "ssl_max_protocol_version is below ssl_min_protocol_version",
            ));
        }
        if oldest == 3 {
            return Err(unsupported(
                "ssl_min_protocol_version=TLSv1.3",
                "take it out: the newest version both sides have is used, 1.2 at least",
            ));
        }
        if newest < 3 {
            return Err(unsupported(
                "ssl_max_protocol_version",
                "take it out: versions 1.2 and 1.3 are used",
            ));
        }
        Ok(())
    }

    /// The certificate this side shows the server.
    fn certificate(&mut self) -> Result<(), String> {
        #[derive(Clone, Copy, PartialEq)]
        enum Show {
            Allow,
            Never,
            Must,
        }
        let words = [
            ("disable", Show::Never),
            ("allow", Show::Allow),
            ("require", Show::Must),
        ];
        let show = self.choice("sslcertmode", Show::Allow, &words)?;
        if show == Show::Must {
            return Err(unsupported(
                "sslcertmode=require",
                "take it out: the certificate is sent whenever the server asks for it",
            ));
        }
        let (cert, key) = (self.get("sslcert"), self.get("sslkey"));
        if show == Show::Never || (cert.is_empty() && key.is_empty()) {
            return Ok(());
        }
        if cert.is_empty() || key.is_empty() {
            return Err(invalid("sslcert and sslkey must be given together"));
        }
        self.cfg.ssl_client_cert(cert, key);
        Ok(())
    }

    /// What the session starts with: its name and the server's own
    /// settings, which travel as `-c name=value` options.
    fn session(&mut self) -> Result<(), String> {
        let name = [
            self.get("application_name"),
            self.get("fallback_application_name"),
        ];
        let name = name.into_iter().find(|n| !n.is_empty());
        let mut own: Vec<(&String, &String)> = self
            .all
            .iter()
            .filter(|(k, _)| !CONNECTION.contains(&k.as_str()))
            .filter(|(k, _)| !REFUSED.iter().any(|r| r.0 == *k))
            .collect();
        own.sort();
        let mut options = self.get("options").to_owned();
        for (k, v) in own {
            if !options.is_empty() {
                options.push(' ');
            }
            options.push_str("-c ");
            for c in k.chars().chain(['=']).chain(v.chars()) {
                if c.is_ascii_whitespace() || c == '\\' || c == '\x0b' {
                    options.push('\\');
                }
                options.push(c);
            }
        }
        if options.contains('\0') || name.is_some_and(|n| n.contains('\0')) {
            return Err(invalid("a setting holds a NUL byte"));
        }
        if !options.is_empty() {
            self.cfg.options(&options);
        }
        if let Some(name) = name {
            self.cfg.application_name(name);
        }
        Ok(())
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    /// What the string alone says, whatever the environment of the tests.
    fn alone(dsn: &str) -> Result<Settings, String> {
        settings_in(dsn, |_| None)
    }

    fn config(dsn: &str) -> Result<Config, String> {
        config_of(&alone(dsn)?)
    }

    #[test]
    fn the_environment_fills_in_what_is_left_out() {
        let env = |name: &str| match name {
            "PGHOST" => Some("db".to_owned()),
            "PGUSER" => Some("eva".to_owned()),
            _ => None,
        };
        let all = settings_in("host=a dbname=shop", env).unwrap();
        assert_eq!(all["host"], "a");
        assert_eq!(login(&all).unwrap(), ("eva".into(), "shop".into()));
    }

    /// testdata/dsns.json holds what caduceus reads in connection strings,
    /// or why it refuses them.
    #[test]
    fn strings_read_as_go_reads_them() {
        let all: serde_json::Value =
            serde_json::from_str(include_str!("../../testdata/dsns.json")).unwrap();
        for want in all["dsns"].as_array().unwrap() {
            let dsn = want["dsn"].as_str().unwrap();
            let got = config(dsn);
            if let Some(why) = want["err"].as_str() {
                assert_eq!(got.err().as_deref(), Some(why), "{dsn}");
                continue;
            }
            got.unwrap();
            let read = alone(dsn).unwrap();
            let ends = ends(&read).unwrap();
            let ends: Vec<_> = ends
                .iter()
                .map(|e| serde_json::json!({"host": e.host, "addr": e.addr, "port": e.port}))
                .collect();
            assert_eq!(&serde_json::Value::from(ends), &want["ends"], "{dsn}");
            let (user, database) = login(&read).unwrap();
            assert_eq!(want["user"], user, "{dsn}");
            assert_eq!(want["database"], database, "{dsn}");
        }
    }

    #[test]
    fn settings_nothing_here_follows_are_refused_by_name() {
        for setting in [
            "service=shop",
            "passfile=/x",
            "require_auth=scram-sha-256",
            "scram_client_key=x",
            "sslpassword=x",
            "sslnegotiation=direct sslmode=require",
            "sslsni=0",
            "gssencmode=require",
            "sslcertmode=require",
            "ssl_min_protocol_version=TLSv1.3",
            "ssl_max_protocol_version=TLSv1.2",
            "replication=database",
            "requirepeer=postgres host=/tmp",
            "hostaddr=10.0.0.1 sslmode=verify-full",
            "sslcrl=/x sslmode=verify-ca",
        ] {
            let why = config(&format!("host=a user=u {setting}")).unwrap_err();
            let name = setting.split('=').next().unwrap();
            assert!(why.contains(name), "{setting}: {why}");
            assert!(
                why.contains("isn't supported here; "),
                "says what to do: {why}"
            );
        }
        // Where they would change nothing they are left at that.
        for setting in [
            "sslsni=0 sslmode=disable",
            "sslcrl=/x sslmode=require",
            "requirepeer=postgres",
            "hostaddr=10.0.0.1 sslmode=verify-ca",
            "replication=false",
            "service=",
        ] {
            assert!(
                config(&format!("host=a user=u {setting}")).is_ok(),
                "{setting}"
            );
        }
    }

    #[test]
    fn a_password_is_never_said() {
        let why = config("host=a user=u password=hunter2 port=x").unwrap_err();
        assert!(!why.contains("hunter2"));
    }
}
