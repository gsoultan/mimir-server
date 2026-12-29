// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! Excel's dates: days since the end of 1899 (or since 1904), and how
//! excelize writes one with a number format. Its habits are kept, such as
//! the 29th of February 1900 that Excel has and the calendar doesn't.

use mimir_data::gotime::{self, from_unix, GoTime, Tok};

use super::codes::{has_letter, is_half_day, Kind, Token};
use super::gostr::format_g;
use super::languages::{Language, ENGLISH};
use super::numfmt::{is_date, Showing};

const DAY: i64 = 86_400;
const SECOND: i64 = 1_000_000_000;
/// 30 December 1899 and 1 January 1904, in days from 1970.
const FROM_1900: i64 = -25_569;
const FROM_1904: i64 = -24_107;
/// The most days that are read as a date; later ones stay numbers.
const LAST_DAY: f64 = 1e14;
/// The longest time between two moments in Go, in seconds.
const LONGEST: i64 = i64::MAX / SECOND;

/// A number of nanoseconds, or of days, without its fraction.
#[allow(clippy::cast_possible_truncation)]
fn whole(n: f64) -> i64 {
    n as i64
}

/// excelize's `timeFromExcelTime`; None for a number no date has.
pub fn moment(number: f64, date1904: bool) -> Option<GoTime> {
    if !number.is_finite() || number.abs() > LAST_DAY {
        return None;
    }
    let first = if date1904 { FROM_1904 } else { FROM_1900 };
    let days = whole(number);
    if days <= 61 {
        return Some(early_moment(number, first));
    }
    let part = number - number.trunc() + 1e-9;
    let nanos = whole(86_400e9 * part);
    let secs = (first + days) * DAY + nanos.div_euclid(SECOND);
    // Rounded to the second, except that one just past the half isn't.
    let up = nanos.rem_euclid(SECOND) / 1_000_000 > 500;
    Some(from_unix(secs + i64::from(up), 0))
}

/// Up to the start of March 1900 the parts of a second are kept, to the
/// microsecond.
fn early_moment(number: f64, first: i64) -> GoTime {
    // excelize goes by the modified Julian day, and so rounds as it does.
    const JULIAN: f64 = 40_587.0;
    let first = f64::from(i32::try_from(first).unwrap_or(0));
    let day = number + (JULIAN + first);
    let mut days = whole(day);
    let mut part = day.fract() + 0.5;
    if part >= 0.5 {
        part -= 0.5;
    } else {
        days -= 1;
        part += 0.5;
    }
    let micros = whole(86_400e9 * part + 500.0) / 1000;
    let secs = (days - whole(JULIAN)) * DAY + micros.div_euclid(1_000_000);
    let nanos = u32::try_from(micros.rem_euclid(1_000_000) * 1000).unwrap_or(0);
    from_unix(secs, nanos)
}

/// The value of a date cell (`t="d"`), which holds a moment in words, as
/// the number Excel would keep; None when it doesn't read as one.
pub fn number_of(cell: &str) -> Option<String> {
    use Tok::{Frac9, Hour, Lit, LongYear, ZeroDay, ZeroMinute, ZeroMonth, ZeroSecond};
    const PLAIN: [Tok; 7] = [
        LongYear,
        ZeroMonth,
        ZeroDay,
        Lit("T"),
        Hour,
        ZeroMinute,
        ZeroSecond,
    ];
    let cell = cell.replace(',', ".");
    let dashed = cell.contains('-');
    let mut layout = Vec::with_capacity(12);
    if dashed {
        let between = if cell.ends_with('Z') { "T" } else { " " };
        for (tok, after) in [
            (LongYear, "-"),
            (ZeroMonth, "-"),
            (ZeroDay, between),
            (Hour, ":"),
            (ZeroMinute, ":"),
            (ZeroSecond, "Z"),
        ] {
            layout.extend([tok, Lit(after)]);
        }
    } else {
        layout.extend(PLAIN);
        layout.push(if cell.ends_with('Z') { Lit("Z") } else { Frac9 });
    }
    let t = gotime::parse(&layout, &cell)?;
    Some(format_g(to_excel(t), 15))
}

/// excelize's `timeToExcelTime`, in the dates that start in 1900.
fn to_excel(t: GoTime) -> f64 {
    // The first day is 31 December 1899, and a day is added after the
    // February that Excel gives 29 days.
    let since = t.unix() - (FROM_1900 + 1) * DAY;
    if since < 0 {
        return 0.0;
    }
    let float = |n: i64| u32::try_from(n).map_or(0.0, f64::from);
    let nanos = float(since % DAY) * 1e9 + f64::from(t.nsec);
    let days = float(since / DAY) + nanos / 86_400e9;
    let leap = t.unix() >= (FROM_1900 + 61) * DAY;
    if leap {
        days + 1.0
    } else {
        days
    }
}

