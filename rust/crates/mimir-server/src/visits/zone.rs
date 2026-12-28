// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! Time zones as Go's `time.LoadLocation` finds them, for the zones whose
//! clocks don't change: the IANA files under $ZONEINFO or the system's
//! zoneinfo folders, read for their offset over a window of days. A zone
//! that changes its clocks in the window (summer time) isn't read here:
//! its caller leaves that request to the Go server.

use chrono::{DateTime, Utc};

/// The zone's offset east of UTC, in seconds.
pub type Offset = i64;

/// What a zone is over a window.
#[derive(Debug, PartialEq)]
pub enum Zone {
    /// The same offset all through the window.
    Fixed(Offset),
    /// The clocks change, or the zone can't be read here.
    Other,
    /// Go's LoadLocation refuses the name; Go then works in UTC.
    Unknown,
}

/// Go's `platformZoneSources`.
const SOURCES: [&str; 4] = [
    "/usr/share/zoneinfo/",
    "/usr/share/lib/zoneinfo/",
    "/usr/lib/locale/TZ/",
    "/etc/zoneinfo/",
];

/// Go's `containsDotDot`.
fn dot_dot(s: &str) -> bool {
    s.split('/').any(|p| p == "..")
}

/// The zone `name` from the day before `after` to `days` days on.
pub fn load(name: &str, after: DateTime<Utc>, days: i64) -> Zone {
    if name.is_empty() || name == "UTC" {
        return Zone::Fixed(0);
    }
    if name == "Local" {
        return Zone::Other; // the Go server's own zone
    }
    if dot_dot(name) || name.starts_with('/') || name.starts_with('\\') {
        return Zone::Unknown;
    }
    let mut dirs: Vec<String> = Vec::new();
    if let Ok(z) = std::env::var("ZONEINFO") {
        if z.ends_with(".zip") {
            return Zone::Other;
        }
        dirs.push(format!("{}/", z.trim_end_matches('/')));
    }
    dirs.extend(SOURCES.iter().map(|s| (*s).to_owned()));
    for d in dirs {
        if let Ok(b) = std::fs::read(format!("{d}{name}")) {
            return match parse(&b) {
                // From a day before: a change since the local midnight
                // a schedule counts from also counts.
                Some(tz) => tz.over(after.timestamp() - 86400, (days + 1) * 86400),
                // Go reports a broken file as an error too, as for a name
                // it doesn't know.
                None => Zone::Unknown,
            };
        }
    }
    // Go would look in its own copy of the zones (time/tzdata) next.
    Zone::Other
}

struct Tz {
    /// Transition times and the offset from each on.
    tx: Vec<(i64, Offset)>,
    /// The offset before the first transition.
    first: Offset,
    /// The footer's rule for times after the last transition: a fixed
    /// offset, or None when it changes the clocks.
    extend: Option<Option<Offset>>,
}

impl Tz {
    fn over(&self, from: i64, span: i64) -> Zone {
        let to = from.saturating_add(span);
        if self.tx.iter().any(|&(t, _)| t > from && t <= to) {
            return Zone::Other;
        }
        let Some(&(last, last_off)) = self.tx.last() else {
            return match self.extend {
                Some(Some(off)) => Zone::Fixed(off),
                Some(None) => Zone::Other,
                None => Zone::Fixed(self.first),
            };
        };
        if from < self.tx.first().map_or(i64::MIN, |t| t.0) {
            return Zone::Other; // before the zone's history: Go has rules of its own
        }
        if from >= last {
            return match self.extend {
                Some(Some(off)) => Zone::Fixed(off),
                Some(None) => Zone::Other,
                None => Zone::Fixed(last_off),
            };
        }
        let off = self
            .tx
            .iter()
            .rev()
            .find(|&&(t, _)| t <= from)
            .map_or(self.first, |t| t.1);
        Zone::Fixed(off)
    }
}

fn be32(b: &[u8], at: usize) -> Option<i64> {
    let s: [u8; 4] = b.get(at..at + 4)?.try_into().ok()?;
    Some(i64::from(i32::from_be_bytes(s)))
}

fn be64(b: &[u8], at: usize) -> Option<i64> {
    let s: [u8; 8] = b.get(at..at + 8)?.try_into().ok()?;
    Some(i64::from_be_bytes(s))
}

