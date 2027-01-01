// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! What a solution's conditions are checked against when it is planned, and
//! how cells read as numbers, dates and yes or no. A plan makes conditions
//! ready once, with the place of each column they look at, and then tests them
//! for every row.

use std::sync::LazyLock;

use regex::Regex;

use super::calc::{At, Calc, Env, ListCalc, Over};
use crate::datasets::gotime::{self, parse, Tok, Tok::*};
use crate::plain::go_parse_float;
use crate::text::go_quote;

pub fn is_letter(c: char) -> bool {
    static L: LazyLock<Option<Regex>> = LazyLock::new(|| Regex::new(r"^\p{L}$").ok());
    if c.is_ascii() {
        return c.is_ascii_alphabetic();
    }
    let mut buf = [0u8; 4];
    L.as_ref()
        .is_some_and(|r| r.is_match(c.encode_utf8(&mut buf)))
}

pub fn is_digit(c: char) -> bool {
    static ND: LazyLock<Option<Regex>> = LazyLock::new(|| Regex::new(r"^\p{Nd}$").ok());
    if c.is_ascii() {
        return c.is_ascii_digit();
    }
    let mut buf = [0u8; 4];
    ND.as_ref()
        .is_some_and(|r| r.is_match(c.encode_utf8(&mut buf)))
}

/// Go's `unicode.ToLower` of one character: the simple mapping.
fn lower_char(c: char) -> char {
    if c == '\u{130}' {
        return 'i';
    }
    let mut l = c.to_lowercase();
    match (l.next(), l.next()) {
        (Some(x), None) => x,
        _ => c,
    }
}

pub fn go_lower(s: &str) -> String {
    s.chars().map(lower_char).collect()
}

fn upper_char(c: char) -> char {
    let mut u = c.to_uppercase();
    match (u.next(), u.next()) {
        (Some(x), None) => x,
        _ => c,
    }
}

/// Equal under simple case folding.
pub fn eq_fold(a: &str, b: &str) -> bool {
    let (mut x, mut y) = (a.chars(), b.chars());
    loop {
        match (x.next(), y.next()) {
            (None, None) => return true,
            (Some(c), Some(d)) => {
                if c != d && lower_char(c) != lower_char(d) && upper_char(c) != upper_char(d) {
                    return false;
                }
            }
            _ => return false,
        }
    }
}

/// `s` in one case: texts that are [`eq_fold`] come out the same, though not
/// all that come out the same are.
pub fn one_case(s: &str) -> String {
    s.chars().map(|c| lower_char(upper_char(c))).collect()
}

/// Whether known has col, case aside.
pub fn has_column(known: &[String], col: &str) -> bool {
    known.iter().any(|k| eq_fold(k, col))
}

fn is_norm_word(s: &str) -> bool {
    let mut space = true;
    for c in s.bytes() {
        match c {
            c if c >= 0x80 || c.is_ascii_uppercase() => return false,
            b'\t' | b'\n' | 0x0b | 0x0c | b'\r' => return false,
            b' ' => {
                if space {
                    return false;
                }
                space = true;
            }
            _ => space = false,
        }
    }
    !space || s.is_empty()
}

/// Lower case, single spaces between words.
pub fn norm_word(s: &str) -> String {
    if is_norm_word(s) {
        return s.to_owned();
    }
    go_lower(&s.split_whitespace().collect::<Vec<_>>().join(" "))
}

/// Values split on commas, semicolons or |.
pub fn split_words(s: &str) -> Vec<String> {
    s.split([',', ';', '|'])
        .filter(|w| !w.is_empty())
        .map(norm_word)
        .filter(|w| !w.is_empty())
        .collect()
}

/// A yes or no cell.
pub fn truth(s: &str) -> Option<bool> {
    match norm_word(s).as_str() {
        "yes" | "y" | "true" | "1" | "ya" | "benar" => Some(true),
        "no" | "n" | "false" | "0" | "tidak" | "salah" => Some(false),
        _ => None,
    }
}

fn number_word(w: &str) -> Option<f64> {
    Some(match w {
        "k" | "thousand" | "ribu" | "rb" => 1e3,
        "mn" | "million" | "juta" | "jt" | "m" => 1e6,
        "b" | "bn" | "billion" | "miliar" | "milyar" => 1e9,
        "t" | "trillion" | "triliun" => 1e12,
        _ => return None,
    })
}

