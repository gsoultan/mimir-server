// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! What the environment says about tracing, in the standard variables:
//!
//! ```text
//! OTEL_EXPORTER_OTLP_ENDPOINT=http://collector:4318   (or ..._TRACES_ENDPOINT)
//! OTEL_EXPORTER_OTLP_HEADERS=authorization=Bearer ...  (optional)
//! OTEL_SERVICE_NAME=mimir-console                      (optional)
//! OTEL_TRACES_SAMPLER_ARG=0.1                          (optional, share kept)
//! ```
//!
//! `OTEL_SDK_DISABLED=true` or `OTEL_TRACES_EXPORTER=none` keep it off. The
//! rest of what OpenTelemetry's exporter reads is read too: a certificate to
//! trust, compression, time limits and the size of the queue.

use std::collections::BTreeMap;
use std::time::Duration;

const PREFIX: &str = "OTEL_EXPORTER_OTLP_";

/// The path spans go to below `OTEL_EXPORTER_OTLP_ENDPOINT`.
const TRACES: &str = "/v1/traces";

/// The longest any one wait may be made.
const LONGEST: Duration = Duration::from_secs(600);

/// The most spans that may be kept waiting.
const MOST_WAITING: usize = 1 << 16;

/// The plain settings a machine this process starts needs to send its spans
/// where this one does, and those that may hold a key.
const PLAIN: [&str; 5] = [
    "OTEL_EXPORTER_OTLP_ENDPOINT",
    "OTEL_EXPORTER_OTLP_TRACES_ENDPOINT",
    "OTEL_EXPORTER_OTLP_PROTOCOL",
    "OTEL_TRACES_SAMPLER_ARG",
    "OTEL_RESOURCE_ATTRIBUTES",
];
const SECRET: [&str; 2] = [
    "OTEL_EXPORTER_OTLP_HEADERS",
    "OTEL_EXPORTER_OTLP_TRACES_HEADERS",
];

/// Reads a variable; `None` when it isn't set or empty.
type Get<'a> = &'a dyn Fn(&str) -> Option<String>;

/// How spans are recorded and where they go.
#[derive(Clone, Debug, PartialEq)]
pub struct Settings {
    /// Where spans are posted.
    pub url: String,
    pub headers: Vec<(String, String)>,
    /// Whether they are compressed on the way.
    pub gzip: bool,
    /// The file of certificates to trust in place of the machine's own.
    pub certificate: Option<String>,
    /// How long one request may take, and one batch with all its tries.
    pub request_limit: Duration,
    pub batch_limit: Duration,
    /// How long spans wait for more to be sent with.
    pub delay: Duration,
    /// How many wait at most, and how many are sent at once.
    pub queue: usize,
    pub batch: usize,
    /// The share kept of the traces that begin here, from 0 to 1.
    pub share: f64,
    /// What is said of this process with its spans: its service and role.
    pub resource: Vec<(String, String)>,
}

fn variable(name: &str) -> Option<String> {
    std::env::var(name).ok().filter(|v| !v.is_empty())
}

/// Whether the environment asks for traces.
pub fn wanted() -> bool {
    wants(&variable)
}

fn wants(get: Get<'_>) -> bool {
    let is = |name, value| get(name).is_some_and(|v| v.eq_ignore_ascii_case(value));
    if is("OTEL_SDK_DISABLED", "true") || is("OTEL_TRACES_EXPORTER", "none") {
        return false;
    }
    PLAIN.iter().take(2).any(|name| get(name).is_some())
}

/// What a machine this process starts, such as a rented GPU, gets in its
/// environment to send its spans to the same collector: plain settings, and
/// the headers, which may hold a key. Nothing when tracing is off.
pub fn for_machines() -> [BTreeMap<String, String>; 2] {
    machines(&variable)
}

fn machines(get: Get<'_>) -> [BTreeMap<String, String>; 2] {
    if !wants(get) {
        return Default::default();
    }
    let set = |names: &[&str]| {
        let set = |name: &&str| Some(((*name).to_owned(), get(name)?));
        names.iter().filter_map(set).collect()
    };
    [set(&PLAIN), set(&SECRET)]
}

