// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! Time zones as Go's `time.LoadLocation` finds them: the IANA files
//! under $ZONEINFO or the system's zoneinfo folders, with the rule in a
//! file's last line for the times after its list, and for a host without
//! them the copy of every zone the server carries.

use chrono::{DateTime, Datelike, Days, NaiveDate, NaiveDateTime, NaiveTime, Utc};

/// An offset east of UTC, in seconds.
pub type Offset = i64;

/// What a name turns out to be.
#[derive(Debug)]
pub enum Found {
    Zone(Zone),
    /// Go's LoadLocation refuses the name.
    Unknown,
    /// This host can't tell: no file for it here.
    Elsewhere,
}

/// Go's `platformZoneSources`.
const SOURCES: [&str; 4] = [
    "/usr/share/zoneinfo/",
    "/usr/share/lib/zoneinfo/",
    "/usr/lib/locale/TZ/",
    "/etc/zoneinfo/",
];

const DAY: i64 = 86400;

/// Go's `containsDotDot`.
fn dot_dot(s: &str) -> bool {
    s.split('/').any(|p| p == "..")
}

/// The zone called `name`; no name is UTC, as in Go.
pub fn find(name: &str) -> Found {
    if name.is_empty() || name == "UTC" {
        return Found::Zone(Zone::utc());
    }
    if name == "Local" {
        return Found::Elsewhere; // the Go server's own zone
    }
    if dot_dot(name) || name.starts_with('/') || name.starts_with('\\') {
        return Found::Unknown;
    }
    let mut dirs: Vec<String> = Vec::new();
    if let Ok(z) = std::env::var("ZONEINFO") {
        if z.ends_with(".zip") {
            return Found::Elsewhere;
        }
        dirs.push(format!("{}/", z.trim_end_matches('/')));
    }
    dirs.extend(SOURCES.iter().map(|s| (*s).to_owned()));
    for d in dirs {
        if let Ok(b) = std::fs::read(format!("{d}{name}")) {
            // Go reports a broken file as an error too, as for a name it
            // doesn't know.
            return parse(&b).map_or(Found::Unknown, Found::Zone);
        }
    }
    // No file on this host: the copy the server carries, as Go's does.
    jiff_tzdb::get(name)
        .and_then(|(_, b)| parse(b))
        .map_or(Found::Unknown, Found::Zone)
}

/// Go's `time.Location`: the parts that turn times into local ones.
#[derive(Clone, Debug)]
pub struct Zone {
    /// Transition times and the offset from each on, never empty.
    tx: Vec<(i64, Offset)>,
    /// Which of `kinds` each transition starts.
    starts: Vec<u8>,
    /// The offsets the clocks here have had, with their short names.
    kinds: Vec<(Offset, String)>,
    /// The offset before the first transition.
    first: Offset,
    /// The rule for times after the last transition.
    extend: Option<Rules>,
}

/// An offset and the span of time (from, up to but not including) it is
/// known to hold for.
struct Span {
    off: Offset,
    from: i64,
    to: i64,
}

impl Zone {
    /// The server's own zone, by $TZ or the host's setting: Go's
    /// `time.Local`. UTC when neither can be read.
    pub fn here() -> Zone {
        let file = |at: &str| std::fs::read(at).ok().and_then(|b| parse(&b));
        let named = match std::env::var("TZ") {
            Err(_) => return file("/etc/localtime").unwrap_or_else(Zone::utc),
            Ok(tz) => tz,
        };
        let name = named.strip_prefix(':').unwrap_or(&named);
        if name.starts_with('/') {
            return file(name).unwrap_or_else(Zone::utc);
        }
        match find(name) {
            Found::Zone(z) => z,
            _ => Zone::utc(),
        }
    }

    pub fn utc() -> Zone {
        Zone {
            tx: vec![(i64::MIN, 0)],
            starts: vec![0],
            kinds: vec![(0, "UTC".to_owned())],
            first: 0,
            extend: None,
        }
    }

    /// Go's `Location.lookup`.
    fn lookup(&self, at: i64) -> Span {
        let n = self.tx.partition_point(|&(t, _)| t <= at);
        let to = self.tx.get(n).map_or(i64::MAX, |t| t.0);
        let Some(&(from, off)) = n.checked_sub(1).and_then(|i| self.tx.get(i)) else {
            return Span {
                off: self.first,
                from: i64::MIN,
                to,
            };
        };
        match &self.extend {
            Some(rules) if n == self.tx.len() => rules.at(from, at),
            _ => Span { off, from, to },
        }
    }