/// A number as people write it, 1,000,000 or 1.000.000, 30% (0.3), 1.5
/// million, 2 juta, 1B.
pub fn parse_number(s: &str) -> Option<f64> {
    let s = s.trim();
    if s.is_empty() {
        return None;
    }
    if let Some(v) = go_parse_float(s) {
        return Some(v);
    }
    let (mut s, div) = match s.strip_suffix('%') {
        Some(t) => (t.trim(), 100.0),
        None => (s, 1.0),
    };
    let mut mul = 1.0;
    let b = s.as_bytes();
    let mut end = b.len();
    while end > 0 && (b[end - 1].is_ascii_alphabetic() || b[end - 1] == b'.') {
        end -= 1;
    }
    let w = s[end..].trim().to_ascii_lowercase();
    if !w.is_empty() {
        mul = number_word(&w)?;
        s = s[..end].trim();
    }
    let mut t = s.replace([' ', '_'], "");
    let dots = t.matches('.').count();
    let commas = t.matches(',').count();
    if dots > 0 && commas > 0 {
        if t.rfind(',') > t.rfind('.') {
            t = t.replace('.', "").replacen(',', ".", 1);
        } else {
            t = t.replace(',', "");
        }
    } else if commas > 1 || (commas == 1 && t.len() - t.find(',').unwrap_or(0) == 4) {
        t = t.replace(',', "");
    } else if commas == 1 {
        t = t.replacen(',', ".", 1);
    } else if dots > 1 {
        t = t.replace('.', "");
    }
    let v = go_parse_float(&t)?;
    let out = v * mul / div;
    Some(out)
}

/// The layouts Go's `parseDate` tries, in its order: "2006-01-02",
/// RFC 3339, "2006-01-02T15:04:05", "2006-01-02 15:04:05",
/// "2006-01-02 15:04" and "2006/01/02".
const DATE_LAYOUTS: [&[Tok]; 6] = [
    &[LongYear, Lit("-"), ZeroMonth, Lit("-"), ZeroDay],
    gotime::RFC3339,
    &[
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
    ],
    &[
        LongYear,
        Lit("-"),
        ZeroMonth,
        Lit("-"),
        ZeroDay,
        Lit(" "),
        Hour,
        Lit(":"),
        ZeroMinute,
        Lit(":"),
        ZeroSecond,
    ],
    &[
        LongYear,
        Lit("-"),
        ZeroMonth,
        Lit("-"),
        ZeroDay,
        Lit(" "),
        Hour,
        Lit(":"),
        ZeroMinute,
    ],
    &[LongYear, Lit("/"), ZeroMonth, Lit("/"), ZeroDay],
];

/// A date as days since 1970-01-01.
pub fn parse_date(s: &str) -> Option<f64> {
    let s = s.trim();
    if s.len() < 8 || !s.as_bytes()[0].is_ascii_digit() {
        return None;
    }
    for l in DATE_LAYOUTS {
        if let Some(t) = parse(l, s) {
            #[allow(clippy::cast_precision_loss)]
            return Some(gotime::days_from_civil(t.year, t.month, t.day) as f64);
        }
    }
    None
}

/// What a condition's value must be.
#[derive(Clone, Copy, PartialEq)]
enum Needs {
    None,
    Number,
    Date,
    Days,
    Percent,
    Words,
    Weekdays,
    Months,
}

/// What each comparison needs, and whether it compares with the whole list.
fn cond_op(op: &str) -> Option<(Needs, bool)> {
    use Needs::*;
    Some(match op {
        "over" | "at_least" | "under" | "at_most" | "between" => (Number, false),
        "equal" | "not" => (None, false),
        "one_of" | "not_one_of" | "contains" | "not_contains" | "starts" | "ends" => (Words, false),
        "empty" | "not_empty" | "yes" | "no" => (None, false),
        "before" | "after" => (Date, false),
        "days_ago_over" | "within_last" | "within_next" => (Days, false),
        "weekday" => (Weekdays, false),
        "month" => (Months, false),
        "changed_over" => (Percent, false),
        "top" | "bottom" => (Percent, true),
        "above_avg" | "below_avg" => (None, true),
        _ => return Option::None,
    })
}

