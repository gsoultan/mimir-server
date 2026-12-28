// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! A solution's math, read as internal/api's solutionmath.go reads it:
//! "[Will it fail? confidence] * downtime_cost + 2", "max(Value, 0)".
//! Here it is only parsed and checked against the columns, as a plan
//! checks it; rows are worked out by the Go server.

use super::cond::{eq_fold, go_lower, has_column, is_digit, is_letter};
use crate::text::go_quote;

/// The most pieces math may have here. Go has no bound; a tree this
/// deep is left to the Go server rather than walked here.
pub const MAX_NODES: usize = 2_000;

/// A parsed piece of math: Go's `mathNode`.
#[derive(Clone, Debug, PartialEq)]
pub enum Node {
    Num(f64),
    Col(String),
    /// '+', '-', '*' or '/'.
    Bin(char, Box<Node>, Box<Node>),
    Neg(Box<Node>),
    /// A function, by its own name, and its values.
    Call(String, Vec<Node>),
}

/// Why math can't be read: for people, or too big to read here.
#[derive(Debug, PartialEq)]
pub enum Bad {
    Why(String),
    TooBig,
}

fn why(s: impl Into<String>) -> Bad {
    Bad::Why(s.into())
}

/// Go's `mathFuncs`: how many values each takes, at least and at most.
fn limits(f: &str) -> Option<(usize, usize)> {
    Some(match f {
        "max" | "min" => (1, 20),
        "round" => (1, 2),
        "roundup" | "rounddown" | "abs" => (1, 1),
        "days" | "adddays" => (2, 2),
        "today" => (0, 0),
        "rank" | "mean" | "highest" | "lowest" | "total" => (1, 2),
        _ => return None,
    })
}

/// Go's `funcNames`.
fn alias(f: &str) -> &str {
    match f {
        "larger" | "largest_of" => "max",
        "smaller" => "min",
        "ceil" => "roundup",
        "floor" => "rounddown",
        "daysbetween" | "days_between" => "days",
        "add_days" => "adddays",
        "percentrank" => "rank",
        "average" | "avg" => "mean",
        "sum" => "total",
        other => other,
    }
}

/// Go's `listFuncs`: the functions over the whole list.
pub fn list_func(f: &str) -> bool {
    matches!(f, "rank" | "mean" | "highest" | "lowest" | "total")
}

struct Parser {
    src: Vec<char>,
    i: usize,
    depth: usize,
    nodes: usize,
}

impl Parser {
    fn at(&self, k: usize) -> Option<char> {
        self.src.get(k).copied()
    }

    fn space(&mut self) {
        while self.at(self.i).is_some_and(char::is_whitespace) {
            self.i += 1;
        }
    }

    fn node(&mut self, n: Node) -> Result<Node, Bad> {
        self.nodes += 1;
        if self.nodes > MAX_NODES {
            return Err(Bad::TooBig);
        }
        Ok(n)
    }

    fn sum(&mut self) -> Result<Node, Bad> {
        let mut n = self.product()?;
        loop {
            self.space();
            let op = match self.at(self.i) {
                Some('+') => '+',
                Some('-' | '−') => '-',
                _ => return Ok(n),
            };
            self.i += 1;
            let r = self.product()?;
            n = self.node(Node::Bin(op, Box::new(n), Box::new(r)))?;
        }
    }

    fn product(&mut self) -> Result<Node, Bad> {
        let mut n = self.unary()?;
        loop {
            self.space();
            let Some(c) = self.at(self.i) else {
                return Ok(n);
            };
            let op = match c {
                '*' | '×' | 'x' => '*',
                '/' | '÷' => '/',
                _ => return Ok(n),
            };
            if c == 'x' && !self.at(self.i + 1).is_some_and(char::is_whitespace) {
                return Ok(n); // a name that starts with x, not times
            }
            self.i += 1;
            let r = self.unary()?;
            n = self.node(Node::Bin(op, Box::new(n), Box::new(r)))?;
        }
    }

    fn unary(&mut self) -> Result<Node, Bad> {
        // Go recurses once for each minus; so many are left to it.
        let mut negs = 0usize;
        loop {
            self.space();
            if matches!(self.at(self.i), Some('-' | '−')) {
                self.i += 1;
                negs += 1;
                if negs > MAX_NODES {
                    return Err(Bad::TooBig);
                }
                continue;
            }
            break;
        }
        let mut n = self.atom()?;
        for _ in 0..negs {
            n = self.node(Node::Neg(Box::new(n)))?;
        }
        Ok(n)
    }