    /// The offset in use `unix` seconds after 1970 began, and its short
    /// name, such as WIB: Go's `Time.Zone`.
    pub fn offset(&self, unix: i64) -> (Offset, &str) {
        let off = self.lookup(unix).off;
        let started = self.tx.partition_point(|&(t, _)| t <= unix);
        // A rule's offsets are those last in use, under the same names.
        let recent = self.starts.iter().take(started).rev();
        let name = recent
            .filter_map(|&k| self.kinds.get(usize::from(k)))
            .chain(&self.kinds)
            .find(|k| k.0 == off)
            .map_or("", |k| k.1.as_str());
        (off, name)
    }

    /// The local date and time at `at`.
    pub fn local(&self, at: DateTime<Utc>) -> NaiveDateTime {
        let off = self.lookup(at.timestamp()).off;
        let utc = at.naive_utc();
        utc.checked_add_signed(chrono::Duration::seconds(off))
            .unwrap_or(utc)
    }

    /// The day it is here at `at`, in days since 1 January 1970.
    pub fn day(&self, at: DateTime<Utc>) -> i64 {
        self.local(at).and_utc().timestamp().div_euclid(DAY)
    }

    /// The time a local clock shows `clock`: Go's `time.Date`, with its
    /// choices for a time the clocks skip or show twice.
    pub fn at(&self, clock: NaiveDateTime) -> DateTime<Utc> {
        let shown = clock.and_utc();
        let unix = shown.timestamp();
        let span = self.lookup(unix);
        let mut off = span.off;
        if off != 0 {
            let utc = unix - off;
            if utc < span.from || utc >= span.to {
                off = self.lookup(utc).off;
            }
        }
        shown
            .checked_sub_signed(chrono::Duration::seconds(off))
            .unwrap_or(shown)
    }

    /// The next time after `after` that the clocks here show `minute`
    /// (minutes after midnight) on one of `weekdays` (0 is Sunday; none is
    /// every day): Go's `NextVisitRun` for a schedule.
    pub fn next(&self, minute: i64, weekdays: &[i64], after: DateTime<Utc>) -> DateTime<Utc> {
        let secs = u32::try_from(minute.clamp(0, 24 * 60 - 1) * 60).unwrap_or(0);
        let clock = NaiveTime::from_num_seconds_from_midnight_opt(secs, 0).unwrap_or_default();
        // Go counts on from the day's first moment, which is another hour
        // (of the day before, even) where the clocks skip midnight.
        let first = self.local(self.at(self.local(after).date().and_time(NaiveTime::MIN)));
        for i in 0..15 {
            let Some(day) = first.checked_add_days(Days::new(i)) else {
                break;
            };
            let day = self.local(self.at(day)).date();
            let when = self.at(day.and_time(clock));
            let weekday = i64::from(self.local(when).weekday().num_days_from_sunday());
            if when > after && (weekdays.is_empty() || weekdays.contains(&weekday)) {
                return when;
            }
        }
        after + chrono::Duration::hours(24)
    }
}

/// A POSIX TZ rule: the winter offset, and summer time's when it has one.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Rules {
    std: Offset,
    summer: Option<Summer>,
}

/// Summer time: its offset, and the moments of the year it starts and
/// ends, by the clocks then in use.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Summer {
    off: Offset,
    start: Change,
    end: Change,
}

/// The day of the year a change comes on, and the seconds after its
/// midnight.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Change {
    day: ChangeDay,
    time: i64,
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum ChangeDay {
    /// 1 to 365, never counting 29 February.
    Julian(i64),
    /// 0 to 365, counting it.
    OfYear(i64),
    /// The nth (5 is the last) weekday of a month.
    OfMonth { month: u32, week: i64, day: i64 },
}

impl Change {
    /// Go's `tzruleTime`: seconds since the year began, in UTC when the
    /// clocks were `off` east of it.
    fn seconds(&self, year: i32, off: Offset) -> i64 {
        let first = |m: u32| NaiveDate::from_ymd_opt(year, m, 1).unwrap_or_default();
        let day = match self.day {
            ChangeDay::Julian(d) => {
                let leap = first(1).leap_year();
                d - 1 + i64::from(leap && d >= 60)
            }
            ChangeDay::OfYear(d) => d,
            ChangeDay::OfMonth { month, week, day } => {
                let start = first(month);
                let length = i64::from(start.num_days_in_month());
                let mut d = (day - i64::from(start.weekday().num_days_from_sunday())).rem_euclid(7);
                for _ in 1..week {
                    if d + 7 >= length {
                        break;
                    }
                    d += 7;
                }
                i64::from(start.ordinal0()) + d
            }
        };
        day * DAY + self.time - off
    }
}

