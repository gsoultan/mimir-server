// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! Go's `time.Parse`, for the layouts tables' dates are read with
//! (`schema.DateLayouts` and plain's clock layouts), and the calendar
//! arithmetic around it, so a cell reads as the same moment on both
//! servers.

/// One piece of a layout: a literal, or a value Go reads.
#[derive(Clone, Copy, Debug)]
pub enum Tok {
    Lit(&'static str),
    LongYear,
    ZeroMonth,
    /// 1
    NumMonth,
    ZeroDay,
    Day,
    Month,
    LongMonth,
    Hour,
    Hour12,
    ZeroMinute,
    ZeroSecond,
    Pm,
    ColonTz,
    /// .999999999: a fraction of a second, if there is one.
    Frac9,
}

use Tok::*;

/// `time.RFC3339`.
pub const RFC3339: &[Tok] = &[
    LongYear,
    Lit("-"),
    ZeroMonth,
    Lit("-"),
    ZeroDay,
    Lit("T"),
    Hour,
    Lit(":"),
    ZeroMinute,
    Lit(":"),
    ZeroSecond,
    ColonTz,
];

/// A moment as Go's `time.Time` holds it: the wall clock where it was
/// read, and that place's offset from UTC in seconds.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct GoTime {
    pub year: i64,
    pub month: u32,
    pub day: u32,
    pub hour: u32,
    pub min: u32,
    pub sec: u32,
    pub nsec: u32,
    pub offset: i64,
}

/// Days from 1970-01-01 to the given day of the proleptic Gregorian
/// calendar.
pub fn days_from_civil(y: i64, m: u32, d: u32) -> i64 {
    let y = if m <= 2 { y - 1 } else { y };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let m = i64::from(m);
    let mp = (m + 9) % 12;
    let doy = (153 * mp + 2) / 5 + i64::from(d) - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

/// The day `days` after 1970-01-01: year, month and day.
pub fn civil_from_days(days: i64) -> (i64, u32, u32) {
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = u32::try_from(doy - (153 * mp + 2) / 5 + 1).unwrap_or(1);
    let m = u32::try_from(if mp < 10 { mp + 3 } else { mp - 9 }).unwrap_or(1);
    (if m <= 2 { y + 1 } else { y }, m, d)
}

pub fn leap(y: i64) -> bool {
    y % 4 == 0 && (y % 100 != 0 || y % 400 == 0)
}

/// Go's `daysIn`.
pub fn days_in(m: u32, y: i64) -> u32 {
    match m {
        2 if leap(y) => 29,
        2 => 28,
        4 | 6 | 9 | 11 => 30,
        _ => 31,
    }
}

impl GoTime {
    /// Seconds since 1970 (Go's `Unix`).
    pub fn unix(&self) -> i64 {
        days_from_civil(self.year, self.month, self.day) * 86400
            + i64::from(self.hour) * 3600
            + i64::from(self.min) * 60
            + i64::from(self.sec)
            - self.offset
    }

    /// Go's `Weekday`: 0 for Sunday.
    pub fn weekday(&self) -> u32 {
        let d = days_from_civil(self.year, self.month, self.day);
        u32::try_from((d + 4).rem_euclid(7)).unwrap_or(0)
    }

    /// Go's `schema.yearOf`: the year with its fraction, the middle of
    /// 2024 being 2024.5.
    pub fn year_of(&self) -> f64 {
        let into = (days_from_civil(self.year, self.month, self.day)
            - days_from_civil(self.year, 1, 1))
            * 86400
            + i64::from(self.hour) * 3600
            + i64::from(self.min) * 60
            + i64::from(self.sec);
        let nanos = into * 1_000_000_000 + i64::from(self.nsec);
        let len = (days_from_civil(self.year + 1, 1, 1) - days_from_civil(self.year, 1, 1))
            * 86400
            * 1_000_000_000;
        self.year as f64 + nanos as f64 / len as f64
    }

    /// The same moment in UTC.
    pub fn utc(&self) -> GoTime {
        from_unix(self.unix(), self.nsec)
    }

    /// `Format("2006-01-02")`.
    pub fn date_only(&self) -> String {
        format!("{}-{:02}-{:02}", year4(self.year), self.month, self.day)
    }

    /// `Format("2006-01-02T15:04:05")`.
    pub fn date_time(&self) -> String {
        format!("{}T{}", self.date_only(), self.clock())
    }

    /// `Format("15:04:05")`.
    pub fn clock(&self) -> String {
        format!("{:02}:{:02}:{:02}", self.hour, self.min, self.sec)
    }
}

fn year4(y: i64) -> String {
    if y < 0 {
        format!("-{:04}", -y)
    } else {
        format!("{y:04}")
    }
}

/// The UTC time `secs` seconds after 1970.
pub fn from_unix(secs: i64, nsec: u32) -> GoTime {
    let days = secs.div_euclid(86400);
    let rest = secs.rem_euclid(86400);
    let (year, month, day) = civil_from_days(days);
    GoTime {
        year,
        month,
        day,
        hour: u32::try_from(rest / 3600).unwrap_or(0),
        min: u32::try_from(rest % 3600 / 60).unwrap_or(0),
        sec: u32::try_from(rest % 60).unwrap_or(0),
        nsec,
        offset: 0,
    }
}

/// The moment `secs` seconds after 1970 in Go's `time.Local`: the zone
/// $TZ names, or /etc/localtime when $TZ isn't set, UTC when it is empty
/// or can't be read.
pub fn local(secs: i64) -> GoTime {
    let offset = local_offset(secs);
    let mut t = from_unix(secs.saturating_add(offset), 0);
    t.offset = offset;
    t
}

/// Today in Go's `time.Local`, as `Format("2006-01-02")` writes it.
pub fn local_today() -> String {
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| i64::try_from(d.as_secs()).unwrap_or(0));
    local(now).date_only()
}

