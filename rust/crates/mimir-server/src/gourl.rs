// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! The parts of Go's net/url and net that saved connections lean on, so an
//! address or connection string is read and written as the Go server reads
//! and writes it: `url.Parse`, `(*URL).String`, the escaping functions and
//! `net.SplitHostPort` / `net.JoinHostPort`.

/// The ways Go escapes a part of a URL (its `encoding` modes).
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Mode {
    Path,
    PathSegment,
    Host,
    Zone,
    UserPassword,
    QueryComponent,
    Fragment,
}

/// Go's `shouldEscape`.
fn should_escape(c: u8, mode: Mode) -> bool {
    if c.is_ascii_alphanumeric() {
        return false;
    }
    if matches!(mode, Mode::Host | Mode::Zone)
        && matches!(
            c,
            b'!' | b'$'
                | b'&'
                | b'\''
                | b'('
                | b')'
                | b'*'
                | b'+'
                | b','
                | b';'
                | b'='
                | b':'
                | b'['
                | b']'
                | b'<'
                | b'>'
                | b'"'
        )
    {
        return false;
    }
    match c {
        b'-' | b'_' | b'.' | b'~' => return false,
        b'$' | b'&' | b'+' | b',' | b'/' | b':' | b';' | b'=' | b'?' | b'@' => match mode {
            Mode::Path => return c == b'?',
            Mode::PathSegment => return matches!(c, b'/' | b';' | b',' | b'?'),
            Mode::UserPassword => return matches!(c, b'@' | b'/' | b'?' | b':'),
            Mode::QueryComponent => return true,
            Mode::Fragment => return false,
            Mode::Host | Mode::Zone => {}
        },
        _ => {}
    }
    !(mode == Mode::Fragment && matches!(c, b'!' | b'(' | b')' | b'*'))
}

fn unhex(c: u8) -> u8 {
    match c {
        b'0'..=b'9' => c - b'0',
        b'a'..=b'f' => c - b'a' + 10,
        b'A'..=b'F' => c - b'A' + 10,
        _ => 0,
    }
}

/// Go's `unescape`: the error is Go's message.
pub fn unescape(s: &str, mode: Mode) -> Result<String, String> {
    let b = s.as_bytes();
    let mut i = 0;
    while i < b.len() {
        match b[i] {
            b'%' => {
                if i + 2 >= b.len()
                    || !b[i + 1].is_ascii_hexdigit()
                    || !b[i + 2].is_ascii_hexdigit()
                {
                    let end = (i + 3).min(b.len());
                    return Err(format!(
                        "invalid URL escape {}",
                        crate::text::go_quote(&String::from_utf8_lossy(&b[i..end]))
                    ));
                }
                let esc = &b[i..i + 3];
                if mode == Mode::Host && unhex(b[i + 1]) < 8 && esc != b"%25" {
                    return Err(format!(
                        "invalid URL escape {}",
                        crate::text::go_quote(&String::from_utf8_lossy(esc))
                    ));
                }
                if mode == Mode::Zone {
                    let v = (unhex(b[i + 1]) << 4) | unhex(b[i + 2]);
                    if esc != b"%25" && v != b' ' && should_escape(v, Mode::Host) {
                        return Err(format!(
                            "invalid URL escape {}",
                            crate::text::go_quote(&String::from_utf8_lossy(esc))
                        ));
                    }
                }
                i += 3;
            }
            c => {
                if matches!(mode, Mode::Host | Mode::Zone) && c < 0x80 && should_escape(c, mode) {
                    return Err(format!(
                        "invalid character {} in host name",
                        crate::text::go_quote(&(c as char).to_string())
                    ));
                }
                i += 1;
            }
        }
    }
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        match b[i] {
            b'%' => {
                out.push((unhex(b[i + 1]) << 4) | unhex(b[i + 2]));
                i += 3;
            }
            b'+' if mode == Mode::QueryComponent => {
                out.push(b' ');
                i += 1;
            }
            c => {
                out.push(c);
                i += 1;
            }
        }
    }
    // Go strings hold any bytes; an escape that makes broken UTF-8 is
    // carried as the replacement character.
    Ok(String::from_utf8(out)
        .unwrap_or_else(|e| String::from_utf8_lossy(e.as_bytes()).into_owned()))
}

