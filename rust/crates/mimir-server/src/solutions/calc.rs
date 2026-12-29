// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.


//! Math worked out for rows: `mathNode.evalV`, `workList` and the cells it
//! gives (internal/api's solutionmath.go). A step's math is made ready once,
//! with the place of every column it reads, then worked for every row.

use std::collections::HashMap;

use mimir_data::gotime;

use super::cond::{eq_fold, go_lower, norm_word, parse_date, parse_number};
use super::math::{list_func, Node};

/// A worked-out value: a number, or a date (days since 1970). Go's `mval`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Val {
    pub v: f64,
    pub date: bool,
}

fn num(v: f64) -> Option<Val> {
    Some(Val { v, date: false })
}

/// What a row is worked with besides its cells: Go's `mathEnv`.
#[derive(Clone, Copy, Debug, Default)]
pub struct Env<'a> {
    /// Today, as days since 1970, where the server runs.
    pub today: f64,
    /// The row's place among those the whole-list numbers are of.
    pub row: usize,
    /// The step's whole-list functions worked out, by their place in its
    /// `lists`: a value for every row, NaN where there is none. Empty while
    /// rows are answered one at a time.
    pub lists: &'a [Vec<f64>],
}

/// Today where the server runs, as days since 1970-01-01.
pub fn today() -> f64 {
    let t = gotime::local(chrono::Utc::now().timestamp());
    #[allow(clippy::cast_precision_loss)]
    let days = gotime::days_from_civil(t.year, t.month, t.day) as f64;
    days
}

/// Where a step's column is in a row.
#[derive(Clone, Copy, Debug)]
pub struct At {
    at: Option<usize>,
    /// Its name is "today", which an empty cell means too.
    today: bool,
}

impl At {
    /// The column called `name`, case aside, among `known`.
    pub fn of(name: &str, known: &[String]) -> At {
        let low = go_lower(name);
        At {
            at: known.iter().position(|k| go_lower(k) == low),
            today: eq_fold(name, "today"),
        }
    }

    /// The row's cell as it is; empty when the row has none.
    pub fn text<'a>(&self, row: &'a [String]) -> &'a str {
        self.at.and_then(|i| row.get(i)).map_or("", String::as_str)
    }

    /// The cell as a number, else as a date. Go's `mathEnv.cell`.
    fn value(&self, row: &[String], env: &Env<'_>) -> Option<Val> {
        let s = self.text(row).trim();
        if s.is_empty() && self.today {
            return Some(Val {
                v: env.today,
                date: true,
            });
        }
        if let Some(v) = parse_number(s) {
            return num(v);
        }
        parse_date(s).map(|v| Val { v, date: true })
    }
}

/// A function of the row alone.
#[derive(Clone, Copy, Debug)]
pub enum Fun {
    Max,
    Min,
    Round,
    Up,
    Down,
    Abs,
    Days,
    AddDays,
}