impl Rules {
    /// Go's `tzset`: the offset at `at`, where the zone's list ended at
    /// `last`.
    fn at(&self, last: i64, at: i64) -> Span {
        let Some(summer) = &self.summer else {
            return Span {
                off: self.std,
                from: last,
                to: i64::MAX,
            };
        };
        let year = DateTime::from_timestamp(at, 0).map_or(1970, |t| t.year());
        let begins = |y: i32| {
            NaiveDate::from_ymd_opt(y, 1, 1)
                .unwrap_or_default()
                .and_time(NaiveTime::MIN)
                .and_utc()
                .timestamp()
        };
        let year_start = begins(year);
        let into = at - year_start;
        let mut start = summer.start.seconds(year, self.std);
        let mut end = summer.end.seconds(year, summer.off);
        let (mut outside, mut inside) = (self.std, summer.off);
        if end < start {
            // The south's summer runs over the new year.
            (start, end) = (end, start);
            (outside, inside) = (inside, outside);
        }
        let (off, from, to) = if into < start {
            (outside, year_start, year_start + start)
        } else if into >= end {
            (outside, year_start + end, begins(year + 1))
        } else {
            (inside, year_start + start, year_start + end)
        };
        Span { off, from, to }
    }

    /// Reads a rule such as "EST5EDT,M3.2.0,M11.1.0" or "<+0545>-5:45";
    /// None when Go doesn't take it either.
    fn read(s: &str) -> Option<Rules> {
        let s = zone_name(s)?;
        let (std, s) = offset(s)?;
        let std = -std;
        if s.is_empty() || s.starts_with(',') {
            return Some(Rules { std, summer: None });
        }
        let mut s = zone_name(s)?;
        let mut off = std + 3600;
        if !s.is_empty() && !s.starts_with(',') {
            let (o, rest) = offset(s)?;
            off = -o;
            s = rest;
        }
        if s.is_empty() {
            s = ",M3.2.0,M11.1.0";
        }
        let (start, s) = change(s.strip_prefix([',', ';'])?)?;
        let (end, s) = change(s.strip_prefix(',')?)?;
        s.is_empty().then_some(Rules {
            std,
            summer: Some(Summer { off, start, end }),
        })
    }
}

/// What follows a zone's short name: Go's `tzsetName`.
fn zone_name(s: &str) -> Option<&str> {
    if let Some(r) = s.strip_prefix('<') {
        return Some(r.split_once('>')?.1);
    }
    let n = s
        .find(|c: char| c.is_ascii_digit() || ",-+".contains(c))
        .unwrap_or(s.len());
    if n < 3 {
        return None;
    }
    s.get(n..)
}

/// Hours, minutes and seconds with a sign: Go's `tzsetOffset`.
fn offset(s: &str) -> Option<(i64, &str)> {
    let (sign, s) = match s.strip_prefix('-') {
        Some(r) => (-1, r),
        None => (1, s.strip_prefix('+').unwrap_or(s)),
    };
    let (hours, mut s) = number(s, 0, 24 * 7)?;
    let mut off = hours * 3600;
    for unit in [60, 1] {
        let Some(r) = s.strip_prefix(':') else {
            break;
        };
        let (n, rest) = number(r, 0, 59)?;
        off += n * unit;
        s = rest;
    }
    Some((sign * off, s))
}

/// When a change comes: Go's `tzsetRule`.
fn change(s: &str) -> Option<(Change, &str)> {
    let (day, s) = if let Some(r) = s.strip_prefix('J') {
        let (d, r) = number(r, 1, 365)?;
        (ChangeDay::Julian(d), r)
    } else if let Some(r) = s.strip_prefix('M') {
        let (month, r) = number(r, 1, 12)?;
        let (week, r) = number(r.strip_prefix('.')?, 1, 5)?;
        let (day, r) = number(r.strip_prefix('.')?, 0, 6)?;
        let month = u32::try_from(month).ok()?;
        (ChangeDay::OfMonth { month, week, day }, r)
    } else {
        let (d, r) = number(s, 0, 365)?;
        (ChangeDay::OfYear(d), r)
    };
    let Some(r) = s.strip_prefix('/') else {
        return Some((Change { day, time: 7200 }, s)); // 02:00
    };
    let (time, r) = offset(r)?;
    Some((Change { day, time }, r))
}