/// Go's `escape`.
pub fn escape(s: &str, mode: Mode) -> String {
    const HEX: &[u8; 16] = b"0123456789ABCDEF";
    let mut out = String::with_capacity(s.len());
    for &c in s.as_bytes() {
        if c == b' ' && mode == Mode::QueryComponent {
            out.push('+');
        } else if should_escape(c, mode) {
            out.push('%');
            out.push(HEX[(c >> 4) as usize] as char);
            out.push(HEX[(c & 15) as usize] as char);
        } else {
            out.push(c as char);
        }
    }
    out
}

/// `url.QueryEscape`.
pub fn query_escape(s: &str) -> String {
    escape(s, Mode::QueryComponent)
}

/// `url.PathEscape`.
pub fn path_escape(s: &str) -> String {
    escape(s, Mode::PathSegment)
}

/// `url.QueryUnescape`.
pub fn query_unescape(s: &str) -> Result<String, String> {
    unescape(s, Mode::QueryComponent)
}

/// `url.PathUnescape`.
pub fn path_unescape(s: &str) -> Result<String, String> {
    unescape(s, Mode::PathSegment)
}

/// A URL as Go's `url.Parse` reads it (the fields used here).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Url {
    pub scheme: String,
    pub opaque: String,
    /// The user name and, when one was given, the password.
    pub user: Option<(String, Option<String>)>,
    pub host: String,
    pub path: String,
    pub raw_query: String,
}

impl Url {
    /// `(*URL).Hostname`.
    pub fn hostname(&self) -> &str {
        split_host_port_url(&self.host).0
    }

    /// `(*URL).Port`.
    pub fn port(&self) -> &str {
        split_host_port_url(&self.host).1
    }

    /// `(*URL).Query`: the pairs in order, bad ones left out.
    pub fn query(&self) -> Vec<(String, String)> {
        parse_query(&self.raw_query)
    }
}

/// `url.ParseQuery`, its errors ignored as `(*URL).Query` does.
pub fn parse_query(mut q: &str) -> Vec<(String, String)> {
    let mut out = Vec::new();
    while !q.is_empty() {
        let (key, rest) = q.split_once('&').unwrap_or((q, ""));
        q = rest;
        if key.contains(';') || key.is_empty() {
            continue;
        }
        let (k, v) = key.split_once('=').unwrap_or((key, ""));
        let (Ok(k), Ok(v)) = (query_unescape(k), query_unescape(v)) else {
            continue;
        };
        out.push((k, v));
    }
    out
}

/// Go's url `splitHostPort`: a port only when it is numeric.
fn split_host_port_url(host_port: &str) -> (&str, &str) {
    let mut host = host_port;
    let mut port = "";
    if let Some(colon) = host.rfind(':') {
        if valid_optional_port(&host[colon..]) {
            port = &host[colon + 1..];
            host = &host[..colon];
        }
    }
    if host.starts_with('[') && host.ends_with(']') && host.len() >= 2 {
        host = &host[1..host.len() - 1];
    }
    (host, port)
}

fn valid_optional_port(port: &str) -> bool {
    if port.is_empty() {
        return true;
    }
    let Some(digits) = port.strip_prefix(':') else {
        return false;
    };
    digits.bytes().all(|b| b.is_ascii_digit())
}

fn get_scheme(raw: &str) -> Result<(&str, &str), String> {
    for (i, c) in raw.bytes().enumerate() {
        match c {
            b'a'..=b'z' | b'A'..=b'Z' => {}
            b'0'..=b'9' | b'+' | b'-' | b'.' => {
                if i == 0 {
                    return Ok(("", raw));
                }
            }
            b':' => {
                if i == 0 {
                    return Err("missing protocol scheme".to_owned());
                }
                return Ok((&raw[..i], &raw[i + 1..]));
            }
            _ => return Ok(("", raw)),
        }
    }
    Ok(("", raw))
}

/// `url.Parse`. The error is the cause only, without Go's `parse "...":`.
pub fn parse(raw: &str) -> Result<Url, String> {
    let (u, frag) = raw.split_once('#').unwrap_or((raw, ""));
    let url = parse_no_frag(u)?;
    if !frag.is_empty() {
        unescape(frag, Mode::Fragment)?;
    }
    Ok(url)
}

