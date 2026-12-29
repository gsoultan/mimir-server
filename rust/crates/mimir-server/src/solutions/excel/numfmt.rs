// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! A cell's value written the way its number format asks: excelize's
//! `format`, which decides what an Excel cell reads as. A value its format
//! isn't for, or whose format excelize doesn't carry out, is written as the
//! file holds it.

use mimir_data::gomath::pow;

use super::codes::{For, Kind, Part, Section, Token};
use super::dates;
use super::gostr::{format_f, format_g, is_numeric};
use super::languages::{language, Language};
use crate::solutions::cond::eq_fold;

/// What excelize numbers are exact to: longer ones are written digit by
/// digit.
const EXACT: usize = 15;
/// The longest number a General cell shows in full.
const GENERAL_DIGITS: usize = 11;
/// Codes that ask for the reader's own way of writing dates and times,
/// which is American here as in Go.
const SYSTEM_DATES: [&str; 5] = ["F800", "x-sysdate", "1010000", "F400", "x-systime"];

/// The value as the format's sections write it. Only a `number` (or a date
/// cell) is taken for one; anything else is text whatever it holds.
pub fn show(sections: &[Section], value: &str, date1904: bool, number: bool) -> String {
    let parsed = if number { is_numeric(value) } else { None };
    let below = sections.iter().any(|s| s.kind == For::Negative);
    let (kind, minus) = match parsed {
        None => (For::Text, false),
        Some((_, n)) if n >= 0.0 => (For::Positive, false),
        Some(_) if below => (For::Negative, false),
        Some(_) => (For::Positive, true),
    };
    let Some(section) = sections.iter().find(|s| s.kind == kind) else {
        return value.to_owned();
    };
    let mut showing = Showing {
        items: &section.items,
        value,
        digits: parsed.map_or(0, |p| p.0),
        number: parsed.map_or(0.0, |p| p.1),
        date1904,
        minus,
        language: None,
        currency: "",
        switch: "",
    };
    let shown = match kind {
        For::Text => Some(showing.text()),
        For::Negative => showing.negative(),
        _ => showing.positive(),
    };
    aligned(&section.items, shown.unwrap_or_else(|| value.to_owned()))
}

/// Puts the space an alignment mark at either end asks for.
fn aligned(items: &[Token], mut shown: String) -> String {
    let marked = |t: Option<&Token>| t.is_some_and(|t| t.kind == Kind::Alignment);
    if marked(items.first()) {
        shown.insert(0, ' ');
    }
    if marked(items.last()) {
        shown.push(' ');
    }
    shown
}

pub fn is_date(kind: Kind) -> bool {
    matches!(kind, Kind::DateTimes | Kind::ElapsedDateTimes)
}

fn is_number(kind: Kind) -> bool {
    matches!(
        kind,
        Kind::Denominator
            | Kind::DigitalPlaceHolder
            | Kind::Exponential
            | Kind::Fraction
            | Kind::HashPlaceHolder
            | Kind::Percent
            | Kind::ZeroPlaceHolder
    )
}

/// One value being written by one section of its format.
pub struct Showing<'a> {
    pub items: &'a [Token],
    value: &'a str,
    /// How many digits the value has when written out.
    digits: usize,
    pub number: f64,
    pub date1904: bool,
    /// Below zero, in a format with no section for that.
    minus: bool,
    pub language: Option<&'static Language>,
    pub currency: &'a str,
    pub switch: &'a str,
}

impl<'a> Showing<'a> {
    fn text(&self) -> String {
        let mut out = String::new();
        for t in self.items {
            match t.kind {
                Kind::Literal => out.push_str(&t.text),
                Kind::TextPlaceHolder | Kind::ZeroPlaceHolder => out.push_str(self.value),
                _ => {}
            }
        }
        out
    }

    /// The positive section; None when the value stays as it is.
    fn positive(&mut self) -> Option<String> {
        let mut number = false;
        for t in self.items {
            if t.kind == Kind::General {
                return (self.digits > GENERAL_DIGITS).then(|| format_g(self.number, 10));
            }
            number |= is_number(t.kind);
            if is_date(t.kind) {
                if number || self.number < 0.0 {
                    return None;
                }
                let thousandths = self.thousandths()?;
                return dates::show(self, thousandths);
            }
        }
        self.write_number()
    }