/// Go's `initLocal`: the zone file Local comes from.
fn local_zone() -> Option<Vec<u8>> {
    match std::env::var("TZ") {
        Err(_) => std::fs::read("/etc/localtime").ok(),
        Ok(tz) => {
            let tz = tz.strip_prefix(':').unwrap_or(&tz);
            if tz.is_empty() || tz == "UTC" {
                return None;
            }
            if tz.starts_with('/') {
                return std::fs::read(tz).ok();
            }
            [
                "/usr/share/zoneinfo/",
                "/usr/share/lib/zoneinfo/",
                "/usr/lib/locale/TZ/",
                "/etc/zoneinfo/",
            ]
            .iter()
            .find_map(|dir| std::fs::read(format!("{dir}{tz}")).ok())
        }
    }
}

/// The offset from UTC of Go's `time.Local` at `secs`, in seconds.
pub fn local_offset(secs: i64) -> i64 {
    local_zone()
        .and_then(|z| tzif_offset(&z, secs))
        .unwrap_or(0)
}

fn be32(b: &[u8], at: usize) -> Option<u32> {
    Some(u32::from_be_bytes(b.get(at..at + 4)?.try_into().ok()?))
}

fn be64(b: &[u8], at: usize) -> Option<i64> {
    Some(i64::from_be_bytes(b.get(at..at + 8)?.try_into().ok()?))
}