/// Math ready to work out.
#[derive(Clone, Debug)]
pub enum Calc {
    Num(f64),
    Col(At),
    Today,
    Bin(char, Box<Calc>, Box<Calc>),
    Neg(Box<Calc>),
    Call(Fun, Vec<Calc>),
    /// A whole-list function, by its place in the step's `lists`.
    List(usize),
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Over {
    Rank,
    Mean,
    Highest,
    Lowest,
    Total,
}

/// A function over the whole list: of one number for each row, over all
/// rows or those of the same group.
#[derive(Clone, Debug)]
pub struct ListCalc {
    pub over: Over,
    pub of: Calc,
    pub group: Option<At>,
}

impl Calc {
    /// `n` made ready for rows whose first columns are `known`; the
    /// whole-list functions it calls are added to `lists`.
    pub fn of(n: &Node, known: &[String], lists: &mut Vec<ListCalc>) -> Calc {
        match n {
            Node::Num(v) => Calc::Num(*v),
            Node::Col(c) => Calc::Col(At::of(c, known)),
            Node::Bin(op, l, r) => Calc::Bin(
                *op,
                Box::new(Calc::of(l, known, lists)),
                Box::new(Calc::of(r, known, lists)),
            ),
            Node::Neg(l) => Calc::Neg(Box::new(Calc::of(l, known, lists))),
            Node::Call(f, args) if list_func(f) => {
                let over = match f.as_str() {
                    "rank" => Over::Rank,
                    "mean" => Over::Mean,
                    "highest" => Over::Highest,
                    "lowest" => Over::Lowest,
                    _ => Over::Total,
                };
                let of = match args.first() {
                    Some(a) => Calc::of(a, known, lists),
                    None => Calc::Num(f64::NAN),
                };
                let group = match args.get(1) {
                    Some(Node::Col(c)) => Some(At::of(c, known)),
                    _ => None,
                };
                lists.push(ListCalc { over, of, group });
                Calc::List(lists.len() - 1)
            }
            Node::Call(f, args) => {
                let fun = match f.as_str() {
                    "today" => return Calc::Today,
                    "max" => Fun::Max,
                    "min" => Fun::Min,
                    "round" => Fun::Round,
                    "roundup" => Fun::Up,
                    "rounddown" => Fun::Down,
                    "abs" => Fun::Abs,
                    "days" => Fun::Days,
                    _ => Fun::AddDays,
                };
                let args = args.iter().map(|a| Calc::of(a, known, lists)).collect();
                Calc::Call(fun, args)
            }
        }
    }

    /// Its value for a row; none when a column isn't a number, a division
    /// is by zero, or dates and numbers don't go together. Go's `evalV`.
    pub fn work(&self, row: &[String], env: &Env<'_>) -> Option<Val> {
        match self {
            Calc::Num(v) => num(*v),
            Calc::Col(at) => at.value(row, env),
            Calc::Today => Some(Val {
                v: env.today,
                date: true,
            }),
            Calc::Neg(x) => {
                let v = x.work(row, env)?;
                (!v.date).then_some(Val {
                    v: -v.v,
                    date: false,
                })
            }
            Calc::List(i) => {
                let v = *env.lists.get(*i)?.get(env.row)?;
                (!v.is_nan()).then_some(Val { v, date: false })
            }
            Calc::Bin(op, l, r) => {
                let (l, r) = (l.work(row, env)?, r.work(row, env)?);
                let out = match op {
                    '+' if l.date && r.date => return None,
                    '+' => Val {
                        v: l.v + r.v,
                        date: l.date || r.date,
                    },
                    // Days between two dates.
                    '-' if l.date && r.date => Val {
                        v: l.v - r.v,
                        date: false,
                    },
                    '-' if r.date => return None,
                    '-' => Val {
                        v: l.v - r.v,
                        date: l.date,
                    },
                    _ if l.date || r.date => return None,
                    '*' => Val {
                        v: l.v * r.v,
                        date: false,
                    },
                    _ if r.v == 0.0 => return None,
                    _ => Val {
                        v: l.v / r.v,
                        date: false,
                    },
                };
                out.v.is_finite().then_some(out)
            }
            Calc::Call(f, args) => call(*f, args, row, env),
        }
    }