/// A whole number from `min` to `max`: Go's `tzsetNum`.
fn number(s: &str, min: i64, max: i64) -> Option<(i64, &str)> {
    let end = s.find(|c: char| !c.is_ascii_digit()).unwrap_or(s.len());
    let n: i64 = s.get(..end)?.parse().ok()?;
    (min..=max).contains(&n).then_some((n, s.get(end..)?))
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
fn parse(b: &[u8]) -> Option<Zone> {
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
    let names = b.get(at + typecnt * 6..at + typecnt * 6 + charcnt)?;
    let mut kinds = Vec::with_capacity(typecnt);
    let mut types = Vec::with_capacity(typecnt);
    for i in 0..typecnt {
        let off = be32(b, at + 6 * i)?;
        let dst = *b.get(at + 6 * i + 4)? != 0;
        types.push((off, dst));
        let name = names.get(usize::from(*b.get(at + 6 * i + 5)?)..)?;
        let name = name.split(|&c| c == 0).next().unwrap_or(&[]);
        kinds.push((off, String::from_utf8_lossy(name).into_owned()));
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
    let mut starts = idx;
    if tx.is_empty() {
        tx.push((i64::MIN, types.first()?.0));
        starts.push(0);
    }
    let mut extend = None;
    if version >= b'2' {
        let rest = b.get(at..).unwrap_or(&[]);
        if rest.first() == Some(&b'\n') {
            let end = rest.iter().skip(1).position(|&c| c == b'\n')?;
            let footer = std::str::from_utf8(rest.get(1..1 + end)?).ok()?;
            if !footer.is_empty() {
                extend = Rules::read(footer);
            }
        }
    }
    Some(Zone {
        tx,
        starts,
        kinds,
        first,
        extend,
    })
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::panic)]
mod tests {
    use super::*;

    fn utc(s: &str) -> DateTime<Utc> {
        DateTime::parse_from_rfc3339(s).unwrap().with_timezone(&Utc)
    }

    fn zone(name: &str) -> Zone {
        match find(name) {
            Found::Zone(z) => z,
            other => panic!("{name}: {other:?}"),
        }
    }

    #[test]
    fn reads_rules() {
        let fixed = |s: &str| Rules::read(s).filter(|r| r.summer.is_none()).map(|r| r.std);
        assert_eq!(fixed("WIB-7"), Some(7 * 3600));
        assert_eq!(fixed("<+0545>-5:45"), Some(5 * 3600 + 45 * 60));
        assert_eq!(fixed("EST5"), Some(-5 * 3600));
        assert_eq!(fixed("<-03>3"), Some(-3 * 3600));
        assert_eq!(fixed("X5"), None);
        for bad in [
            "",
            "EST",
            "EST5EDT,M3.2.0",
            "EST5EDT,M13.2.0,M11.1.0",
            "EST5EDT,M3.2.0,M11.1.0x",
        ] {
            assert_eq!(Rules::read(bad), None, "{bad}");
        }
        assert!(Rules::read("EST5EDT").unwrap().summer.is_some());
    }

    #[test]
    fn knows_names_as_go_does() {
        assert!(matches!(find(""), Found::Zone(_)));
        assert!(matches!(find("../etc/passwd"), Found::Unknown));
        assert!(matches!(find("Local"), Found::Elsewhere));
        assert!(matches!(find("Nowhere/Atall"), Found::Unknown));
    }

    #[test]
    fn offsets_have_names() {
        let at = |z: &str, t: &str| {
            let z = zone(z);
            let (off, name) = z.offset(utc(t).timestamp());
            (off, name.to_owned())
        };
        let is = |off: i64, name: &str| (off, name.to_owned());
        assert_eq!(at("UTC", "2024-01-02T00:00:00Z"), is(0, "UTC"));
        assert_eq!(at("Asia/Jakarta", "2024-01-02T00:00:00Z"), is(25200, "WIB"));
        let new_york = "America/New_York";
        assert_eq!(at(new_york, "2024-01-02T00:00:00Z"), is(-18000, "EST"));
        assert_eq!(at(new_york, "2090-07-02T00:00:00Z"), is(-14400, "EDT"));
        let sao = "America/Sao_Paulo";
        assert_eq!(at(sao, "1890-01-01T03:06:28Z"), is(-11188, "LMT"));
        assert_eq!(at(sao, "2020-01-01T03:00:00Z"), is(-10800, "-03"));
    }

    /// testdata/visit_zones.json holds what Go's time package makes of
    /// many zones: the next runs of schedules, before and after their
    /// clocks change, and in years only the rule of a file's last line
    /// covers.
    #[test]
    fn schedules_follow_the_clocks_as_go_does() {
        if !std::path::Path::new("/usr/share/zoneinfo/Asia/Jakarta").exists() {
            return;
        }
        let all: serde_json::Value =
            serde_json::from_str(include_str!("../../testdata/visit_zones.json")).unwrap();
        let mut n = 0;
        for z in all.as_array().unwrap() {
            let name = z["zone"].as_str().unwrap();
            let here = zone(name);
            for r in z["runs"].as_array().unwrap() {
                let after = utc(r["after"].as_str().unwrap());
                let days: Vec<i64> = r["days"]
                    .as_array()
                    .map(|d| d.iter().filter_map(serde_json::Value::as_i64).collect())
                    .unwrap_or_default();
                let got = here.next(r["minute"].as_i64().unwrap(), &days, after);
                assert_eq!(got, utc(r["next"].as_str().unwrap()), "{name} {r}");
                assert_eq!(here.day(after), r["day"].as_i64().unwrap(), "{name} {r}");
                n += 1;
            }
        }
        assert!(n > 1000, "{n}");
    }
}