    /// Whether a date's format shows parts of a second; None when it has
    /// placeholders that no date fills.
    fn thousandths(&self) -> Option<bool> {
        let (mut dated, mut thousandths) = (false, false);
        for t in self.items {
            if is_date(t.kind) {
                if dated && thousandths {
                    return None;
                }
                dated = true;
            }
            if t.kind == Kind::ZeroPlaceHolder {
                thousandths = true;
            } else if is_number(t.kind) {
                return None;
            }
        }
        Some(thousandths)
    }

    fn negative(&mut self) -> Option<String> {
        let numbers = self.items.iter().all(|t| {
            let other = matches!(
                t.kind,
                Kind::None | Kind::Condition | Kind::Unknown | Kind::General
            );
            !other && !is_date(t.kind)
        });
        if numbers {
            self.write_number()
        } else {
            None
        }
    }

    /// Takes the currency and the language a piece in brackets names;
    /// false when it names what excelize doesn't know.
    pub fn bracketed(&mut self, token: &'a Token) -> bool {
        for part in &token.parts {
            match part {
                Part::Condition(_) => return false,
                Part::Language(code) => {
                    let system = SYSTEM_DATES.iter().any(|s| eq_fold(s, code));
                    let Some(l) = language(if system { "409" } else { code }) else {
                        return false;
                    };
                    self.language = Some(l);
                }
                Part::Currency(sign) => {
                    self.currency = sign;
                    return true;
                }
            }
        }
        true
    }

    /// Writes the digits in the script the format asks for.
    pub fn switched(&self, shown: String) -> Option<String> {
        let digits = match self.switch {
            "" => return Some(shown),
            "[DBNum1]" => "○一二三四五六七八九",
            "[DBNum2]" => "零壹贰叁肆伍陆柒捌玖",
            "[DBNum3]" => "０１２３４５６７８９",
            _ => return None,
        };
        let digits: Vec<char> = digits.chars().collect();
        let other = |c: char| {
            let at = c.to_digit(10).and_then(|d| usize::try_from(d).ok());
            at.and_then(|d| digits.get(d)).copied().unwrap_or(c)
        };
        Some(shown.chars().map(other).collect())
    }
}

/// What a number's placeholders ask for.
#[derive(Default)]
struct Plan {
    int_holders: usize,
    int_zeros: usize,
    frac_holders: usize,
    frac_zeros: usize,
    exponent_zeros: usize,
    percents: usize,
    /// How many times it is divided by a thousand, and from which piece
    /// the commas that say so stand.
    thousands: usize,
    thousands_at: usize,
    commas: bool,
    fraction: bool,
    point: bool,
    scientific: bool,
}

impl Plan {
    fn of(items: &[Token]) -> Plan {
        let digit = |t: &Token| matches!(t.kind, Kind::ZeroPlaceHolder | Kind::HashPlaceHolder);
        let last_digit = items.iter().rposition(digit);
        let mut plan = Plan::default();
        for (i, t) in items.iter().enumerate() {
            plan.take(i, t, last_digit.is_none_or(|last| i > last));
        }
        plan
    }

    fn take(&mut self, i: usize, t: &Token, after_digits: bool) {
        let len = t.text.len();
        match t.kind {
            Kind::HashPlaceHolder if self.point => self.frac_holders += len,
            Kind::HashPlaceHolder => self.int_holders += len,
            Kind::Exponential => self.scientific = true,
            Kind::ThousandsSeparator if after_digits => {
                if self.thousands == 0 {
                    self.thousands_at = i;
                }
                self.thousands += 1;
            }
            Kind::ThousandsSeparator => self.commas = true,
            Kind::Literal if t.text == "," && after_digits && self.thousands > 0 => {
                self.thousands += 1;
            }
            Kind::Percent => self.percents += len,
            Kind::DecimalPoint => self.point = true,
            Kind::Fraction => self.fraction = true,
            Kind::ZeroPlaceHolder => {
                self.int_holders = 0;
                match (self.point, self.scientific) {
                    (true, true) => self.exponent_zeros += len,
                    (true, false) => self.frac_zeros += len,
                    _ => self.int_zeros += len,
                }
            }
            _ => {}
        }
    }

    /// How many digits are written before and after the point.
    fn lengths(&self, number: f64) -> (usize, usize) {
        let plain = format_f(number.abs());
        let (int, frac) = plain.split_once('.').unwrap_or((&plain, ""));
        let int = int
            .len()
            .max(self.int_zeros + self.int_holders.min(int.len()));
        let most = self.frac_holders + self.frac_zeros;
        (int, frac.len().min(most).max(self.frac_zeros))
    }
}