/// The offset a TZif zone file gives at `secs`, as Go's `lookup` finds
/// it: the zone of the last change at or before then; before the first,
/// the first zone that isn't summer time; after the last, the zone the
/// file's closing rule names when that rule has no summer time.
fn tzif_offset(z: &[u8], secs: i64) -> Option<i64> {
    if z.get(..4)? != b"TZif" {
        return None;
    }
    let counts = |b: &[u8], at: usize| -> Option<[usize; 6]> {
        let mut c = [0usize; 6];
        for (i, n) in c.iter_mut().enumerate() {
            *n = usize::try_from(be32(b, at + 20 + 4 * i)?).ok()?;
        }
        Some(c)
    };
    let [isut, isstd, leap, timecnt, typecnt, charcnt] = counts(z, 0)?;
    let v1 = timecnt * 5 + typecnt * 6 + charcnt + leap * 8 + isstd + isut;
    let (body, size, c) = if *z.get(4)? >= b'2' {
        let at = 44 + v1;
        let c = counts(z, at)?;
        if z.get(at..at + 4)? != b"TZif" {
            return None;
        }
        (at + 44, 8, c)
    } else {
        (44, 4, [isut, isstd, leap, timecnt, typecnt, charcnt])
    };
    let [isut, isstd, leap, timecnt, typecnt, charcnt] = c;
    let when = |i: usize| -> Option<i64> {
        if size == 8 {
            be64(z, body + 8 * i)
        } else {
            be32(z, body + 4 * i).map(|v| i64::from(v as i32))
        }
    };
    let idx_at = body + size * timecnt;
    let types_at = idx_at + timecnt;
    let zone = |t: usize| -> Option<(i64, bool)> {
        let at = types_at + 6 * t;
        let off = i64::from(be32(z, at)? as i32);
        Some((off, *z.get(at + 4)? != 0))
    };
    if typecnt == 0 {
        return None;
    }
    let first = || -> Option<i64> {
        for t in 0..typecnt {
            let (off, dst) = zone(t)?;
            if !dst {
                return Some(off);
            }
        }
        zone(0).map(|(off, _)| off)
    };
    if timecnt == 0 || secs < when(0)? {
        return first();
    }
    let (mut lo, mut hi) = (0, timecnt);
    while hi - lo > 1 {
        let m = (lo + hi) / 2;
        if secs < when(m)? {
            hi = m;
        } else {
            lo = m;
        }
    }
    let last = zone(usize::from(*z.get(idx_at + lo)?))?.0;
    if lo + 1 == timecnt && size == 8 {
        let foot_at = types_at + 6 * typecnt + charcnt + leap * 12 + isstd + isut;
        if let Some(off) = z.get(foot_at..).and_then(rule_offset) {
            return Some(off);
        }
    }
    Some(last)
}

/// The offset a TZif file's closing POSIX rule gives, such as "WIB-7",
/// when it has no summer time.
fn rule_offset(foot: &[u8]) -> Option<i64> {
    let foot = foot.strip_prefix(b"\n")?;
    let end = foot.iter().position(|&c| c == b'\n')?;
    let rule = std::str::from_utf8(foot.get(..end)?).ok()?;
    let rest = if let Some(r) = rule.strip_prefix('<') {
        r.split_once('>')?.1
    } else {
        let n = rule.find(|c: char| !c.is_ascii_alphabetic())?;
        if n < 3 {
            return None;
        }
        &rule[n..]
    };
    let (neg, rest) = match rest.as_bytes().first()? {
        b'-' => (true, &rest[1..]),
        b'+' => (false, &rest[1..]),
        _ => (false, rest),
    };
    let mut secs = 0i64;
    for (i, part) in rest.split(':').enumerate() {
        if i > 2 || part.is_empty() || !part.bytes().all(|c| c.is_ascii_digit()) {
            return None;
        }
        secs += part.parse::<i64>().ok()? * [3600, 60, 1][i];
    }
    // POSIX counts west of Greenwich as positive.
    Some(if neg { secs } else { -secs })
}

const SHORT_MONTHS: [&str; 12] = [
    "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
];
const LONG_MONTHS: [&str; 12] = [
    "January",
    "February",
    "March",
    "April",
    "May",
    "June",
    "July",
    "August",
    "September",
    "October",
    "November",
    "December",
];

fn digit(s: &[u8], i: usize) -> bool {
    s.get(i).is_some_and(u8::is_ascii_digit)
}