    /// The value as a cell: a number, a date, or empty. Go's `mathCell`.
    pub fn cell(&self, row: &[String], env: &Env<'_>) -> String {
        match self.work(row, env) {
            None => String::new(),
            Some(v) if v.date => format_date(v.v),
            Some(v) => round_cell(v.v),
        }
    }
}

fn call(f: Fun, args: &[Calc], row: &[String], env: &Env<'_>) -> Option<Val> {
    let first = args.first()?.work(row, env)?;
    match f {
        Fun::Max | Fun::Min => {
            // Every value has to be there, whichever is used.
            let mut out = first;
            for a in args.iter().skip(1) {
                let a = a.work(row, env)?;
                if a.date != out.date {
                    return None;
                }
                let more = if matches!(f, Fun::Max) {
                    a.v > out.v
                } else {
                    a.v < out.v
                };
                if more {
                    out = a;
                }
            }
            Some(out)
        }
        Fun::Round => {
            let places = match args.get(1) {
                Some(a) => a.work(row, env)?.v.round(),
                None => 0.0,
            };
            let p = 10f64.powf(places);
            Some(Val {
                v: (first.v * p).round() / p,
                date: first.date,
            })
        }
        Fun::Up => Some(Val {
            v: first.v.ceil(),
            date: first.date,
        }),
        Fun::Down => Some(Val {
            v: first.v.floor(),
            date: first.date,
        }),
        Fun::Abs => (!first.date).then_some(Val {
            v: first.v.abs(),
            date: false,
        }),
        // Days from the first date to the second.
        Fun::Days => {
            let to = args.get(1)?.work(row, env)?;
            (first.date && to.date).then_some(Val {
                v: to.v - first.v,
                date: false,
            })
        }
        Fun::AddDays => {
            let n = args.get(1)?.work(row, env)?;
            (first.date && !n.date).then_some(Val {
                v: first.v + n.v.round(),
                date: true,
            })
        }
    }
}

impl ListCalc {
    /// The function worked out over every row: rank is a row's place from 0
    /// (lowest) to 1 (highest); mean, highest, lowest and total are over all
    /// rows, or the rows of the same group. NaN where a row has no number.
    /// Go's `workList`.
    pub fn work<R: AsRef<[String]>>(&self, rows: &[R], today: f64) -> Vec<f64> {
        let env = Env {
            today,
            ..Env::default()
        };
        let mut groups: HashMap<String, usize> = HashMap::new();
        let mut sorted: Vec<Vec<f64>> = Vec::new();
        let mut of = Vec::with_capacity(rows.len());
        for row in rows {
            let row = row.as_ref();
            let v = self.of.work(row, &env).filter(|v| !v.date).map(|v| v.v);
            let Some(v) = v else {
                of.push((f64::NAN, usize::MAX));
                continue;
            };
            let key = self.group.map_or(String::new(), |g| norm_word(g.text(row)));
            let next = sorted.len();
            let g = *groups.entry(key).or_insert(next);
            if g == next {
                sorted.push(Vec::new());
            }
            if let Some(s) = sorted.get_mut(g) {
                s.push(v);
            }
            of.push((v, g));
        }
        #[allow(clippy::cast_precision_loss)]
        let each: Vec<f64> = sorted
            .iter_mut()
            .map(|g| {
                g.sort_by(f64::total_cmp);
                match self.over {
                    Over::Rank => g.len().saturating_sub(1) as f64,
                    Over::Mean => g.iter().sum::<f64>() / g.len() as f64,
                    Over::Total => g.iter().sum(),
                    Over::Highest => g.last().copied().unwrap_or(f64::NAN),
                    Over::Lowest => g.first().copied().unwrap_or(f64::NAN),
                }
            })
            .collect();
        of.into_iter()
            .map(|(v, g)| {
                let (Some(all), Some(x)) = (sorted.get(g), each.get(g)) else {
                    return f64::NAN;
                };
                if self.over != Over::Rank {
                    return *x;
                }
                if all.len() == 1 {
                    return 1.0;
                }
                #[allow(clippy::cast_precision_loss)]
                let below = all.partition_point(|o| *o < v) as f64;
                below / x
            })
            .collect()
    }
}

/// Go's `formatDate`: days since 1970 as a date.
pub fn format_date(d: f64) -> String {
    #[allow(clippy::cast_possible_truncation)]
    let (y, m, d) = gotime::civil_from_days(d.floor() as i64);
    if y < 0 {
        return format!("-{:04}-{m:02}-{d:02}", -y);
    }
    format!("{y:04}-{m:02}-{d:02}")
}

/// Go's `roundCell`: a worked-out number as people read it, two decimals
/// from 1 up and four below, without trailing zeros.
pub fn round_cell(v: f64) -> String {
    let places = if v.abs() < 1.0 { 4 } else { 2 };
    let mut s = format!("{v:.places$}");
    if s.contains('.') {
        s.truncate(s.trim_end_matches('0').trim_end_matches('.').len());
    }
    if s == "-0" {
        "0".clone_into(&mut s);
    }
    s
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::panic)]
mod tests {
    use super::*;
    use crate::solutions::math::parse;