fn parse_no_frag(raw: &str) -> Result<Url, String> {
    if raw.bytes().any(|b| b < b' ' || b == 0x7f) {
        return Err("net/url: invalid control character in URL".to_owned());
    }
    let mut url = Url::default();
    if raw == "*" {
        url.path = "*".to_owned();
        return Ok(url);
    }
    let (scheme, mut rest) = get_scheme(raw)?;
    url.scheme = scheme.to_ascii_lowercase();
    if rest.ends_with('?') && rest.matches('?').count() == 1 {
        rest = &rest[..rest.len() - 1];
    } else if let Some((r, q)) = rest.split_once('?') {
        rest = r;
        url.raw_query = q.to_owned();
    }
    if !rest.starts_with('/') {
        if !url.scheme.is_empty() {
            url.opaque = rest.to_owned();
            return Ok(url);
        }
        let segment = rest.split('/').next().unwrap_or("");
        if segment.contains(':') {
            return Err("first path segment in URL cannot contain colon".to_owned());
        }
    }
    if (!url.scheme.is_empty() || !rest.starts_with("///")) && rest.starts_with("//") {
        let mut authority = &rest[2..];
        rest = "";
        if let Some(i) = authority.find('/') {
            rest = &authority[i..];
            authority = &authority[..i];
        }
        let (user, host) = parse_authority(&url.scheme, authority)?;
        url.user = user;
        url.host = host;
    }
    url.path = unescape(rest, Mode::Path)?;
    Ok(url)
}

type UserInfo = Option<(String, Option<String>)>;

fn parse_authority(scheme: &str, authority: &str) -> Result<(UserInfo, String), String> {
    let at = authority.rfind('@');
    let host = parse_host(scheme, at.map_or(authority, |i| &authority[i + 1..]))?;
    let Some(i) = at else {
        return Ok((None, host));
    };
    let userinfo = &authority[..i];
    if !valid_userinfo(userinfo) {
        return Err("net/url: invalid userinfo".to_owned());
    }
    let user = match userinfo.split_once(':') {
        None => (unescape(userinfo, Mode::UserPassword)?, None),
        Some((name, pass)) => (
            unescape(name, Mode::UserPassword)?,
            Some(unescape(pass, Mode::UserPassword)?),
        ),
    };
    Ok((Some(user), host))
}

fn valid_userinfo(s: &str) -> bool {
    s.chars().all(|r| {
        r.is_ascii_alphanumeric()
            || matches!(
                r,
                '-' | '.'
                    | '_'
                    | ':'
                    | '~'
                    | '!'
                    | '$'
                    | '&'
                    | '\''
                    | '('
                    | ')'
                    | '*'
                    | '+'
                    | ','
                    | ';'
                    | '='
                    | '%'
                    | '@'
            )
    })
}

fn parse_host(scheme: &str, host: &str) -> Result<String, String> {
    match host.rfind('[') {
        Some(i) if i > 0 => return Err("invalid IP-literal".to_owned()),
        Some(_) => {
            let Some(close) = host.rfind(']') else {
                return Err("missing ']' in host".to_owned());
            };
            let colon_port = &host[close + 1..];
            if !valid_optional_port(colon_port) {
                return Err(format!(
                    "invalid port {} after host",
                    crate::text::go_quote(colon_port)
                ));
            }
            let colon_port = unescape(colon_port, Mode::Host)?;
            let hostname = &host[1..close];
            let unescaped = match hostname.find("%25") {
                Some(z) => {
                    unescape(&hostname[..z], Mode::Host)? + &unescape(&hostname[z..], Mode::Zone)?
                }
                None => unescape(hostname, Mode::Host)?,
            };
            let addr = unescaped.split('%').next().unwrap_or("");
            match addr.parse::<std::net::IpAddr>() {
                Ok(std::net::IpAddr::V6(_)) => {}
                Ok(std::net::IpAddr::V4(_)) => return Err("invalid IP-literal".to_owned()),
                Err(_) => return Err("invalid host: ParseAddr".to_owned()),
            }
            return Ok(format!("[{unescaped}]{colon_port}"));
        }
        None => {}
    }
    if let Some(first) = host.find(':') {
        let last = host.rfind(':').unwrap_or(first);
        // Go is strict about colons only for http and https.
        let i = if last != first && scheme != "http" && scheme != "https" {
            last
        } else {
            first
        };
        let colon_port = &host[i..];
        if !valid_optional_port(colon_port) {
            return Err(format!(
                "invalid port {} after host",
                crate::text::go_quote(colon_port)
            ));
        }
    }
    unescape(host, Mode::Host)
}

/// `(*url.Userinfo).String` for a user name and password.
pub fn user_password(user: &str, password: &str) -> String {
    format!(
        "{}:{}",
        escape(user, Mode::UserPassword),
        escape(password, Mode::UserPassword)
    )
}

