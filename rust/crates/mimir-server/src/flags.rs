// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! Command-line flags as Go's flag package reads them: `-name value`,
//! `-name=value` and the same with two dashes, switches without a value,
//! and nothing after the first argument that isn't a flag. An update
//! starts this program with the arguments the Go server was started with,
//! so its messages and its help are Go's too.

use std::fmt;
use std::time::Duration;

/// What a flag's value is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Kind {
    Switch,
    Number,
    Duration,
    Text,
}

/// One flag and its value so far.
#[derive(Clone, Debug)]
struct Flag {
    name: &'static str,
    usage: String,
    default: String,
    value: Value,
    given: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum Value {
    Switch(bool),
    Number(i64),
    Duration(Duration),
    Text(String),
}

impl Value {
    fn kind(&self) -> Kind {
        match self {
            Value::Switch(_) => Kind::Switch,
            Value::Number(_) => Kind::Number,
            Value::Duration(_) => Kind::Duration,
            Value::Text(_) => Kind::Text,
        }
    }

    /// The value as Go's flag package writes it.
    fn text(&self) -> String {
        match self {
            Value::Switch(on) => on.to_string(),
            Value::Number(n) => n.to_string(),
            Value::Duration(d) => duration_text(*d),
            Value::Text(s) => s.clone(),
        }
    }
}

/// Why the arguments could not be read. Reads as Go's messages.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Error {
    /// `-h` or `-help` was asked for.
    Help,
    /// Not a flag: three dashes, or `-=value`.
    Syntax(String),
    /// A flag there isn't.
    Unknown(String),
    /// A flag given without its value.
    Missing(String),
    /// A value that isn't of the flag's kind.
    Invalid {
        flag: String,
        value: String,
        switch: bool,
        why: &'static str,
    },
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Error::Help => f.write_str("flag: help requested"),
            Error::Syntax(arg) => write!(f, "bad flag syntax: {arg}"),
            Error::Unknown(name) => write!(f, "flag provided but not defined: -{name}"),
            Error::Missing(name) => write!(f, "flag needs an argument: -{name}"),
            Error::Invalid {
                flag,
                value,
                switch: true,
                why,
            } => write!(f, "invalid boolean value {value:?} for -{flag}: {why}"),
            Error::Invalid {
                flag, value, why, ..
            } => write!(f, "invalid value {value:?} for flag -{flag}: {why}"),
        }
    }
}

const PARSE: &str = "parse error";
const RANGE: &str = "value out of range";

/// The flags a command takes.
#[derive(Clone, Debug, Default)]
pub struct Flags {
    flags: Vec<Flag>,
    rest: Vec<String>,
}

impl Flags {
    pub fn new() -> Flags {
        Flags::default()
    }

    fn add(&mut self, name: &'static str, default: String, value: Value, usage: &str) {
        self.flags.push(Flag {
            name,
            usage: usage.to_owned(),
            default,
            value,
            given: false,
        });
    }

    /// A flag holding text.
    pub fn string(&mut self, name: &'static str, default: impl Into<String>, usage: &str) {
        let value = Value::Text(default.into());
        self.add(name, value.text(), value, usage);
    }

    /// A flag holding text that isn't for everyone, such as a password from
    /// the environment: the help doesn't show it.
    pub fn secret(&mut self, name: &'static str, default: String, usage: &str) {
        self.add(name, String::new(), Value::Text(default), usage);
    }

    /// A flag holding a whole number.
    pub fn int(&mut self, name: &'static str, default: i64, usage: &str) {
        let value = Value::Number(default);
        self.add(name, value.text(), value, usage);
    }

    /// A switch.
    pub fn bool(&mut self, name: &'static str, default: bool, usage: &str) {
        let value = Value::Switch(default);
        self.add(name, value.text(), value, usage);
    }

    /// A flag holding a length of time, such as `30s`.
    pub fn duration(&mut self, name: &'static str, default: Duration, usage: &str) {
        let value = Value::Duration(default);
        self.add(name, value.text(), value, usage);
    }