fn float(n: usize) -> f64 {
    u32::try_from(n).map_or(f64::INFINITY, f64::from)
}

impl<'a> Showing<'a> {
    fn write_number(&mut self) -> Option<String> {
        let plan = Plan::of(self.items);
        let switch = |t: &&Token| t.kind == Kind::SwitchArgument;
        self.switch = self.items.iter().rfind(switch).map_or("", |t| &t.text);
        let exact = self.number;
        if plan.thousands > 0 {
            self.number /= pow(1000.0, float(plan.thousands));
        }
        let (int, frac) = plan.lengths(self.number);
        if int + frac > EXACT && !plan.scientific && self.digits > EXACT {
            return self.place(&plan, &long_number(&plan, exact, frac));
        }
        let mut n = self.number;
        if plan.percents > 0 {
            n *= pow(100.0, float(plan.percents));
        }
        if plan.fraction {
            n = n.abs().floor();
        }
        let mut digits = if !plan.scientific {
            let ratio = pow(10.0, float(frac));
            let n = (n * ratio).round() / ratio;
            padded(n.abs(), int + frac + usize::from(frac > 0), frac)
        } else if plan.exponent_zeros == 2 {
            scientific(n.abs(), frac)
        } else {
            return None;
        };
        digits.extend(std::iter::repeat_n('%', plan.percents));
        if plan.commas {
            digits = with_commas(&digits);
        }
        self.place(&plan, &digits)
    }

    /// excelize's `printNumberLiteral`: the digits put where the
    /// placeholders stand, among the format's own text.
    fn place(&mut self, plan: &Plan, digits: &str) -> Option<String> {
        let items: &'a [Token] = self.items;
        let numerator = numerator(items);
        let counts = |(i, t): (usize, &Token)| match t.kind {
            Kind::HashPlaceHolder | Kind::ZeroPlaceHolder => t.text.len(),
            Kind::DigitalPlaceHolder if numerator.is_none_or(|n| i + 1 < n) => t.text.len(),
            _ => 0,
        };
        let mut places = Places {
            digits: digits.as_bytes(),
            room: items.iter().enumerate().map(counts).sum(),
            done: 0,
        };
        let mut out = String::new();
        if self.minus {
            out.push('-');
        }
        // The numerator's width, and what is to be written as a fraction
        // once its slash is passed.
        let (mut width, mut part) = (0, None);
        for (i, t) in items.iter().enumerate() {
            let len = t.text.len();
            match t.kind {
                Kind::CurrencyLanguage => {
                    self.bracketed(t);
                    out.push_str(self.currency);
                }
                Kind::Literal => {
                    let scales = plan.thousands > 0 && i >= plan.thousands_at && t.text == ",";
                    if !scales {
                        out.push_str(&t.text);
                    }
                }
                Kind::DigitalPlaceHolder if numerator.is_some_and(|n| i >= n) => {
                    if part.is_none() {
                        width = len;
                    }
                }
                Kind::HashPlaceHolder | Kind::ZeroPlaceHolder => places.fill(len, false, &mut out),
                Kind::DigitalPlaceHolder => places.fill(len, true, &mut out),
                Kind::Fraction => part = Some(self.number.fract().abs()),
                _ => {}
            }
            if let Some(part) = part {
                fraction(part, t, width, &mut out)?;
            }
        }
        self.switched(out)
    }
}

/// Which piece a fraction's numerator is; None without a fraction.
fn numerator(items: &[Token]) -> Option<usize> {
    let slash = items.iter().rposition(|t| t.kind == Kind::Fraction)?;
    let above = |t: &Token| matches!(t.kind, Kind::HashPlaceHolder | Kind::DigitalPlaceHolder);
    items.get(..slash)?.iter().rposition(above)
}

/// A number's digits being put where its placeholders stand.
struct Places<'a> {
    digits: &'a [u8],
    /// How many digits the placeholders have room for.
    room: usize,
    done: usize,
}

impl Places<'_> {
    /// Writes the digits of a piece of `len` placeholders. The first piece
    /// takes those there is no room for; where there are too few, `spaced`
    /// placeholders leave a space.
    fn fill(&mut self, len: usize, spaced: bool, out: &mut String) {
        let over = self.digits.len().saturating_sub(self.room);
        let missing = self.room.saturating_sub(self.digits.len());
        let len = if self.done == 0 { len + over } else { len };
        for i in self.done..self.done + len {
            match i.checked_sub(missing).and_then(|i| self.digits.get(i)) {
                Some(d) => out.push(char::from(*d)),
                None if spaced => out.push(' '),
                None => {}
            }
        }
        self.done += len;
    }
}