    fn atom(&mut self) -> Result<Node, Bad> {
        self.space();
        let Some(c) = self.at(self.i) else {
            return Err(why("it ends too soon"));
        };
        if c == '(' {
            self.depth += 1;
            if self.depth > 50 {
                return Err(why("it has too many brackets"));
            }
            self.i += 1;
            let n = self.sum()?;
            self.space();
            if self.at(self.i) != Some(')') {
                return Err(why("a bracket isn't closed"));
            }
            self.i += 1;
            self.depth -= 1;
            return Ok(n);
        }
        if c == '[' {
            let mut end = self.i + 1;
            while end < self.src.len() && self.src[end] != ']' {
                end += 1;
            }
            if end >= self.src.len() {
                return Err(why("a [ isn't closed with ]"));
            }
            let name: String = self.src[self.i + 1..end].iter().collect();
            let name = name.trim().to_owned();
            self.i = end + 1;
            if name.is_empty() {
                return Err(why("[ ] needs a column name inside"));
            }
            return self.node(Node::Col(name));
        }
        if is_digit(c) || c == '.' {
            let mut j = self.i;
            while self.at(j).is_some_and(|c| is_digit(c) || c == '.') {
                j += 1;
            }
            let pct = self.at(j) == Some('%');
            let text: String = self.src[self.i..j].iter().collect();
            let Some(mut v) = parse_float(&text) else {
                return Err(why(format!("{} isn't a number", go_quote(&text))));
            };
            self.i = j;
            if pct {
                self.i += 1;
                v /= 100.0;
            }
            return self.node(Node::Num(v));
        }
        if c == '_' || is_letter(c) {
            let mut j = self.i;
            while self
                .at(j)
                .is_some_and(|c| c == '_' || is_letter(c) || is_digit(c))
            {
                j += 1;
            }
            let name: String = self.src[self.i..j].iter().collect();
            self.i = j;
            let mut k = self.i;
            while self.at(k).is_some_and(char::is_whitespace) {
                k += 1;
            }
            if self.at(k) == Some('(') {
                self.i = k;
                return self.call(&name);
            }
            return self.node(Node::Col(name));
        }
        Err(why(format!(
            "{} isn't understood there",
            go_quote(&c.to_string())
        )))
    }

    fn call(&mut self, name: &str) -> Result<Node, Bad> {
        let lower = go_lower(name);
        let f = alias(&lower).to_owned();
        let Some((lo, hi)) = limits(&f) else {
            return Err(why(format!("there's no {name}( ): use max, min, round, roundup, rounddown, abs, days, adddays, today, rank, mean, highest, lowest or total")));
        };
        self.depth += 1;
        if self.depth > 50 {
            return Err(why("it has too many brackets"));
        }
        self.i += 1; // (
        let mut args = Vec::new();
        self.space();
        if self.at(self.i) == Some(')') {
            self.i += 1;
        } else {
            loop {
                args.push(self.sum()?);
                self.space();
                match self.at(self.i) {
                    Some(',' | ';') => self.i += 1,
                    Some(')') => {
                        self.i += 1;
                        break;
                    }
                    _ => return Err(why(format!("{name}( isn't closed with )"))),
                }
            }
        }
        self.depth -= 1;
        if args.len() < lo || args.len() > hi {
            if lo == hi {
                return Err(why(format!("{name}( ) takes {lo} values")));
            }
            return Err(why(format!("{name}( ) takes {lo} to {hi} values")));
        }
        if list_func(&f) && args.len() == 2 && !matches!(args[1], Node::Col(_)) {
            return Err(why(format!(
                "{name}( )'s second value is a column to group by"
            )));
        }
        self.node(Node::Call(f, args))
    }
}

/// Go's `strconv.ParseFloat` of a run of digits and points, which may be
/// any of Unicode's digits: only ASCII ones read, and a number out of
/// range is refused.
fn parse_float(s: &str) -> Option<f64> {
    if !s.is_ascii() {
        return None;
    }
    s.parse::<f64>().ok().filter(|v| v.is_finite())
}

/// Go's `parseMath`.
pub fn parse(src: &str) -> Result<Node, Bad> {
    let mut p = Parser {
        src: src.chars().collect(),
        i: 0,
        depth: 0,
        nodes: 0,
    };
    let n = p.sum()?;
    p.space();
    if let Some(c) = p.at(p.i) {
        return Err(why(format!(
            "{} isn't understood there",
            go_quote(&c.to_string())
        )));
    }
    check_list(&n, false)?;
    Ok(n)
}

/// Go's `checkList`: no whole-list function inside another.
fn check_list(n: &Node, inside: bool) -> Result<(), Bad> {
    match n {
        Node::Call(f, args) => {
            let mut inside = inside;
            if list_func(f) {
                if inside {
                    return Err(why(format!(
                        "{f}( ) can't be inside another whole-list function"
                    )));
                }
                inside = true;
            }
            args.iter().try_for_each(|a| check_list(a, inside))
        }
        Node::Bin(_, l, r) => {
            check_list(l, inside)?;
            check_list(r, inside)
        }
        Node::Neg(l) => check_list(l, inside),
        Node::Num(_) | Node::Col(_) => Ok(()),
    }
}