    /// Reads `args`, up to the first that isn't a flag or past `--`.
    pub fn parse(&mut self, args: impl IntoIterator<Item = String>) -> Result<(), Error> {
        let mut args = args.into_iter();
        while let Some(arg) = args.next() {
            if arg.len() < 2 || !arg.starts_with('-') {
                self.rest.push(arg);
                break;
            }
            if arg == "--" {
                break;
            }
            let one = arg.get(1..).unwrap_or_default();
            let name = one.strip_prefix('-').unwrap_or(one);
            if name.is_empty() || name.starts_with(['-', '=']) {
                return Err(Error::Syntax(arg));
            }
            let (name, inline) = match name.split_once('=') {
                Some((name, value)) => (name, Some(value)),
                None => (name, None),
            };
            let Some(flag) = self.flags.iter_mut().find(|f| f.name == name) else {
                if name == "help" || name == "h" {
                    return Err(Error::Help);
                }
                return Err(Error::Unknown(name.to_owned()));
            };
            let value = match (inline, flag.value.kind()) {
                (Some(v), _) => v.to_owned(),
                (None, Kind::Switch) => "true".to_owned(),
                (None, _) => args.next().ok_or_else(|| Error::Missing(name.to_owned()))?,
            };
            flag.set(&value)?;
        }
        self.rest.extend(args);
        Ok(())
    }

    fn find(&self, name: &str) -> Option<&Flag> {
        self.flags.iter().find(|f| f.name == name)
    }

    /// Whether the flag was on the command line.
    pub fn given(&self, name: &str) -> bool {
        self.find(name).is_some_and(|f| f.given)
    }

    /// A text flag's value.
    pub fn text(&self, name: &str) -> &str {
        match self.find(name).map(|f| &f.value) {
            Some(Value::Text(s)) => s,
            _ => "",
        }
    }

    /// A number flag's value.
    pub fn number(&self, name: &str) -> i64 {
        match self.find(name).map(|f| &f.value) {
            Some(Value::Number(n)) => *n,
            _ => 0,
        }
    }

    /// Whether a switch is on.
    pub fn on(&self, name: &str) -> bool {
        matches!(self.find(name).map(|f| &f.value), Some(Value::Switch(true)))
    }

    /// A duration flag's value.
    pub fn time(&self, name: &str) -> Duration {
        match self.find(name).map(|f| &f.value) {
            Some(Value::Duration(d)) => *d,
            _ => Duration::ZERO,
        }
    }

    /// The arguments after the flags.
    pub fn rest(&self) -> &[String] {
        &self.rest
    }

    /// Every flag with its text and default, as Go's `PrintDefaults`.
    pub fn defaults(&self) -> String {
        let mut flags: Vec<&Flag> = self.flags.iter().collect();
        flags.sort_by_key(|f| f.name);
        let mut out = String::new();
        for flag in flags {
            flag.describe(&mut out);
        }
        out
    }
}

impl Flag {
    fn set(&mut self, value: &str) -> Result<(), Error> {
        let kind = self.value.kind();
        let bad = |why| Error::Invalid {
            flag: self.name.to_owned(),
            value: value.to_owned(),
            switch: kind == Kind::Switch,
            why,
        };
        self.value = match kind {
            Kind::Switch => Value::Switch(parse_bool(value).ok_or_else(|| bad(PARSE))?),
            Kind::Number => Value::Number(parse_int(value).map_err(bad)?),
            Kind::Duration => Value::Duration(parse_duration(value).ok_or_else(|| bad(PARSE))?),
            Kind::Text => Value::Text(value.to_owned()),
        };
        self.given = true;
        Ok(())
    }