/// excelize's `dateTimeHandler`; None when the value stays as it is.
pub fn show<'a>(showing: &mut Showing<'a>, thousandths: bool) -> Option<String> {
    let mut t = moment(showing.number, showing.date1904)?;
    if !thousandths && t.nsec >= 500_000_000 {
        t = from_unix(t.unix() + 1, t.nsec);
    }
    let items: &'a [Token] = showing.items;
    let mut date = Date {
        showing,
        t,
        half: "",
        first_year: false,
        out: String::new(),
    };
    for (i, token) in items.iter().enumerate() {
        match token.kind {
            Kind::CurrencyLanguage => {
                if !date.showing.bracketed(token) {
                    return None;
                }
                date.out.push_str(date.showing.currency);
            }
            Kind::DateTimes => date.part(i, &token.text),
            Kind::ElapsedDateTimes => date.elapsed(&token.text),
            Kind::Literal => date.out.push_str(&token.text),
            Kind::DecimalPoint => date.out.push('.'),
            Kind::SwitchArgument => date.showing.switch = &token.text,
            Kind::ZeroPlaceHolder => {
                let millis = format!("{:03}", date.t.nsec / 1_000_000);
                let len = token.text.len().min(3);
                date.out.push_str(millis.get(..len).unwrap_or(&millis));
            }
            _ => {}
        }
    }
    let Date { showing, out, .. } = date;
    showing.switched(out)
}

/// A date being written.
struct Date<'s, 'a> {
    showing: &'s mut Showing<'a>,
    t: GoTime,
    /// The word for the half of the day, once one is chosen.
    half: &'a str,
    /// Whether an era's first year is written as a word.
    first_year: bool,
    out: String,
}

/// The eras of Japan excelize knows: when each began, its sign and name.
const ERAS: [((i64, u32, u32), char, &str); 5] = [
    ((1868, 8, 8), 'M', "明治"),
    ((1912, 6, 30), 'T', "大正"),
    ((1926, 11, 25), 'S', "昭和"),
    ((1989, 1, 8), 'H', "平成"),
    ((2019, 4, 1), 'R', "令和"),
];
/// The first year of the Republic of China's calendar.
const REPUBLIC: i64 = 1912;
/// "First", for the first year of an era.
const FIRST: char = '元';