/// A TZif file, version 2 or later read by its 64-bit part.
fn parse(b: &[u8]) -> Option<Tz> {
    if b.get(..4)? != b"TZif" {
        return None;
    }
    let version = *b.get(4)?;
    let counts = |at: usize| -> Option<[usize; 6]> {
        let mut c = [0usize; 6];
        for (i, v) in c.iter_mut().enumerate() {
            *v = usize::try_from(be32(b, at + 20 + 4 * i)?).ok()?;
        }
        Some(c)
    };
    // isutcnt, isstdcnt, leapcnt, timecnt, typecnt, charcnt
    let c1 = counts(0)?;
    let (mut at, word) = (44usize, if version >= b'2' { 8 } else { 4 });
    let c = if version >= b'2' {
        let v1 = c1[3] * 4 + c1[3] + c1[4] * 6 + c1[5] + c1[2] * 8 + c1[1] + c1[0];
        at += v1;
        if b.get(at..at + 4)? != b"TZif" {
            return None;
        }
        let c = counts(at)?;
        at += 44;
        c
    } else {
        c1
    };
    let (isut, isstd, leap, timecnt, typecnt, charcnt) = (c[0], c[1], c[2], c[3], c[4], c[5]);
    let mut times = Vec::with_capacity(timecnt);
    for i in 0..timecnt {
        times.push(if word == 8 {
            be64(b, at + 8 * i)?
        } else {
            be32(b, at + 4 * i)?
        });
    }
    at += timecnt * word;
    let idx = b.get(at..at + timecnt)?.to_vec();
    at += timecnt;
    let mut types = Vec::with_capacity(typecnt);
    for i in 0..typecnt {
        let off = be32(b, at + 6 * i)?;
        let dst = *b.get(at + 6 * i + 4)? != 0;
        types.push((off, dst));
    }
    at += typecnt * 6 + charcnt + leap * (word + 4) + isstd + isut;
    let mut tx = Vec::with_capacity(timecnt);
    for (t, &i) in times.iter().zip(&idx) {
        tx.push((*t, types.get(usize::from(i))?.0));
    }
    // Go's lookupFirstZone, simply: the first type that isn't summer time.
    let first = types
        .iter()
        .find(|t| !t.1)
        .or(types.first())
        .map_or(0, |t| t.0);
    let mut extend = None;
    if version >= b'2' {
        let rest = b.get(at..).unwrap_or(&[]);
        if rest.first() == Some(&b'\n') {
            let end = rest.iter().skip(1).position(|&c| c == b'\n')?;
            let footer = std::str::from_utf8(rest.get(1..1 + end)?).ok()?;
            if !footer.is_empty() {
                extend = Some(fixed_rule(footer));
            }
        }
    }
    Some(Tz { tx, first, extend })
}

/// A POSIX TZ rule with no summer time, such as "WIB-7" or "<+0545>-5:45",
/// as its offset east of UTC; None for one that changes the clocks.
fn fixed_rule(rule: &str) -> Option<Offset> {
    let rest = if let Some(r) = rule.strip_prefix('<') {
        r.split_once('>')?.1
    } else {
        let n = rule.find(|c: char| !c.is_ascii_alphabetic())?;
        if n < 3 {
            return None;
        }
        rule.get(n..)?
    };
    let (west, rest) = match rest.as_bytes().first()? {
        b'-' => (-1, rest.get(1..)?),
        b'+' => (1, rest.get(1..)?),
        _ => (1, rest),
    };
    let end = rest
        .find(|c: char| !c.is_ascii_digit() && c != ':')
        .unwrap_or(rest.len());
    if end != rest.len() {
        return None; // a summer time name follows
    }
    let mut parts = rest.split(':');
    let h: i64 = parts.next()?.parse().ok()?;
    let m: i64 = parts.next().map_or(Some(0), |p| p.parse().ok())?;
    let s: i64 = parts.next().map_or(Some(0), |p| p.parse().ok())?;
    Some(-west * (h * 3600 + m * 60 + s))
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::panic)]
mod tests {
    use super::*;

    #[test]
    fn reads_rules_without_summer_time() {
        assert_eq!(fixed_rule("WIB-7"), Some(7 * 3600));
        assert_eq!(fixed_rule("<+0545>-5:45"), Some(5 * 3600 + 45 * 60));
        assert_eq!(fixed_rule("EST5"), Some(-5 * 3600));
        assert_eq!(fixed_rule("EST5EDT,M3.2.0,M11.1.0"), None);
        assert_eq!(fixed_rule("<-03>3"), Some(-3 * 3600));
    }

    #[test]
    fn reads_the_systems_zones() {
        let now = chrono::DateTime::parse_from_rfc3339("2026-12-28T10:00:00Z")
            .unwrap()
            .with_timezone(&Utc);
        assert_eq!(load("", now, 15), Zone::Fixed(0));
        assert_eq!(load("UTC", now, 15), Zone::Fixed(0));
        assert_eq!(load("../etc/passwd", now, 15), Zone::Unknown);
        assert_eq!(load("Local", now, 15), Zone::Other);
        if std::path::Path::new("/usr/share/zoneinfo/Asia/Jakarta").exists() {
            assert_eq!(load("Asia/Jakarta", now, 15), Zone::Fixed(7 * 3600));
            assert_eq!(
                load("Asia/Kathmandu", now, 15),
                Zone::Fixed(5 * 3600 + 45 * 60)
            );
            assert_eq!(load("Nowhere/Atall", now, 15), Zone::Other);
            // New York's clocks change in March.
            let march = chrono::DateTime::parse_from_rfc3339("2027-03-05T10:00:00Z")
                .unwrap()
                .with_timezone(&Utc);
            assert_eq!(load("America/New_York", march, 15), Zone::Other);
            assert_eq!(load("America/New_York", now, 15), Zone::Fixed(-5 * 3600));
            // They went back an hour at 06:00 UTC on 1 November 2026: that
            // day still counts, two days on it doesn't.
            let at = |s: &str| {
                chrono::DateTime::parse_from_rfc3339(s)
                    .unwrap()
                    .with_timezone(&Utc)
            };
            assert_eq!(
                load("America/New_York", at("2026-11-01T12:00:00Z"), 15),
                Zone::Other
            );
            assert_eq!(
                load("America/New_York", at("2026-11-03T12:00:00Z"), 15),
                Zone::Fixed(-5 * 3600)
            );
        }
    }
}