/// The value of `%41`-escaped text; `None` when an escape is broken.
fn unescaped(text: &str) -> Option<String> {
    let mut out = Vec::with_capacity(text.len());
    let mut rest = text.as_bytes();
    while let Some((&b, after)) = rest.split_first() {
        rest = after;
        if b != b'%' {
            out.push(b);
            continue;
        }
        let digit = |b: &u8| char::from(*b).to_digit(16);
        let [high, low, after @ ..] = rest else {
            return None;
        };
        out.push(u8::try_from(digit(high)? << 4 | digit(low)?).ok()?);
        rest = after;
    }
    String::from_utf8(out).ok()
}

/// The `name=value` pairs of a list with commas between them.
fn pairs(list: &str) -> impl Iterator<Item = (&str, &str)> {
    list.split(',').filter_map(|pair| {
        let (name, value) = pair.split_once('=')?;
        Some((name.trim(), value.trim()))
    })
}

/// The headers `OTEL_EXPORTER_OTLP_HEADERS` lists, without those no request
/// can carry.
fn headers(list: &str) -> Vec<(String, String)> {
    let token = |b: u8| b.is_ascii_alphanumeric() || b"!#$%&'*+-.^_`|~".contains(&b);
    pairs(list)
        .filter(|(name, _)| !name.is_empty() && name.bytes().all(token))
        .filter_map(|(name, value)| Some((name.to_owned(), unescaped(value)?.trim().to_owned())))
        .filter(|(_, value)| !value.chars().any(char::is_control))
        .collect()
}

/// An address split in whether it is secure, its host and its path without
/// a slash at the end; `None` for one that isn't of the web.
fn address(url: &str) -> Option<(bool, &str, &str)> {
    let (scheme, rest) = url.trim().split_once("://")?;
    let secure = match scheme.to_ascii_lowercase().as_str() {
        "http" => false,
        "https" => true,
        _ => return None,
    };
    let rest = rest.split(['?', '#']).next().unwrap_or(rest);
    let (host, path) = rest.split_at(rest.find('/').unwrap_or(rest.len()));
    (!host.is_empty()).then(|| (secure, host, path.trim_end_matches('/')))
}

/// Where the spans go, in full.
fn url(get: Get<'_>) -> Option<String> {
    let own = |name: &str| get(&format!("{PREFIX}{name}"));
    let (secure, host, path) = match own("TRACES_ENDPOINT") {
        Some(url) => {
            let (secure, host, path) = address(&url)?;
            // Taken as it is written.
            let path = if path.is_empty() { "/" } else { path };
            (secure, host.to_owned(), path.to_owned())
        }
        None => {
            let url = own("ENDPOINT")?;
            let (secure, host, path) = address(&url)?;
            (secure, host.to_owned(), format!("{path}{TRACES}"))
        }
    };
    let plain = own("TRACES_INSECURE").or_else(|| own("INSECURE"));
    let secure = plain.map_or(secure, |v| !v.eq_ignore_ascii_case("true"));
    let scheme = if secure { "https" } else { "http" };
    Some(format!("{scheme}://{host}{path}"))
}

impl Settings {
    /// What the environment says of a process that is `service` in `role`,
    /// unless it names the service itself; `None` when tracing is off. An
    /// error is a collector's address nothing can be sent to.
    pub fn from_env(service: &str, role: &str, version: &str) -> Result<Option<Settings>, String> {
        Settings::read(&variable, [service, role, version])
    }

    fn read(get: Get<'_>, [service, role, version]: [&str; 3]) -> Result<Option<Settings>, String> {
        if !wants(get) {
            return Ok(None);
        }
        let url =
            url(get).ok_or("the collector's address has to start with http:// or https://")?;
        // The setting for traces alone comes before the one for everything.
        let own = |name: &str| {
            let traces = get(&format!("{PREFIX}TRACES_{name}"));
            traces.or_else(|| get(&format!("{PREFIX}{name}")))
        };
        let millis = |v: Option<String>, usual: u64| {
            let n = v.and_then(|v| v.trim().parse().ok()).unwrap_or(usual);
            Duration::from_millis(n.max(1)).min(LONGEST)
        };
        let spans = |name: &str, usual: usize| {
            let n = get(name).and_then(|v| v.trim().parse().ok());
            n.filter(|n| *n > 0).unwrap_or(usual).min(MOST_WAITING)
        };
        let queue = spans("OTEL_BSP_MAX_QUEUE_SIZE", 2048);
        let share = get("OTEL_TRACES_SAMPLER_ARG").and_then(|v| v.parse().ok());
        Ok(Some(Settings {
            url,
            headers: own("HEADERS").map(|h| headers(&h)).unwrap_or_default(),
            gzip: own("COMPRESSION").is_some_and(|v| v == "gzip"),
            certificate: own("CERTIFICATE"),
            request_limit: millis(own("TIMEOUT"), 10_000),
            batch_limit: millis(get("OTEL_BSP_EXPORT_TIMEOUT"), 30_000),
            delay: millis(get("OTEL_BSP_SCHEDULE_DELAY"), 5_000),
            queue,
            batch: spans("OTEL_BSP_MAX_EXPORT_BATCH_SIZE", 512).min(queue),
            share: share.filter(|s| (0.0..=1.0).contains(s)).unwrap_or(1.0),
            resource: resource(get, [service, role, version]),
        }))
    }
}

