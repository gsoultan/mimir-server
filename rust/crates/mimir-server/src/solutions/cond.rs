// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! What a solution's conditions are checked against when it is planned,
//! and how cells read as numbers, dates and yes or no: internal/api's
//! solutioncond.go. Only the checks a plan makes are here; rows are
//! answered by the Go server.

use std::sync::LazyLock;

use regex::Regex;

use crate::datasets::gotime::{self, parse, Tok, Tok::*};
use crate::plain::go_parse_float;
use crate::text::go_quote;

/// Go's `unicode.IsLetter`.
pub fn is_letter(c: char) -> bool {
    static L: LazyLock<Option<Regex>> = LazyLock::new(|| Regex::new(r"^\p{L}$").ok());
    if c.is_ascii() {
        return c.is_ascii_alphabetic();
    }
    let mut buf = [0u8; 4];
    L.as_ref()
        .is_some_and(|r| r.is_match(c.encode_utf8(&mut buf)))
}

/// Go's `unicode.IsDigit`.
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

/// Go's `strings.ToLower`.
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

/// Go's `strings.EqualFold`: equal under simple case folding.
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

/// Go's `hasColumn`: whether known has col, case aside.
pub fn has_column(known: &[String], col: &str) -> bool {
    known.iter().any(|k| eq_fold(k, col))
}

/// Go's `isNormWord`.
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

/// Go's `normWord`: lower case, single spaces between words.
pub fn norm_word(s: &str) -> String {
    if is_norm_word(s) {
        return s.to_owned();
    }
    go_lower(&s.split_whitespace().collect::<Vec<_>>().join(" "))
}

/// Go's `splitWords`: values split on commas, semicolons or |.
pub fn split_words(s: &str) -> Vec<String> {
    s.split([',', ';', '|'])
        .filter(|w| !w.is_empty())
        .map(norm_word)
        .filter(|w| !w.is_empty())
        .collect()
}

/// Go's `truth`: a yes or no cell.
pub fn truth(s: &str) -> Option<bool> {
    match norm_word(s).as_str() {
        "yes" | "y" | "true" | "1" | "ya" | "benar" => Some(true),
        "no" | "n" | "false" | "0" | "tidak" | "salah" => Some(false),
        _ => None,
    }
}

/// Go's `numberWords`.
fn number_word(w: &str) -> Option<f64> {
    Some(match w {
        "k" | "thousand" | "ribu" | "rb" => 1e3,
        "mn" | "million" | "juta" | "jt" | "m" => 1e6,
        "b" | "bn" | "billion" | "miliar" | "milyar" => 1e9,
        "t" | "trillion" | "triliun" => 1e12,
        _ => return None,
    })
}

/// Go's `parseNumber` (solutioncond.go): a number as people write it,
/// 1,000,000 or 1.000.000, 30% (0.3), 1.5 million, 2 juta, 1B.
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

/// Go's `parseDate` (solutioncond.go): a date as days since 1970-01-01.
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

/// Go's `condOps`: what each comparison needs, and whether it compares
/// with the whole list.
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

/// A condition as saved: Go's `store.SolutionCondition`.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Condition {
    pub column: String,
    pub op: String,
    pub value: String,
    pub value2: String,
    pub value_column: String,
}

/// Go's `opWords`: how a condition word reads to people.
fn op_words(op: &str) -> String {
    match op {
        "days_ago_over" => "more than … days ago".into(),
        "within_last" => "within the last … days".into(),
        "within_next" => "within the next … days".into(),
        "changed_over" => "changed by more than".into(),
        _ => op.replace('_', " "),
    }
}

/// Go's `newCond`: whether the condition compares with the whole list,
/// or why it can't be planned.
fn check_cond(c: &Condition, known: &[String]) -> Result<bool, String> {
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
    match needs {
        Needs::Number => {
            if !(!with.is_empty() && op != "between") {
                need_value()?;
                if parse_number(val).is_none() {
                    return Err(format!("{} isn't a number", go_quote(val)));
                }
                if op == "between" && parse_number(&c.value2).is_none() {
                    return Err("between needs two numbers, such as 10 and 20".into());
                }
            }
        }
        Needs::Date => {
            if with.is_empty() {
                need_value()?;
                if norm_word(val) != "today" && parse_date(val).is_none() {
                    return Err(format!(
                        "{} isn't a date: write it as 2026-12-31, or today",
                        go_quote(val)
                    ));
                }
            }
        }
        Needs::Days | Needs::Percent => {
            if !with.is_empty() && op != "changed_over" {
                return Err(format!(
                    "{} needs a number, not another column",
                    op_words(&op)
                ));
            }
            match parse_number(val) {
                Some(v) if v >= 0.0 => {}
                _ => return Err(format!("{} needs a number, such as 30", op_words(&op))),
            }
            if op == "changed_over" && with.is_empty() {
                return Err("changed by more than needs the column to compare with".into());
            }
        }
        Needs::Words => {
            if with.is_empty() {
                need_value()?;
            }
        }
        Needs::Weekdays | Needs::Months => {
            let (lo, hi) = if needs == Needs::Months {
                (1, 12)
            } else {
                (0, 6)
            };
            let words = split_words(val);
            for w in &words {
                match w.parse::<i64>() {
                    Ok(n) if (lo..=hi).contains(&n) => {}
                    _ => return Err(format!("{} takes numbers from {lo} to {hi}", op_words(&op))),
                }
            }
            if words.is_empty() {
                return Err(format!("{} needs at least one", op_words(&op)));
            }
        }
        Needs::None => {}
    }
    Ok(list)
}

/// Go's `newCondGroup`, for a plan: whether the conditions compare with
/// the whole list, or why they can't be planned. `what` names them for
/// people.
pub fn check_group(
    what: &str,
    r#match: &str,
    conds: &[Condition],
    known: &[String],
) -> Result<bool, String> {
    match go_lower(r#match.trim()).as_str() {
        "" | "all" | "any" | "none" => {}
        _ => return Err(format!("{what}: conditions are joined by all, any or none")),
    }
    if conds.is_empty() {
        return Err(format!("{what} needs at least one condition"));
    }
    let mut wide = false;
    for c in conds {
        wide |= check_cond(c, known).map_err(|e| format!("{what}: {e}"))?;
    }
    Ok(wide)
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
    fn numbers_read_as_go_reads_them() {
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

    #[test]
    fn conditions_are_checked_as_go_checks_them() {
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