/// Go's `getnum`.
fn getnum(s: &[u8], fixed: bool) -> Option<(u32, &[u8])> {
    if !digit(s, 0) {
        return None;
    }
    let a = u32::from(*s.first()? - b'0');
    if !digit(s, 1) {
        if fixed {
            return None;
        }
        return Some((a, s.get(1..)?));
    }
    Some((a * 10 + u32::from(*s.get(1)? - b'0'), s.get(2..)?))
}

/// Go's `lookup`, with its case-blind `match`.
fn lookup<'a>(tab: &[&str], val: &'a [u8]) -> Option<(u32, &'a [u8])> {
    for (i, v) in tab.iter().enumerate() {
        if let Some(head) = val.get(..v.len()) {
            if head.eq_ignore_ascii_case(v.as_bytes()) {
                return Some((u32::try_from(i).ok()?, val.get(v.len()..)?));
            }
        }
    }
    None
}

fn cutspace(mut s: &[u8]) -> &[u8] {
    while let [b' ', rest @ ..] = s {
        s = rest;
    }
    s
}

/// Go's `skip`: a layout's literal, a space in it standing for any
/// number of them.
fn skip<'a>(mut value: &'a [u8], prefix: &str) -> Option<&'a [u8]> {
    let mut p = prefix.as_bytes();
    while let Some(&c) = p.first() {
        if c == b' ' {
            if value.first().is_some_and(|&v| v != b' ') {
                return None;
            }
            p = cutspace(p);
            value = cutspace(value);
            continue;
        }
        if value.first() != Some(&c) {
            return None;
        }
        p = p.get(1..)?;
        value = value.get(1..)?;
    }
    Some(value)
}

/// A fraction of a second after the seconds, any number of digits, as
/// Go reads one: its nanoseconds and the rest of the value.
fn fraction(v: &[u8]) -> Option<(u32, &[u8])> {
    if v.len() < 2 || !(v[0] == b'.' || v[0] == b',') || !digit(v, 1) {
        return None;
    }
    let mut n = 2;
    while digit(v, n) {
        n += 1;
    }
    let take = n.min(10);
    let digits = std::str::from_utf8(v.get(1..take)?).ok()?;
    let mut ns: u64 = digits.parse().ok()?;
    for _ in take..10 {
        ns *= 10;
    }
    Some((u32::try_from(ns).ok()?, v.get(n..)?))
}