    fn describe(&self, out: &mut String) {
        let (name, usage) = self.unquoted();
        let mut line = format!("  -{}", self.name);
        if !name.is_empty() {
            line.push(' ');
            line.push_str(&name);
        }
        line.push_str(if line.len() <= 4 { "\t" } else { "\n    \t" });
        line.push_str(&usage.replace('\n', "\n    \t"));
        let zero = match self.value.kind() {
            Kind::Switch => self.default == "false",
            Kind::Number => self.default == "0",
            Kind::Duration => self.default == "0s",
            Kind::Text => self.default.is_empty(),
        };
        if !zero {
            if self.value.kind() == Kind::Text {
                line.push_str(&format!(" (default {:?})", self.default));
            } else {
                line.push_str(&format!(" (default {})", self.default));
            }
        }
        out.push_str(&line);
        out.push('\n');
    }

    /// The value's name, from back quotes in the text or from its kind,
    /// and the text without the quotes.
    fn unquoted(&self) -> (String, String) {
        let mut parts = self.usage.splitn(3, '`');
        if let (Some(before), Some(name), Some(after)) = (parts.next(), parts.next(), parts.next())
        {
            return (name.to_owned(), format!("{before}{name}{after}"));
        }
        let name = match self.value.kind() {
            Kind::Switch => "",
            Kind::Number => "int",
            Kind::Duration => "duration",
            Kind::Text => "string",
        };
        (name.to_owned(), self.usage.clone())
    }
}

/// Go's `strconv.ParseBool`.
pub fn parse_bool(v: &str) -> Option<bool> {
    match v {
        "1" | "t" | "T" | "TRUE" | "true" | "True" => Some(true),
        "0" | "f" | "F" | "FALSE" | "false" | "False" => Some(false),
        _ => None,
    }
}

/// Go's `strconv.ParseInt(v, 0, 64)`: a sign, then a decimal number or one
/// with 0x, 0o, 0b or a leading 0, which may have underscores between
/// digits.
fn parse_int(v: &str) -> Result<i64, &'static str> {
    let (negative, digits) = match v.as_bytes().first() {
        Some(b'-') => (true, v.get(1..).unwrap_or_default()),
        Some(b'+') => (false, v.get(1..).unwrap_or_default()),
        _ => (false, v),
    };
    let lower = digits.to_ascii_lowercase();
    let (radix, prefixed, body) = if let Some(rest) = lower.strip_prefix("0x") {
        (16, true, rest)
    } else if let Some(rest) = lower.strip_prefix("0b") {
        (2, true, rest)
    } else if let Some(rest) = lower.strip_prefix("0o") {
        (8, true, rest)
    } else if lower.len() > 1 && lower.starts_with('0') {
        (8, true, lower.get(1..).unwrap_or_default())
    } else {
        (10, false, lower.as_str())
    };
    // An underscore stands between two digits, or after a base prefix.
    let mut digit_before = prefixed;
    let mut n: Option<u64> = Some(0);
    for c in body.chars() {
        if c == '_' {
            if !digit_before {
                return Err(PARSE);
            }
            digit_before = false;
            continue;
        }
        let d = c.to_digit(radix).ok_or(PARSE)?;
        digit_before = true;
        n = n
            .and_then(|n| n.checked_mul(u64::from(radix)))
            .and_then(|n| n.checked_add(u64::from(d)));
    }
    if body.is_empty() || !digit_before {
        return Err(PARSE);
    }
    let n = i128::from(n.ok_or(RANGE)?);
    i64::try_from(if negative { -n } else { n }).map_err(|_| RANGE)
}