/// The digits of a number too long to be exact, as they stand.
fn long_number(plan: &Plan, number: f64, frac: usize) -> String {
    let percent = plan.percents > 0;
    let number = if percent { number * 100.0 } else { number };
    let mut out = format_f(number).trim_start_matches('-').to_owned();
    if plan.commas {
        out = with_commas(&out);
    }
    if frac > 0 {
        let have = out.split_once('.').map_or(0, |(_, f)| f.len());
        if have == 0 {
            out.push('.');
        }
        out.extend(std::iter::repeat_n('0', frac.saturating_sub(have)));
        out.truncate(out.len() - have.saturating_sub(frac));
    }
    if percent {
        out.push('%');
    }
    out
}

/// excelize's `printCommaSep`, which counts what follows the digits too.
fn with_commas(number: &str) -> String {
    let (int, frac) = number.split_once('.').unwrap_or((number, ""));
    let mut out = String::with_capacity(number.len() * 4 / 3 + 1);
    for (i, c) in int.char_indices() {
        if i > 0 && (int.len() - i) % 3 == 0 {
            out.push(',');
        }
        out.push(c);
    }
    if int.len() < number.len() {
        out.push('.');
        out.push_str(frac);
    }
    out
}

/// Go's `%0{width}.{frac}f` of a number that isn't negative.
fn padded(n: f64, width: usize, frac: usize) -> String {
    if n.is_finite() {
        format!("{n:0width$.frac$}")
    } else {
        format!("{:>width$}", format_f(n))
    }
}

/// Go's `%.{frac}E` of a number that isn't negative.
fn scientific(n: f64, frac: usize) -> String {
    if !n.is_finite() {
        return format_f(n);
    }
    let shown = format!("{n:.frac$e}");
    let (digits, exponent) = shown.split_once('e').unwrap_or((&shown, "0"));
    let (sign, exponent) = match exponent.strip_prefix('-') {
        Some(e) => ('-', e),
        None => ('+', exponent),
    };
    format!("{digits}E{sign}{exponent:0>2}")
}

/// Writes the fraction of a number at the piece after its slash; `width` is
/// how many places the numerator has. None for what isn't a fraction.
fn fraction(part: f64, t: &Token, width: usize, out: &mut String) -> Option<()> {
    let whole = |n: f64| Some(n).filter(|n| n.abs() < 9e18).map(|n| n.round());
    match t.kind {
        Kind::DigitalPlaceHolder => {
            let (over, under) = nearest(part, t.text.len())?;
            if over == 0 {
                out.extend(std::iter::repeat_n(' ', width + t.text.len() + 1));
            } else {
                let under_width = t.text.len();
                out.push_str(&format!("{over:>width$}/{under:<under_width$}"));
            }
        }
        Kind::Denominator => {
            let under: f64 = t.text.parse().ok()?;
            out.push_str(&format!("{}/{}", whole(part * under)?, whole(under)?));
        }
        _ => {}
    }
    Some(())
}

/// excelize's `floatToFracUseContinuedFraction`: the nearest fraction whose
/// denominator has at most `places` digits; (0, 0) when they don't fit.
fn nearest(number: f64, places: usize) -> Option<(i64, i64)> {
    if !number.is_finite() {
        return None;
    }
    let limit = u32::try_from(places)
        .ok()
        .and_then(|p| 10i64.checked_pow(p));
    let Some(limit) = limit else {
        return Some((0, 0));
    };
    let (mut last, mut before) = ((1i64, 0i64), (0i64, 1i64));
    let mut best = (0, 0);
    let mut rest = number;
    // The denominators grow at least as fast as Fibonacci's numbers.
    for _ in 0..100 {
        #[allow(clippy::cast_possible_truncation)]
        let whole = rest.floor() as i64;
        let next = |l: i64, b: i64| whole.wrapping_mul(l).wrapping_add(b);
        let now = (next(last.0, before.0), next(last.1, before.1));
        (before, last) = (last, now);
        if now.1 >= limit {
            return Some(best);
        }
        let part = rest - rest.floor();
        if part.abs() < 1e-12 {
            return Some(now);
        }
        best = now;
        rest = 1.0 / part;
    }
    Some(best)
}