const COND_OP_NAMES: &str = "over, at_least, under, at_most, between, equal, not, one_of, not_one_of, contains, not_contains, starts, ends, empty, not_empty, yes, no, before, after, days_ago_over, within_last, within_next, weekday, month, changed_over, top, bottom, above_avg or below_avg";

/// A condition as saved.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Condition {
    pub column: String,
    pub op: String,
    pub value: String,
    pub value2: String,
    pub value_column: String,
}

/// How a condition word reads to people.
fn op_words(op: &str) -> String {
    match op {
        "days_ago_over" => "more than … days ago".into(),
        "within_last" => "within the last … days".into(),
        "within_next" => "within the next … days".into(),
        "changed_over" => "changed by more than".into(),
        _ => op.replace('_', " "),
    }
}

/// A word or number a cell is compared with, made ready once.
#[derive(Clone, Debug)]
struct Word {
    word: String,
    num: Option<f64>,
}

impl Word {
    fn of(s: &str) -> Word {
        Word {
            word: norm_word(s),
            num: parse_number(s),
        }
    }

    /// As numbers when both are, else as words.
    fn is(&self, cell: &str) -> bool {
        match (self.num, parse_number(cell)) {
            (Some(x), Some(y)) => x == y,
            _ => self.word == norm_word(cell),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Order {
    Over,
    AtLeast,
    Under,
    AtMost,
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Part {
    Contains,
    Lacks,
    Starts,
    Ends,
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Ago {
    Over,
    Last,
    Next,
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Rank {
    Top,
    Bottom,
    Above,
    Below,
}

/// What a condition tests.
#[derive(Clone, Debug)]
enum Test {
    Empty(bool),
    Truth(bool),
    Order(Order, f64),
    Between(f64, f64),
    Equal(bool, Word),
    OneOf(bool, Vec<Word>),
    Part(Part, String),
    /// Before or after a date; today when it is none.
    Before(bool, Option<f64>),
    Ago(Ago, f64),
    Weekday(Vec<i64>),
    Month(Vec<i64>),
    Changed(f64),
    /// Against the whole list, by its place among the step's lists.
    Rank(Rank, f64, usize),
}

/// One condition, ready to test.
#[derive(Clone, Debug)]
struct Cond {
    col: At,
    /// The column the value is in, when it's another column.
    with: Option<At>,
    test: Test,
}

/// The condition made ready, or why it can't be. What it compares over the
/// whole list is added to `lists`.
fn new_cond(c: &Condition, known: &[String], lists: &mut Vec<ListCalc>) -> Result<Cond, String> {
    let col = c.column.trim();
    let op = go_lower(c.op.trim());
    let with = c.value_column.trim();
    let spec = cond_op(&op);
    if col.is_empty() {
        return Err("each condition needs a column to look at".into());
    }
    if !has_column(known, col) {
        return Err(format!("there's no column called {col}"));
    }
    let Some((needs, list)) = spec else {
        return Err(format!(
            "a condition compares with {COND_OP_NAMES}, not {}",
            go_quote(&c.op)
        ));
    };
    if !with.is_empty() {
        if !has_column(known, with) {
            return Err(format!("there's no column called {with}"));
        }
        if list && op != "above_avg" && op != "below_avg" {
            return Err(format!(
                "{op} compares with the whole list, not with another column"
            ));
        }
    }
    let val = c.value.trim();
    let need_value = || {
        if val.is_empty() && with.is_empty() {
            Err(format!("{col} {} needs a value", op_words(&op)))
        } else {
            Ok(())
        }
    };
    let order = |v: f64| match op.as_str() {
        "over" => Test::Order(Order::Over, v),
        "at_least" => Test::Order(Order::AtLeast, v),
        "under" => Test::Order(Order::Under, v),
        _ => Test::Order(Order::AtMost, v),
    };
    let test = match needs {
        Needs::Number if !with.is_empty() && op != "between" => order(0.0),
        Needs::Number => {
            need_value()?;
            let Some(v) = parse_number(val) else {
                return Err(format!("{} isn't a number", go_quote(val)));
            };
            if op == "between" {
                let Some(v2) = parse_number(&c.value2) else {
                    return Err("between needs two numbers, such as 10 and 20".into());
                };
                Test::Between(v.min(v2), v.max(v2))
            } else {
                order(v)
            }
        }
        Needs::Date => {
            let mut when = None;
            if with.is_empty() {
                need_value()?;
                if norm_word(val) != "today" {
                    when = parse_date(val);
                    if when.is_none() {
                        return Err(format!(
                            "{} isn't a date: write it as 2026-12-31, or today",
                            go_quote(val)
                        ));
                    }
                }
            }
            Test::Before(op == "before", when)
        }
        Needs::Days | Needs::Percent => {
            if !with.is_empty() && op != "changed_over" {
                return Err(format!(
                    "{} needs a number, not another column",
                    op_words(&op)
                ));
            }
            let Some(mut v) = parse_number(val).filter(|v| *v >= 0.0) else {
                return Err(format!("{} needs a number, such as 30", op_words(&op)));
            };
            if needs == Needs::Percent && !val.ends_with('%') && v > 1.0 {
                v /= 100.0; // "10" means 10%
            }
            if op == "changed_over" && with.is_empty() {
                return Err("changed by more than needs the column to compare with".into());
            }
            let mut rank = |r: Rank| {
                lists.push(ListCalc {
                    over: Over::Rank,
                    of: Calc::Col(At::of(col, known)),
                    group: None,
                });
                Test::Rank(r, v, lists.len() - 1)
            };
            match op.as_str() {
                "days_ago_over" => Test::Ago(Ago::Over, v),
                "within_last" => Test::Ago(Ago::Last, v),
                "within_next" => Test::Ago(Ago::Next, v),
                "top" => rank(Rank::Top),
                "bottom" => rank(Rank::Bottom),
                _ => Test::Changed(v),
            }
        }
        Needs::Words => {
            if with.is_empty() {
                need_value()?;
            }
            let part = |p| Test::Part(p, norm_word(val));
            match op.as_str() {
                "one_of" | "not_one_of" => Test::OneOf(
                    op == "one_of",
                    split_words(val).iter().map(|w| Word::of(w)).collect(),
                ),
                "contains" => part(Part::Contains),
                "not_contains" => part(Part::Lacks),
                "starts" => part(Part::Starts),
                _ => part(Part::Ends),
            }
        }
        Needs::Weekdays | Needs::Months => {
            let (lo, hi) = if needs == Needs::Months {
                (1, 12)
            } else {
                (0, 6)
            };
            let mut set = Vec::new();
            for w in split_words(val) {
                match w.parse::<i64>() {
                    Ok(n) if (lo..=hi).contains(&n) => set.push(n),
                    _ => return Err(format!("{} takes numbers from {lo} to {hi}", op_words(&op))),
                }
            }
            if set.is_empty() {
                return Err(format!("{} needs at least one", op_words(&op)));
            }
            if needs == Needs::Months {
                Test::Month(set)
            } else {
                Test::Weekday(set)
            }
        }
        Needs::None => match op.as_str() {
            "empty" | "not_empty" => Test::Empty(op == "empty"),
            "yes" | "no" => Test::Truth(op == "yes"),
            "equal" | "not" => Test::Equal(op == "equal", Word::of(val)),
            _ => {
                lists.push(ListCalc {
                    over: Over::Mean,
                    of: Calc::Col(At::of(col, known)),
                    group: (!with.is_empty()).then(|| At::of(with, known)),
                });
                let r = if op == "above_avg" {
                    Rank::Above
                } else {
                    Rank::Below
                };
                Test::Rank(r, 0.0, lists.len() - 1)
            }
        },
    };
    Ok(Cond {
        col: At::of(col, known),
        with: (!with.is_empty()).then(|| At::of(with, known)),
        test,
    })
}

impl Cond {
    fn holds(&self, row: &[String], env: &Env<'_>) -> bool {
        let cell = self.col.text(row).trim();
        let other = self.with.map(|w| w.text(row).trim());
        match &self.test {
            Test::Empty(want) => cell.is_empty() == *want,
            Test::Truth(want) => truth(cell) == Some(*want),
            Test::Order(o, want) => {
                let Some(v) = parse_number(cell) else {
                    return false;
                };
                let want = match other {
                    None => *want,
                    Some(other) => match parse_number(other) {
                        Some(w) => w,
                        None => return false,
                    },
                };
                match o {
                    Order::Over => v > want,
                    Order::AtLeast => v >= want,
                    Order::Under => v < want,
                    Order::AtMost => v <= want,
                }
            }
            Test::Between(lo, hi) => parse_number(cell).is_some_and(|v| v >= *lo && v <= *hi),
            Test::Equal(want, word) => {
                let same = match other {
                    Some(other) => Word::of(other).is(cell),
                    None => word.is(cell),
                };
                same == *want
            }
            Test::OneOf(want, words) => {
                let within = match other {
                    Some(other) => split_words(other).iter().any(|w| Word::of(w).is(cell)),
                    None => words.iter().any(|w| w.is(cell)),
                };
                !cell.is_empty() && within == *want
            }
            Test::Part(p, w) => {
                let theirs = other.map(norm_word);
                let w = theirs.as_ref().unwrap_or(w).as_str();
                let s = norm_word(cell);
                match p {
                    Part::Contains => s.contains(w),
                    Part::Lacks => !s.contains(w),
                    Part::Starts => s.starts_with(w),
                    Part::Ends => s.ends_with(w),
                }
            }
            Test::Before(before, when) => {
                let Some(d) = parse_date(cell) else {
                    return false;
                };
                let want = match other {
                    None => when.unwrap_or(env.today),
                    Some(other) => match parse_date(other) {
                        Some(w) => w,
                        None => return false,
                    },
                };
                if *before {
                    d < want
                } else {
                    d > want
                }
            }
            Test::Ago(ago, n) => {
                let Some(d) = parse_date(cell) else {
                    return false;
                };
                match ago {
                    Ago::Over => env.today - d > *n,
                    Ago::Last => d <= env.today && env.today - d <= *n,
                    Ago::Next => d >= env.today && d - env.today <= *n,
                }
            }
            #[allow(clippy::cast_possible_truncation)]
            Test::Weekday(set) => parse_date(cell)
                // 1970-01-01 was a Thursday, and a week starts on Sunday.
                .is_some_and(|d| set.contains(&(d as i64 + 4).rem_euclid(7))),
            #[allow(clippy::cast_possible_truncation)]
            Test::Month(set) => parse_date(cell)
                .is_some_and(|d| set.contains(&i64::from(gotime::civil_from_days(d as i64).1))),
            Test::Changed(most) => {
                let was = other.and_then(parse_number).filter(|w| *w != 0.0);
                match (parse_number(cell), was) {
                    (Some(v), Some(was)) => (v - was).abs() / was.abs() > *most,
                    _ => false,
                }
            }
            Test::Rank(r, share, list) => {
                let got = env.lists.get(*list).and_then(|l| l.get(env.row));
                let (Some(v), Some(got)) = (parse_number(cell), got.filter(|g| !g.is_nan())) else {
                    return false;
                };
                match r {
                    Rank::Top => *got >= 1.0 - share,
                    Rank::Bottom => got <= share,
                    Rank::Above => v > *got,
                    Rank::Below => v < *got,
                }
            }
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Join {
    All,
    Any,
    None,
}

/// Conditions joined by all (the default), any or none.
#[derive(Clone, Debug)]
pub struct Group {
    join: Join,
    conds: Vec<Cond>,
}

impl Group {
    /// Conditions made ready for rows whose first columns are `known`, or why
    /// they can't be. `what` names them for people. What they compare over the
    /// whole list is added to `lists`.
    pub fn new(
        what: &str,
        r#match: &str,
        conds: &[Condition],
        known: &[String],
        lists: &mut Vec<ListCalc>,
    ) -> Result<Group, String> {
        let join = match go_lower(r#match.trim()).as_str() {
            "" | "all" => Join::All,
            "any" => Join::Any,
            "none" => Join::None,
            _ => return Err(format!("{what}: conditions are joined by all, any or none")),
        };
        if conds.is_empty() {
            return Err(format!("{what} needs at least one condition"));
        }
        let conds = conds
            .iter()
            .map(|c| new_cond(c, known, lists).map_err(|e| format!("{what}: {e}")))
            .collect::<Result<_, _>>()?;
        Ok(Group { join, conds })
    }

    /// Whether the conditions hold for a row.
    pub fn holds(&self, row: &[String], env: &Env<'_>) -> bool {
        let mut conds = self.conds.iter();
        match self.join {
            Join::All => conds.all(|c| c.holds(row, env)),
            Join::Any => conds.any(|c| c.holds(row, env)),
            Join::None => !conds.any(|c| c.holds(row, env)),
        }
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::panic)]
mod tests {
    use super::*;

    fn cond(col: &str, op: &str, value: &str) -> Condition {
        Condition {
            column: col.into(),
            op: op.into(),
            value: value.into(),
            ..Condition::default()
        }
    }

    #[test]
    fn letters_that_are_equal_have_one_case() {
        let one = |c: char| one_case(&c.to_string());
        // Equal are those with the same upper case, which it goes by, and
        // those with the same lower case.
        for c in '\0'..=char::MAX {
            assert_eq!(one(c), one(lower_char(c)), "{c:?}");
        }
        for (a, b) in [("Köln", "KÖLN"), ("\u{212a}m", "KM"), ("ſum", "Sum")] {
            assert!(eq_fold(a, b));
            assert_eq!(one_case(a), one_case(b));
        }
        assert_ne!(one_case("Name"), one_case("Name "));
    }

    #[test]
    fn numbers_read() {
        for (s, want) in [
            ("1,000,000", Some(1e6)),
            ("1.000.000", Some(1e6)),
            ("30%", Some(0.3)),
            ("1.5 million", Some(1.5e6)),
            ("2 juta", Some(2e6)),
            ("2jt", Some(2e6)),
            ("1B", Some(1e9)),
            ("1,5", Some(1.5)),
            ("1,500", Some(1500.0)),
            ("1.234,5", Some(1234.5)),
            ("1,234.5", Some(1234.5)),
            ("1e3", Some(1000.0)),
            ("0x10p0", Some(16.0)),
            ("inf", None),
            ("abc", None),
            ("12 apples", None),
            ("", None),
        ] {
            assert_eq!(parse_number(s), want, "{s}");
        }
        assert_eq!(parse_date("2026-12-31"), Some(20818.0));
        assert_eq!(parse_date("2026/12/31"), Some(20818.0));
        assert_eq!(parse_date("2026-12-31T23:00:00+07:00"), Some(20818.0));
        assert_eq!(parse_date("2026-02-30"), None);
        assert_eq!(parse_date("31/12/2026"), None);
        assert_eq!(truth(" YA "), Some(true));
        assert_eq!(truth("Tidak"), Some(false));
        assert_eq!(norm_word("  Hello   World "), "hello world");
        assert_eq!(split_words("a, B;c|| "), ["a", "b", "c"]);
        assert!(!eq_fold("Straße", "STRASSE"));
        assert!(eq_fold("Customer", "cUSTOMER"));
    }

    /// Whether the conditions compare with the whole list, or why they
    /// can't be made ready.
    fn check_group(
        what: &str,
        r#match: &str,
        conds: &[Condition],
        known: &[String],
    ) -> Result<bool, String> {
        let mut lists = Vec::new();
        Group::new(what, r#match, conds, known, &mut lists).map(|_| !lists.is_empty())
    }

    fn strs(s: &[&str]) -> Vec<String> {
        s.iter().map(|s| (*s).to_owned()).collect()
    }

    /// The cases of Go's TestSolutionConditions.
    #[test]
    fn conditions_hold_as_in_go() {
        let known = strs(&[
            "debt",
            "chance",
            "category",
            "languages",
            "lang",
            "last_order",
            "due",
            "was",
            "flag",
            "note",
        ]);
        let row = strs(&[
            "1,500,000,000",
            "0.22",
            " Retail ",
            "en, id",
            "ID",
            "2026-08-01",
            "2026-12-12",
            "100",
            "ya",
            "Call Back later",
        ]);
        let env = Env {
            today: parse_date("2026-12-09").unwrap(),
            ..Env::default()
        };
        let holds = |join: &str, conds: &[Condition]| {
            Group::new("t", join, conds, &known, &mut Vec::new())
                .unwrap()
                .holds(&row, &env)
        };
        let with = |col: &str, op: &str, value: &str, other: &str| Condition {
            value_column: other.into(),
            ..cond(col, op, value)
        };
        for (c, want) in [
            (cond("debt", "over", "1 billion"), true),
            (cond("debt", "at_most", "1,000,000,000"), false),
            (cond("chance", "under", "30%"), true),
            (
                Condition {
                    value2: "0.25".into(),
                    ..cond("chance", "between", "0.2")
                },
                true,
            ),
            (cond("chance", "at_least", "22%"), true),
            (cond("category", "equal", "retail"), true),
            (cond("category", "not", "retail"), false),
            (cond("category", "one_of", "Wholesale, Retail"), true),
            (cond("category", "not_one_of", "Wholesale, Retail"), false),
            (with("lang", "one_of", "", "languages"), true),
            (cond("note", "contains", "call  back"), true),
            (cond("note", "not_contains", "soon"), true),
            (cond("note", "starts", "call"), true),
            (cond("note", "ends", "now"), false),
            (cond("note", "empty", ""), false),
            (cond("flag", "yes", ""), true),
            (cond("flag", "no", ""), false),
            (cond("last_order", "days_ago_over", "90"), true),
            (cond("last_order", "within_last", "30"), false),
            (cond("due", "within_next", "7"), true),
            (with("last_order", "before", "", "due"), true),
            (cond("last_order", "month", "8"), true),
            (cond("due", "after", "today"), true),
            (cond("last_order", "after", "Today"), false),
            (cond("due", "weekday", "6"), true),
            (with("debt", "changed_over", "50", "was"), true),
            (with("debt", "over", "", "was"), true),
            // Without the whole list's numbers it can't hold.
            (cond("debt", "top", "100%"), false),
        ] {
            assert_eq!(holds("", std::slice::from_ref(&c)), want, "{c:?}");
        }
        let two = [cond("debt", "under", "1"), cond("flag", "yes", "")];
        assert!(holds("any", &two));
        assert!(!holds("none", &two));
        assert!(!holds("all", &two));
    }

    #[test]
    fn conditions_are_checked() {
        let known = vec!["Age".to_owned(), "City".to_owned(), "Day".to_owned()];
        let ok = |c: Condition| check_group("Action", "", &[c], &known);
        assert_eq!(ok(cond("age", "over", "10")), Ok(false));
        assert_eq!(ok(cond("age", "top", "10")), Ok(true));
        assert_eq!(
            ok(cond("", "over", "1")),
            Err("Action: each condition needs a column to look at".into())
        );
        assert_eq!(
            ok(cond("x", "over", "1")),
            Err("Action: there's no column called x".into())
        );
        assert_eq!(
            ok(cond("age", "bigger", "1")),
            Err(format!(
                "Action: a condition compares with {COND_OP_NAMES}, not \"bigger\""
            ))
        );
        assert_eq!(
            ok(cond("age", "over", "")),
            Err("Action: age over needs a value".into())
        );
        assert_eq!(
            ok(cond("age", "over", "lots")),
            Err("Action: \"lots\" isn't a number".into())
        );
        assert_eq!(
            ok(cond("age", "between", "1")),
            Err("Action: between needs two numbers, such as 10 and 20".into())
        );
        assert_eq!(
            ok(cond("day", "before", "soon")),
            Err("Action: \"soon\" isn't a date: write it as 2026-12-31, or today".into())
        );
        assert_eq!(ok(cond("day", "before", "Today")), Ok(false));
        assert_eq!(
            ok(cond("day", "within_last", "-1")),
            Err("Action: within the last … days needs a number, such as 30".into())
        );
        assert_eq!(
            ok(cond("day", "changed_over", "5")),
            Err("Action: changed by more than needs the column to compare with".into())
        );
        assert_eq!(
            ok(cond("day", "weekday", "1, 7")),
            Err("Action: weekday takes numbers from 0 to 6".into())
        );
        assert_eq!(
            ok(cond("day", "month", " , ")),
            Err("Action: month needs at least one".into())
        );
        assert_eq!(
            check_group("Action", "most", &[cond("age", "over", "1")], &known),
            Err("Action: conditions are joined by all, any or none".into())
        );
        assert_eq!(
            check_group("Action", "", &[], &known),
            Err("Action needs at least one condition".into())
        );
        let mut c = cond("age", "top", "10");
        c.value_column = "city".into();
        assert_eq!(
            ok(c),
            Err("Action: top compares with the whole list, not with another column".into())
        );
        let mut c = cond("age", "above_avg", "");
        c.value_column = "city".into();
        assert_eq!(ok(c), Ok(true));
    }
}