    fn known(s: &[&str]) -> Vec<String> {
        s.iter().map(|s| (*s).to_owned()).collect()
    }

    fn work(src: &str, header: &[&str], row: &[&str]) -> String {
        let mut lists = Vec::new();
        let c = Calc::of(&parse(src).unwrap(), &known(header), &mut lists);
        let env = Env {
            today: 20_000.0,
            ..Env::default()
        };
        c.cell(&known(row), &env)
    }

    /// The cases of Go's TestSolutionMath and their like.
    #[test]
    fn math_is_worked_as_go_works_it() {
        let h = ["price", "Qty", "when", "until", "name"];
        let r = ["1,200", "3", "2026-01-30", "2026-02-02", "Ani"];
        for (src, want) in [
            ("price * qty", "3600"),
            ("price x Qty", "3600"),
            ("-price + 0.5", "-1199.5"),
            ("price / 0", ""),
            ("price / 7", "171.43"),
            ("1/3", "0.3333"),
            ("0 - 0.00001", "0"),
            ("name + 1", ""),
            ("days(when, until)", "3"),
            ("until - when", "3"),
            ("when + 3", "2026-02-02"),
            ("adddays(when, 2.5)", "2026-02-02"),
            ("when + until", ""),
            ("3 - when", ""),
            ("max(price, qty, 5)", "1200"),
            ("min(price, qty, 5)", "3"),
            ("max(price, when)", ""),
            ("round(price / 7, 1)", "171.4"),
            ("round(price, -3)", "1000"),
            ("roundup(1.2) + rounddown(1.8)", "3"),
            ("abs(qty - 10)", "7"),
            ("abs(when)", ""),
            ("today", "2024-10-04"),
            ("today() - 1", "2024-10-03"),
            ("rank(qty)", ""),
            ("30%", "0.3"),
        ] {
            assert_eq!(work(src, &h, &r), want, "{src}");
        }
        // A column called today that is filled is that column.
        assert_eq!(work("Today + 1", &["today"], &["4"]), "5");
        assert_eq!(work("Today + 1", &["today"], &[" "]), "2024-10-05");
    }

    #[test]
    fn functions_over_the_whole_list() {
        let rows: Vec<Vec<String>> = [
            ["10", "North"],
            ["30", "north "],
            ["", "north"],
            ["20", "South"],
            ["30", "south"],
        ]
        .iter()
        .map(|r| known(r))
        .collect();
        let of = |src: &str| {
            let mut lists = Vec::new();
            Calc::of(&parse(src).unwrap(), &known(&["n", "area"]), &mut lists);
            let mut got = lists[0].work(&rows, 0.0);
            assert!(got[2].is_nan(), "{src}");
            got.remove(2);
            got
        };
        assert_eq!(of("rank(n)"), [0.0, 2.0 / 3.0, 1.0 / 3.0, 2.0 / 3.0]);
        assert_eq!(of("rank(n, area)"), [0.0, 1.0, 0.0, 1.0]);
        assert_eq!(of("mean(n)"), [22.5; 4]);
        assert_eq!(of("sum(n, area)"), [40.0, 40.0, 50.0, 50.0]);
        assert_eq!(of("highest(n)"), [30.0; 4]);
        assert_eq!(of("lowest(n, area)"), [10.0, 10.0, 20.0, 20.0]);
    }

    #[test]
    fn cells_are_written_as_people_read_them() {
        for (v, want) in [
            (0.0, "0"),
            (-0.0, "0"),
            (1234.5, "1234.5"),
            (1234.567, "1234.57"),
            (0.12345, "0.1235"),
            (-0.5, "-0.5"),
            (100.0, "100"),
            (1e15, "1000000000000000"),
        ] {
            assert_eq!(round_cell(v), want);
        }
        assert_eq!(format_date(20818.9), "2026-12-31");
        assert_eq!(format_date(-1.0), "1969-12-31");
    }
}