/// What is said of this process: what the environment says wins.
fn resource(get: Get<'_>, [service, role, version]: [&str; 3]) -> Vec<(String, String)> {
    let mut about = BTreeMap::from(
        [
            ("service.name", service),
            ("service.version", version),
            ("mimir.role", role),
            ("telemetry.sdk.language", "rust"),
            ("telemetry.sdk.name", env!("CARGO_PKG_NAME")),
            ("telemetry.sdk.version", env!("CARGO_PKG_VERSION")),
        ]
        .map(|(name, value)| (name.to_owned(), value.to_owned())),
    );
    let more = get("OTEL_RESOURCE_ATTRIBUTES").unwrap_or_default();
    for (name, value) in pairs(&more).filter(|(name, _)| !name.is_empty()) {
        let value = unescaped(value).unwrap_or_else(|| value.to_owned());
        about.insert(name.to_owned(), value);
    }
    if let Some(name) = get("OTEL_SERVICE_NAME") {
        about.insert("service.name".to_owned(), name);
    }
    about.into_iter().collect()
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    const WHO: [&str; 3] = ["mimir-console", "console", "dev"];

    /// The variables set, each with a value.
    fn with<'a>(set: &'a [(&'a str, &'a str)]) -> impl Fn(&str) -> Option<String> + 'a {
        |name| {
            let found = set.iter().find(|(n, v)| *n == name && !v.is_empty());
            found.map(|(_, v)| (*v).to_owned())
        }
    }

    fn read(set: &[(&str, &str)]) -> Option<Settings> {
        Settings::read(&with(set), WHO).unwrap()
    }

    /// internal/obs/trace_test.go's `TestTracingOff`.
    #[test]
    fn it_is_off_until_a_collector_is_named() {
        let off = with(&[("OTEL_EXPORTER_OTLP_ENDPOINT", "")]);
        assert!(!wants(&off));
        assert_eq!(machines(&off), [BTreeMap::new(), BTreeMap::new()]);
        assert_eq!(read(&[]), None);
        let set = [
            ("OTEL_EXPORTER_OTLP_ENDPOINT", "http://collector:4318"),
            ("OTEL_EXPORTER_OTLP_HEADERS", "authorization=Bearer x"),
            ("OTEL_SDK_DISABLED", "TRUE"),
        ];
        let on = with(&set[..2]);
        assert!(wants(&on));
        let [plain, secret] = machines(&on);
        assert_eq!(plain, BTreeMap::from([own(set[0])]));
        assert_eq!(secret, BTreeMap::from([own(set[1])]));
        assert!(!wants(&with(&set)));
        assert!(!wants(&with(&[set[0], ("OTEL_TRACES_EXPORTER", "none")])));
        assert_eq!(machines(&with(&set)), [BTreeMap::new(), BTreeMap::new()]);
    }

    fn own((a, b): (&str, &str)) -> (String, String) {
        (a.to_owned(), b.to_owned())
    }

    #[test]
    fn what_isnt_said_is_as_opentelemetry_has_it() {
        let s = read(&[("OTEL_EXPORTER_OTLP_ENDPOINT", "http://collector:4318")]).unwrap();
        let resource = [
            ("mimir.role", "console"),
            ("service.name", "mimir-console"),
            ("service.version", "dev"),
            ("telemetry.sdk.language", "rust"),
            ("telemetry.sdk.name", "mimir-trace"),
            ("telemetry.sdk.version", env!("CARGO_PKG_VERSION")),
        ];
        let usual = Settings {
            url: "http://collector:4318/v1/traces".into(),
            headers: Vec::new(),
            gzip: false,
            certificate: None,
            request_limit: Duration::from_secs(10),
            batch_limit: Duration::from_secs(30),
            delay: Duration::from_secs(5),
            queue: 2048,
            batch: 512,
            share: 1.0,
            resource: resource.map(own).to_vec(),
        };
        assert_eq!(s, usual);
    }

    #[test]
    fn addresses_are_put_together_as_go_does() {
        let of = |set: &[(&str, &str)]| url(&with(set));
        for (given, made) in [
            ("https://c.example", "https://c.example/v1/traces"),
            ("HTTP://c:1/", "http://c:1/v1/traces"),
            ("http://c/otlp/?a=b", "http://c/otlp/v1/traces"),
        ] {
            let set = [("OTEL_EXPORTER_OTLP_ENDPOINT", given)];
            assert_eq!(of(&set).as_deref(), Some(made));
        }
        let both = [
            ("OTEL_EXPORTER_OTLP_ENDPOINT", "http://all"),
            ("OTEL_EXPORTER_OTLP_TRACES_ENDPOINT", "http://own:4318"),
            ("OTEL_EXPORTER_OTLP_INSECURE", "false"),
        ];
        assert_eq!(of(&both[..2]).as_deref(), Some("http://own:4318/"));
        assert_eq!(of(&both).as_deref(), Some("https://own:4318/"));
        let own = [("OTEL_EXPORTER_OTLP_TRACES_ENDPOINT", "https://o/in/spans")];
        assert_eq!(of(&own).as_deref(), Some("https://o/in/spans"));
        for wrong in ["collector:4318", "ftp://c", "http://", "/v1"] {
            let set = [("OTEL_EXPORTER_OTLP_ENDPOINT", wrong)];
            assert!(Settings::read(&with(&set), WHO).is_err(), "{wrong}");
        }
    }

    #[test]
    fn everything_else_can_be_said() {
        let set = [
            ("OTEL_EXPORTER_OTLP_ENDPOINT", "http://c"),
            ("OTEL_EXPORTER_OTLP_HEADERS", "a=1"),
            (
                "OTEL_EXPORTER_OTLP_TRACES_HEADERS",
                "x-key= a%20b ,junk,b c=2,d=%zz,e=x%0Ay,f=1=2",
            ),
            ("OTEL_EXPORTER_OTLP_COMPRESSION", "gzip"),
            ("OTEL_EXPORTER_OTLP_CERTIFICATE", "/ca.pem"),
            ("OTEL_EXPORTER_OTLP_TIMEOUT", "250"),
            ("OTEL_BSP_EXPORT_TIMEOUT", "999999999999"),
            ("OTEL_BSP_SCHEDULE_DELAY", "junk"),
            ("OTEL_BSP_MAX_QUEUE_SIZE", "10"),
            ("OTEL_TRACES_SAMPLER_ARG", "0.1"),
            (
                "OTEL_RESOURCE_ATTRIBUTES",
                "service.name=x, team=a%2Cb,junk",
            ),
            ("OTEL_SERVICE_NAME", "mine"),
        ];
        let s = read(&set).unwrap();
        assert_eq!(s.headers, [("x-key", "a b"), ("f", "1=2")].map(own));
        assert!(s.gzip);
        assert_eq!(s.certificate.as_deref(), Some("/ca.pem"));
        assert_eq!(s.request_limit, Duration::from_millis(250));
        assert_eq!((s.batch_limit, s.delay), (LONGEST, Duration::from_secs(5)));
        assert_eq!((s.queue, s.batch), (10, 10));
        assert!((s.share - 0.1).abs() < f64::EPSILON);
        let said = |name: &str| s.resource.iter().find(|(n, _)| n == name).unwrap();
        assert_eq!(said("service.name").1, "mine");
        assert_eq!(said("team").1, "a,b");
        let odd = read(&[set[0], ("OTEL_TRACES_SAMPLER_ARG", "7")]).unwrap();
        assert!((odd.share - 1.0).abs() < f64::EPSILON);
    }
}