/// Go's `time.ParseDuration`, without durations below zero: `1h15m`,
/// `1.5s`, `300ms`. `None` for anything else.
pub fn parse_duration(v: &str) -> Option<Duration> {
    let mut rest = v.strip_prefix('+').unwrap_or(v);
    if rest == "0" || rest == "-0" {
        return Some(Duration::ZERO);
    }
    if rest.is_empty() {
        return None;
    }
    let mut total: u128 = 0;
    while !rest.is_empty() {
        let end = rest
            .find(|c: char| !c.is_ascii_digit() && c != '.')
            .unwrap_or(rest.len());
        let (number, after) = rest.split_at_checked(end)?;
        let end = after
            .find(|c: char| c.is_ascii_digit() || c == '.')
            .unwrap_or(after.len());
        let (unit, after) = after.split_at_checked(end)?;
        let unit: u128 = match unit {
            "ns" => 1,
            "us" | "\u{b5}s" | "\u{3bc}s" => 1_000,
            "ms" => 1_000_000,
            "s" => 1_000_000_000,
            "m" => 60_000_000_000,
            "h" => 3_600_000_000_000,
            _ => return None,
        };
        let (whole, part) = number.split_once('.').unwrap_or((number, ""));
        if (whole.is_empty() && part.is_empty()) || part.contains('.') {
            return None;
        }
        let whole: u128 = if whole.is_empty() {
            0
        } else {
            whole.parse::<u64>().ok()?.into()
        };
        total = total.checked_add(whole.checked_mul(unit)?)?;
        let mut scale = unit;
        for d in part.chars() {
            scale /= 10;
            total = total.checked_add(scale.checked_mul(d.to_digit(10)?.into())?)?;
        }
        if total > i64::MAX as u128 {
            return None;
        }
        rest = after;
    }
    u64::try_from(total).ok().map(Duration::from_nanos)
}

/// A duration as Go writes it: `45s`, `1m0s`, `1.5s`, `2ms`.
pub fn duration_text(d: Duration) -> String {
    let nanos = d.as_nanos();
    if nanos == 0 {
        return "0s".to_owned();
    }
    let below = |unit: u128, name: &str| decimal(nanos, unit) + name;
    if nanos < 1_000 {
        return below(1, "ns");
    }
    if nanos < 1_000_000 {
        return below(1_000, "\u{b5}s");
    }
    if nanos < 1_000_000_000 {
        return below(1_000_000, "ms");
    }
    let minutes = nanos / 60_000_000_000;
    let seconds = decimal(nanos % 60_000_000_000, 1_000_000_000);
    match (minutes / 60, minutes % 60) {
        (0, 0) => format!("{seconds}s"),
        (0, m) => format!("{m}m{seconds}s"),
        (h, m) => format!("{h}h{m}m{seconds}s"),
    }
}