/// Go's `time.Parse(layout, value)`, for the layouts above, in UTC
/// unless the value names its zone.
pub fn parse(layout: &[Tok], value: &str) -> Option<GoTime> {
    let mut v = value.as_bytes();
    let (mut year, mut month, mut day) = (0i64, -1i64, -1i64);
    let (mut hour, mut min, mut sec, mut nsec) = (0u32, 0u32, 0u32, 0u32);
    let mut offset: Option<i64> = None;
    let (mut am, mut pm) = (false, false);
    for tok in layout {
        match *tok {
            Lit(s) => v = skip(v, s)?,
            LongYear => {
                if v.len() < 4 || !digit(v, 0) {
                    return None;
                }
                let p = v.get(..4)?;
                if !p.iter().all(u8::is_ascii_digit) {
                    return None;
                }
                year = std::str::from_utf8(p).ok()?.parse().ok()?;
                v = v.get(4..)?;
            }
            ZeroMonth | NumMonth => {
                let (m, rest) = getnum(v, matches!(tok, ZeroMonth))?;
                if m == 0 || m > 12 {
                    return None;
                }
                month = i64::from(m);
                v = rest;
            }
            Month | LongMonth => {
                let tab: &[&str] = if matches!(tok, Month) {
                    &SHORT_MONTHS
                } else {
                    &LONG_MONTHS
                };
                let (m, rest) = lookup(tab, v)?;
                month = i64::from(m) + 1;
                v = rest;
            }
            ZeroDay | Day => {
                let (d, rest) = getnum(v, matches!(tok, ZeroDay))?;
                day = i64::from(d);
                v = rest;
            }
            Hour | Hour12 => {
                let (h, rest) = getnum(v, false)?;
                if matches!(tok, Hour) && h >= 24 || matches!(tok, Hour12) && h > 12 {
                    return None;
                }
                hour = h;
                v = rest;
            }
            ZeroMinute => {
                let (m, rest) = getnum(v, true)?;
                if m >= 60 {
                    return None;
                }
                min = m;
                v = rest;
            }
            ZeroSecond => {
                let (s, rest) = getnum(v, true)?;
                if s >= 60 {
                    return None;
                }
                sec = s;
                v = rest;
                // Parts of a second the layout doesn't name are read too.
                if let Some((ns, rest)) = fraction(v) {
                    nsec = ns;
                    v = rest;
                }
            }
            Frac9 => {
                if let Some((ns, rest)) = fraction(v) {
                    nsec = ns;
                    v = rest;
                }
            }
            Pm => {
                let p = v.get(..2)?;
                match p {
                    b"PM" => pm = true,
                    b"AM" => am = true,
                    _ => return None,
                }
                v = v.get(2..)?;
            }
            ColonTz => {
                if v.first() == Some(&b'Z') {
                    v = v.get(1..)?;
                    offset = Some(0);
                } else {
                    if v.len() < 6 || v[3] != b':' {
                        return None;
                    }
                    let sign = v[0];
                    let (hr, _) = getnum(v.get(1..3)?, true)?;
                    let (mm, _) = getnum(v.get(4..6)?, true)?;
                    if hr > 24 || mm > 60 {
                        return None;
                    }
                    let mut off = i64::from(hr * 60 + mm) * 60;
                    match sign {
                        b'+' => {}
                        b'-' => off = -off,
                        _ => return None,
                    }
                    offset = Some(off);
                    v = v.get(6..)?;
                }
            }
        }
    }
    if !v.is_empty() {
        return None;
    }
    if pm && hour < 12 {
        hour += 12;
    } else if am && hour == 12 {
        hour = 0;
    }
    if month < 0 {
        month = 1;
    }
    if day < 0 {
        day = 1;
    }
    let month = u32::try_from(month).ok()?;
    let day = u32::try_from(day).ok()?;
    if day < 1 || day > days_in(month, year) {
        return None;
    }
    Some(GoTime {
        year,
        month,
        day,
        hour,
        min,
        sec,
        nsec,
        offset: offset.unwrap_or(0),
    })
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::panic)]
mod tests {
    use super::*;

    #[test]
    fn counts_days_as_go_does() {
        for d in [-800_000, -1, 0, 1, 59, 365, 18_000, 2_932_896] {
            let (y, m, dd) = civil_from_days(d);
            assert_eq!(days_from_civil(y, m, dd), d);
        }
        assert_eq!(days_from_civil(1970, 1, 1), 0);
        assert_eq!(from_unix(0, 0).weekday(), 4);
        let t = parse(RFC3339, "2026-12-31T08:30:00+07:00").unwrap();
        assert_eq!(t.unix(), 1_798_680_600);
        assert_eq!(t.utc().date_time(), "2026-12-31T01:30:00");
    }

    #[test]
    fn reads_zone_rules_as_go_does() {
        assert_eq!(rule_offset(b"\nWIB-7\n"), Some(25200));
        assert_eq!(rule_offset(b"\nUTC0\n"), Some(0));
        assert_eq!(rule_offset(b"\n<-03>3\n"), Some(-10800));
        assert_eq!(rule_offset(b"\nIST-5:30\n"), Some(19800));
        assert_eq!(rule_offset(b"\nCET-1CEST,M3.5.0,M10.5.0/3\n"), None);
        if let Ok(z) = std::fs::read("/usr/share/zoneinfo/Asia/Jakarta") {
            assert_eq!(tzif_offset(&z, 1_798_680_600), Some(25200));
        }
        if let Ok(z) = std::fs::read("/usr/share/zoneinfo/Europe/Berlin") {
            assert_eq!(tzif_offset(&z, 1_000_000_000), Some(7200));
        }
        assert_eq!(local(0).date_only().len(), 10);
    }
}