/// `(*URL).String` for `scheme://userinfo@host/path?query`, the form the
/// Go server writes a PostgreSQL address in. `path` is unescaped and starts
/// with a slash.
pub fn authority_url(scheme: &str, userinfo: &str, host: &str, path: &str, query: &str) -> String {
    let mut out = format!("{scheme}://{userinfo}@{}", escape(host, Mode::Host));
    out.push_str(&escape(path, Mode::Path));
    if !query.is_empty() {
        out.push('?');
        out.push_str(query);
    }
    out
}

/// `net.SplitHostPort`. The error is Go's reason.
pub fn split_host_port(hp: &str) -> Result<(&str, &str), &'static str> {
    let Some(i) = hp.rfind(':') else {
        return Err("missing port in address");
    };
    let (host, j, k);
    if hp.starts_with('[') {
        let Some(end) = hp.find(']') else {
            return Err("missing ']' in address");
        };
        if end + 1 == hp.len() {
            return Err("missing port in address");
        } else if end + 1 != i {
            if hp.as_bytes()[end + 1] == b':' {
                return Err("too many colons in address");
            }
            return Err("missing port in address");
        }
        host = &hp[1..end];
        j = 1;
        k = end + 1;
    } else {
        host = &hp[..i];
        if host.contains(':') {
            return Err("too many colons in address");
        }
        j = 0;
        k = 0;
    }
    if hp[j..].contains('[') {
        return Err("unexpected '[' in address");
    }
    if hp[k..].contains(']') {
        return Err("unexpected ']' in address");
    }
    Ok((host, &hp[i + 1..]))
}

/// `net.JoinHostPort`.
pub fn join_host_port(host: &str, port: &str) -> String {
    if host.contains(':') {
        format!("[{host}]:{port}")
    } else {
        format!("{host}:{port}")
    }
}

/// Go's `strconv.Atoi`, which takes a sign and nothing else.
pub fn atoi(s: &str) -> Option<i64> {
    let digits = s.strip_prefix(['+', '-']).unwrap_or(s);
    if digits.is_empty() || !digits.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    s.parse().ok()
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    #[test]
    fn parses_as_go() {
        let u =
            parse("postgres://al%40ice:p%3Ass@db.example.com:5433/shop%20db?sslmode=require&x=1")
                .unwrap();
        assert_eq!(u.scheme, "postgres");
        assert_eq!(u.user, Some(("al@ice".to_owned(), Some("p:ss".to_owned()))));
        assert_eq!(u.hostname(), "db.example.com");
        assert_eq!(u.port(), "5433");
        assert_eq!(u.path, "/shop db");
        assert_eq!(
            u.query(),
            vec![
                ("sslmode".into(), "require".into()),
                ("x".into(), "1".into())
            ]
        );
        let v6 = parse("postgres://[::1]:5432/d").unwrap();
        assert_eq!((v6.hostname(), v6.port()), ("::1", "5432"));
        assert!(parse("postgres://h:x/d").is_err());
        assert!(parse("postgres://u@h%zz/d").is_err());
        assert!(parse("http://a b/").is_err());
        assert_eq!(parse("postgres:foo").unwrap().opaque, "foo");
        let many = parse("postgres://u@h1:1,h2:2/d").unwrap();
        assert_eq!(many.hostname(), "h1:1,h2");
    }

    #[test]
    fn escapes_as_go() {
        assert_eq!(query_escape("a b&c/é"), "a+b%26c%2F%C3%A9");
        assert_eq!(path_escape("a b/c;d"), "a%20b%2Fc%3Bd");
        assert_eq!(user_password("a@b", "p:w/ $"), "a%40b:p%3Aw%2F%20$");
        assert_eq!(
            authority_url("postgres", "u:p", "db", "/my db?", "sslmode=prefer"),
            "postgres://u:p@db/my%20db%3F?sslmode=prefer"
        );
    }

    #[test]
    fn splits_as_go() {
        assert_eq!(split_host_port("h:1").unwrap(), ("h", "1"));
        assert_eq!(split_host_port("[::1]:3306").unwrap(), ("::1", "3306"));
        assert!(split_host_port("h").is_err());
        assert!(split_host_port("a:b:c").is_err());
        assert_eq!(join_host_port("::1", "5"), "[::1]:5");
        assert_eq!(atoi("+12"), Some(12));
        assert_eq!(atoi("1_2"), None);
    }
}