/// `n / unit` with no zeros at the end of its fraction.
fn decimal(n: u128, unit: u128) -> String {
    let whole = n / unit;
    let part = n % unit;
    if part == 0 {
        return whole.to_string();
    }
    let width = unit.to_string().len() - 1;
    let digits = format!("{part:0width$}");
    format!("{whole}.{}", digits.trim_end_matches('0'))
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    fn flags() -> Flags {
        let mut f = Flags::new();
        f.string("addr", ":8080", "address to listen on");
        f.string(
            "from",
            "",
            "the folder, as `mimir-server backup` printed it",
        );
        f.int("keep", 0, "how many");
        f.int("batch", 32, "how many\nat once");
        f.bool("check", false, "only check");
        f.bool("updates", true, "look for updates");
        f.duration("idle", Duration::from_secs(45), "how long");
        f
    }

    fn parse(list: &[&str]) -> Result<Flags, Error> {
        let mut f = flags();
        f.parse(list.iter().map(|s| (*s).to_owned()))?;
        Ok(f)
    }

    #[test]
    fn every_form_go_takes() {
        for list in [
            &["-addr", ":1", "-check", "-keep", "3"][..],
            &["--addr=:1", "--check=true", "-keep=0x3"],
            &["-addr=:1", "-check=T", "--keep", "+3", "rest", "-keep=9"],
            &["-addr=:1", "-check", "-keep=3", "--", "-keep=9"],
        ] {
            let f = parse(list).unwrap();
            assert_eq!(f.text("addr"), ":1", "{list:?}");
            assert!(f.on("check"), "{list:?}");
            assert_eq!(f.number("keep"), 3, "{list:?}");
            assert!(f.given("addr") && !f.given("batch"));
        }
        // A switch takes no value of its own: "false" ends the flags.
        let f = parse(&["-updates", "false", "-keep", "9"]).unwrap();
        assert!(f.on("updates"));
        assert_eq!(f.number("keep"), 0);
        assert_eq!(f.rest(), ["false", "-keep", "9"]);
        assert!(!parse(&["-updates=false"]).unwrap().on("updates"));
        assert_eq!(parse(&["-addr="]).unwrap().text("addr"), "");
    }

    #[test]
    fn messages_are_gos() {
        for (list, want) in [
            (&["-nope"][..], "flag provided but not defined: -nope"),
            (&["--nope=1"], "flag provided but not defined: -nope"),
            (&["-addr"], "flag needs an argument: -addr"),
            (&["---addr"], "bad flag syntax: ---addr"),
            (&["-=1"], "bad flag syntax: -=1"),
            (
                &["-check=maybe"],
                "invalid boolean value \"maybe\" for -check: parse error",
            ),
            (
                &["-keep", "x"],
                "invalid value \"x\" for flag -keep: parse error",
            ),
            (
                &["-keep", "9223372036854775808"],
                "invalid value \"9223372036854775808\" for flag -keep: value out of range",
            ),
            (
                &["-idle", "5"],
                "invalid value \"5\" for flag -idle: parse error",
            ),
            (&["-help"], "flag: help requested"),
            (&["-h"], "flag: help requested"),
        ] {
            assert_eq!(parse(list).unwrap_err().to_string(), want, "{list:?}");
        }
    }

    #[test]
    fn numbers_as_go_reads_them() {
        for (text, want) in [
            ("10", Ok(10)),
            ("-10", Ok(-10)),
            ("010", Ok(8)),
            ("0b11", Ok(3)),
            ("0o17", Ok(15)),
            ("0xFF", Ok(255)),
            ("1_000", Ok(1000)),
            ("0x_f", Ok(15)),
            ("0", Ok(0)),
            ("", Err(PARSE)),
            ("_1", Err(PARSE)),
            ("1_", Err(PARSE)),
            ("1__0", Err(PARSE)),
            ("08", Err(PARSE)),
            ("-9223372036854775808", Ok(i64::MIN)),
            ("-9223372036854775809", Err(RANGE)),
            ("99999999999999999999999", Err(RANGE)),
        ] {
            assert_eq!(parse_int(text), want, "{text}");
        }
    }

    #[test]
    fn durations_as_go_reads_and_writes_them() {
        for (text, want) in [
            ("30s", "30s"),
            ("2m", "2m0s"),
            ("1h15m30.918273645s", "1h15m30.918273645s"),
            ("1.5h", "1h30m0s"),
            ("300ms", "300ms"),
            ("1500ms", "1.5s"),
            ("1500us", "1.5ms"),
            ("7ns", "7ns"),
            (".5s", "500ms"),
            ("90m", "1h30m0s"),
            ("0", "0s"),
        ] {
            let d = parse_duration(text).unwrap();
            assert_eq!(duration_text(d), want, "{text}");
        }
        for bad in ["", "5", "s", ".s", "1.2.3s", "1d", "-1s", "9999999h", "1é"] {
            assert_eq!(parse_duration(bad), None, "{bad}");
        }
    }

    #[test]
    fn help_reads_as_gos() {
        assert_eq!(
            flags().defaults(),
            "  -addr string\n    \taddress to listen on (default \":8080\")\n  \
             -batch int\n    \thow many\n    \tat once (default 32)\n  \
             -check\n    \tonly check\n  \
             -from mimir-server backup\n    \tthe folder, as mimir-server backup printed it\n  \
             -idle duration\n    \thow long (default 45s)\n  \
             -keep int\n    \thow many\n  \
             -updates\n    \tlook for updates (default true)\n"
        );
    }
}