/// Go's `columns`: the columns the math reads, in order.
pub fn columns(n: &Node, out: &mut Vec<String>) {
    match n {
        Node::Col(c) => out.push(c.clone()),
        Node::Call(_, args) => args.iter().for_each(|a| columns(a, out)),
        Node::Bin(_, l, r) => {
            columns(l, out);
            columns(r, out);
        }
        Node::Neg(l) => columns(l, out),
        Node::Num(_) => {}
    }
}

/// Whether the math calls a whole-list function: Go's `listNodes` not
/// empty.
pub fn list_wide(n: &Node) -> bool {
    match n {
        Node::Call(f, args) => list_func(f) || args.iter().any(list_wide),
        Node::Bin(_, l, r) => list_wide(l) || list_wide(r),
        Node::Neg(l) => list_wide(l),
        Node::Num(_) | Node::Col(_) => false,
    }
}

/// Go's `checkColumns`: no column known doesn't have ("today" aside), and
/// no answer's column of words (`words` maps each, in lower case, to its
/// question's answer).
pub fn check_columns(n: &Node, known: &[String], words: &[(String, String)]) -> Result<(), String> {
    let mut cols = Vec::new();
    columns(n, &mut cols);
    for col in cols {
        if !has_column(known, &col) && !eq_fold(&col, "today") {
            return Err(format!("there's no column called {col}"));
        }
        let low = go_lower(&col);
        if let Some((_, answer)) = words.iter().find(|(w, _)| *w == low) {
            return Err(format!("{col} holds words, not a number, so math can't use it. Use {answer} for the answer's number"));
        }
    }
    Ok(())
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::panic)]
mod tests {
    use super::*;

    fn err(src: &str) -> String {
        match parse(src) {
            Err(Bad::Why(w)) => w,
            other => panic!("{src}: {other:?}"),
        }
    }

    #[test]
    fn reads_math_as_go_reads_it() {
        let n = parse("[Will it fail? confidence] * downtime_cost + 2").unwrap();
        let mut cols = Vec::new();
        columns(&n, &mut cols);
        assert_eq!(cols, ["Will it fail? confidence", "downtime_cost"]);
        assert!(!list_wide(&n));
        assert!(list_wide(&parse("value / total(value, city)").unwrap()));
        assert_eq!(
            parse("x x 2").unwrap(),
            Node::Bin(
                '*',
                Box::new(Node::Col("x".into())),
                Box::new(Node::Num(2.0))
            )
        );
        assert_eq!(parse("50%").unwrap(), Node::Num(0.5));
        assert_eq!(
            parse("−−3").unwrap(),
            Node::Neg(Box::new(Node::Neg(Box::new(Node::Num(3.0)))))
        );
        assert_eq!(
            parse("Avg(a)").unwrap(),
            Node::Call("mean".into(), vec![Node::Col("a".into())])
        );
        assert_eq!(err(""), "it ends too soon");
        assert_eq!(err("1 +"), "it ends too soon");
        assert_eq!(err("(1"), "a bracket isn't closed");
        assert_eq!(err("[a"), "a [ isn't closed with ]");
        assert_eq!(err("[ ]"), "[ ] needs a column name inside");
        assert_eq!(err("1.2.3"), "\"1.2.3\" isn't a number");
        assert_eq!(err("a ? b"), "\"?\" isn't understood there");
        assert_eq!(err("a b"), "\"b\" isn't understood there");
        assert_eq!(err("pow(2)"), "there's no pow( ): use max, min, round, roundup, rounddown, abs, days, adddays, today, rank, mean, highest, lowest or total");
        assert_eq!(err("max(1"), "max( isn't closed with )");
        assert_eq!(err("abs(1, 2)"), "abs( ) takes 1 values");
        assert_eq!(err("Max()"), "Max( ) takes 1 to 20 values");
        assert_eq!(
            err("rank(a, 2)"),
            "rank( )'s second value is a column to group by"
        );
        assert_eq!(
            err("rank(mean(a))"),
            "mean( ) can't be inside another whole-list function"
        );
        assert_eq!(err(&"(".repeat(51)), "it has too many brackets");
        assert_eq!(parse(&"1+".repeat(3_000)), Err(Bad::TooBig));
        let known = vec!["a".to_owned(), "Fruit".to_owned(), "Fruit why".to_owned()];
        let words = vec![("fruit why".to_owned(), "Fruit".to_owned())];
        assert_eq!(
            check_columns(&parse("A + today").unwrap(), &known, &words),
            Ok(())
        );
        assert_eq!(
            check_columns(&parse("b").unwrap(), &known, &words),
            Err("there's no column called b".into())
        );
        assert_eq!(
            check_columns(&parse("[fruit WHY]").unwrap(), &known, &words),
            Err("fruit WHY holds words, not a number, so math can't use it. Use Fruit for the answer's number".into())
        );
    }
}