impl<'a> Date<'_, 'a> {
    fn number(&self) -> f64 {
        self.showing.number
    }

    fn language(&self) -> &'static Language {
        self.showing.language.unwrap_or(ENGLISH)
    }

    fn write(&mut self, n: impl std::fmt::Display) {
        self.out.push_str(&n.to_string());
    }

    /// The number, with a zero before it when two letters ask for it.
    fn write_two(&mut self, n: u32, letters: usize) {
        match letters {
            1 => self.write(n),
            _ => self.write(format_args!("{n:02}")),
        }
    }

    /// The moment `days` later than the number says, as excelize steps
    /// over the start of 1900.
    fn later(&self, days: f64) -> GoTime {
        moment(self.number() + days, self.showing.date1904).unwrap_or(self.t)
    }

    /// The words for before and after noon: the language's, or the ones the
    /// format has.
    fn halves(&self, text: &'a str) -> (&'a str, &'a str) {
        let words = self.showing.language.map_or(text, |l| l.am_pm);
        words.split_once('/').unwrap_or((words, words))
    }

    fn part(&mut self, i: usize, text: &'a str) {
        if is_half_day(text) {
            self.half_day(i, text);
            return;
        }
        if has_letter(text, 'M') && self.month(i, text.len()) {
            return;
        }
        self.year(text);
        self.day(text);
        if has_letter(text, 'H') {
            self.hour(i, text.len());
        }
        if has_letter(text, 'M') {
            self.write_two(self.t.min, text.len());
        }
        if has_letter(text, 'S') {
            self.write_two(self.t.sec, text.len());
        }
    }

    fn half_day(&mut self, i: usize, text: &'a str) {
        if self.half.is_empty() {
            let (before, after) = self.halves(text);
            let late = self.hour_follows(i) && self.t_1900().hour >= 12;
            self.half = if late { after } else { before };
        }
        self.out.push_str(self.half);
    }

    /// The time of day as excelize takes it when it looks ahead.
    fn t_1900(&self) -> GoTime {
        moment(self.number(), false).unwrap_or(self.t)
    }

    /// Writes the month; false when the letters are for minutes.
    fn month(&mut self, i: usize, letters: usize) -> bool {
        if letters <= 2 {
            if !self.is_month(i) {
                return false;
            }
            let m = match self.number() {
                n if n < 2.0 => 1,
                n if (60.0..61.0).contains(&n) => 2,
                _ => self.t.month,
            };
            self.write_two(m, letters);
            return true;
        }
        let t = match self.number() {
            n if n < 1.0 => self.later(2.0),
            n if n < 60.0 => self.later(1.0),
            _ => self.t,
        };
        self.out.push_str(self.language().month(t.month, letters));
        true
    }

    fn year(&mut self, text: &str) {
        let year = if self.number() < 2.0 {
            1900
        } else {
            self.t.year
        };
        let language = self.language();
        if has_letter(text, 'Y') {
            let year = year.to_string();
            let from = if text.len() <= 2 { 2 } else { 0 };
            self.out.push_str(year.get(from..).unwrap_or(&year));
        } else if language.is("zh-TW") {
            self.republic_year(text, year);
        } else if language.is("ja-JP") {
            self.era_year(text);
        } else if has_letter(text, 'E') {
            self.write(year);
        }
    }

    fn republic_year(&mut self, text: &str, year: i64) {
        let year = year - REPUBLIC + 1;
        if has_letter(text, 'G') {
            if year == 1 {
                self.first_year = self.language().gannen;
            }
            self.out.push_str(match text.len() {
                1 | 2 => "民國",
                _ => "中華民國",
            });
            if year < 0 {
                self.out.push('前');
            }
        }
        if has_letter(text, 'E') {
            if year == 1 && self.first_year {
                self.out.push(FIRST);
            } else if text.len() == 1 && !self.first_year {
                self.write(if year < 0 {
                    REPUBLIC - self.t.year
                } else {
                    year
                });
            }
        }
    }

    fn era_year(&mut self, text: &str) {
        let past = |(y, m, d): (i64, u32, u32)| {
            let start = gotime::days_from_civil(y, m, d) * DAY;
            (self.t.unix(), self.t.nsec) > (start, 0)
        };
        // excelize looks at every era but the first.
        let later = ERAS.iter().skip(1).rev();
        let era = later.into_iter().find(|(start, _, _)| past(*start));
        let year = era.map(|((y, _, _), _, _)| self.t.year - y + 1);
        if has_letter(text, 'G') {
            let Some((_, sign, name)) = era else {
                return;
            };
            self.first_year = self.language().gannen && text.len() > 1;
            match text.len() {
                1 => self.out.push(*sign),
                2 => self.out.extend(name.chars().take(1)),
                _ => self.out.push_str(name),
            }
        }
        if has_letter(text, 'E') {
            match (year, text.len()) {
                (None, _) => self.write(self.t.year),
                (Some(1), _) if self.first_year => self.out.push(FIRST),
                (Some(y), 1) if !self.first_year => self.write(y),
                (Some(y), 2) => self.write(format_args!("{y:02}")),
                _ => {}
            }
        }
    }

    fn day(&mut self, text: &str) {
        let weekday = |short| self.language().weekday(self.t.weekday(), short);
        let letters = text.len();
        if has_letter(text, 'A') {
            if letters > 2 {
                self.out.push_str(weekday(letters == 3));
            }
            return;
        }
        if !has_letter(text, 'D') {
            return;
        }
        if letters > 2 {
            self.out.push_str(weekday(letters == 3));
            return;
        }
        let day = match self.number() {
            n if n < 1.0 => 0,
            n if n < 60.0 => self.later(1.0).day,
            n if n < 61.0 => 29,
            _ => self.t.day,
        };
        self.write_two(day, letters);
    }

    fn hour(&mut self, i: usize, letters: usize) {
        let mut h = self.t.hour;
        if let Some((before, after)) = self.half_follows(i) {
            self.half = if h >= 12 { after } else { before };
            if h > 12 {
                h -= 12;
            }
        }
        if !self.half.is_empty() {
            if h > 12 && !self.hour_follows(i) {
                h -= 12;
            }
            if h == 0 {
                h = 12;
            }
        }
        self.write_two(h, letters);
    }

    /// The whole hours, minutes or seconds since the end of 1899.
    fn elapsed(&mut self, text: &str) {
        let secs = (self.t.unix() - FROM_1900 * DAY).min(LONGEST);
        for (letter, unit) in [('H', 3600), ('M', 60), ('S', 1)] {
            if has_letter(text, letter) {
                self.write(secs.div_euclid(unit));
                return;
            }
        }
    }

    /// The dates' pieces after piece `i`.
    fn after(&self, i: usize) -> impl Iterator<Item = &'a str> {
        let items: &'a [Token] = self.showing.items;
        let dates = items.iter().skip(i + 1);
        dates
            .filter(|t| t.kind == Kind::DateTimes)
            .map(|t| t.text.as_str())
    }

    fn hour_follows(&self, i: usize) -> bool {
        self.after(i).any(|t| has_letter(t, 'H'))
    }

    /// The words for the halves of the day when the format asks for one
    /// before it asks for another hour.
    fn half_follows(&self, i: usize) -> Option<(&'a str, &'a str)> {
        let next = self
            .after(i)
            .find(|t| has_letter(t, 'H') || is_half_day(t))?;
        is_half_day(next).then(|| self.halves(next))
    }

    /// Whether one or two letters of `m` are a month: they are minutes after
    /// hours or seconds, and before seconds.
    fn is_month(&self, i: usize) -> bool {
        let before = self.showing.items.iter().take(i).rfind(|t| is_date(t.kind));
        let timed = before.is_some_and(|t| {
            t.kind == Kind::ElapsedDateTimes || has_letter(&t.text, 'H') || has_letter(&t.text, 'S')
        });
        let seconds = self.after(i).next().is_some_and(|t| has_letter(t, 'S'));
        !timed && !seconds
    }
}
