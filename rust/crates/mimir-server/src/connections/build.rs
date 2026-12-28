// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! A query made by picking rather than writing SQL, written out in a
//! database's dialect: Go's `dbsource.Build`, byte for byte. Names are
//! quoted where they need it and values are always written as literals, so
//! nothing a person types can change the query's shape.

use std::collections::{HashMap, HashSet};

use crate::text::go_quote;

/// Go's `dbsource.Spec`.
#[derive(Clone, Debug, Default)]
pub struct Spec {
    pub table: String,
    pub columns: Vec<String>,
    pub join: Option<Join>,
    pub filters: Vec<Filter>,
    pub order_by: String,
    pub desc: bool,
    pub limit: i64,
    pub renames: Vec<Rename>,
    pub measures: Vec<Measure>,
}

/// Columns from another table, linked by `column` = `ref`.
#[derive(Clone, Debug, Default)]
pub struct Join {
    pub table: String,
    pub column: String,
    pub r#ref: String,
    pub columns: Vec<String>,
}

#[derive(Clone, Debug, Default)]
pub struct Filter {
    pub column: String,
    pub op: String,
    pub value: String,
    pub unit: String,
}

#[derive(Clone, Debug, Default)]
pub struct Rename {
    pub column: String,
    pub joined: bool,
    pub name: String,
}

#[derive(Clone, Debug, Default)]
pub struct Measure {
    pub r#fn: String,
    pub column: String,
    pub joined: bool,
    pub name: String,
}

/// The longest name a rename or measure can give (`dbsource.MaxName`).
pub const MAX_NAME: usize = 63;

fn too_long(name: &str) -> String {
    format!(
        "{} is too long for a name; keep it to {MAX_NAME} letters",
        go_quote(name)
    )
}

/// Go's `dbsource.Build`; the error is the reason, in words for people.
pub fn build(driver: &str, s: &Spec) -> Result<String, String> {
    if !matches!(driver, "postgres" | "mysql" | "sqlite") {
        return Err("only databases take a query".into());
    }
    if s.table.trim().is_empty() {
        return Err("pick a table".into());
    }
    if s.columns.is_empty()
        && s.join.as_ref().is_none_or(|j| j.columns.is_empty())
        && s.measures.is_empty()
    {
        return Err("pick at least one column".into());
    }
    let q = |name: &str| quote(driver, name);
    let joined = s.join.is_some();
    let col = |c: &str| {
        if joined {
            format!("t.{}", q(c))
        } else {
            q(c)
        }
    };
    let join_col = |c: &str| format!("j.{}", q(c));
    let reference = |c: &str, j: bool| -> Result<String, String> {
        if j {
            if !joined {
                return Err(format!("{c} is from a linked table, but there isn't one"));
            }
            return Ok(join_col(c));
        }
        Ok(col(c))
    };
    let mut renamed: HashMap<String, String> = HashMap::new();
    for r in &s.renames {
        let name = r.name.trim();
        if name.is_empty() || name == r.column {
            continue;
        }
        if name.len() > MAX_NAME {
            return Err(too_long(name));
        }
        let key = if r.joined {
            format!("j.{}", r.column)
        } else {
            r.column.clone()
        };
        renamed.insert(key, name.to_owned());
    }
    // What the query gives back, so no two come out the same.
    let mut out: HashSet<String> = HashSet::new();
    let mut claim = |name: &str| -> Result<(), String> {
        if !out.insert(name.to_lowercase()) {
            return Err(format!(
                "two columns would both be called {}; rename one",
                go_quote(name)
            ));
        }
        Ok(())
    };
    let mut cols: Vec<String> = Vec::new();
    let mut groups: Vec<String> = Vec::new();
    let mut pick = |expr: String,
                    key: &str,
                    plain: &str,
                    claim: &mut dyn FnMut(&str) -> Result<(), String>| {
        groups.push(expr.clone());
        if let Some(name) = renamed.get(key) {
            cols.push(format!("{expr} AS {}", quote_name(driver, name)));
            return claim(name);
        }
        cols.push(expr);
        claim(plain)
    };
    for c in &s.columns {
        pick(col(c), c, c, &mut claim)?;
    }
    if let Some(j) = &s.join {
        for c in &j.columns {
            pick(join_col(c), &format!("j.{c}"), c, &mut claim)?;
        }
    }
    let mut measures: HashSet<String> = HashSet::new();
    for m in &s.measures {
        let expr = measure(m, &reference)?;
        let mut name = m.name.trim().to_owned();
        if name.is_empty() {
            name = measure_name(m);
        }
        if name.len() > MAX_NAME {
            return Err(too_long(&name));
        }
        claim(&name)?;
        cols.push(format!("{expr} AS {}", quote_name(driver, &name)));
        measures.insert(name);
    }
    let mut sb = format!("SELECT {}", cols.join(", "));
    sb.push_str(&format!("\nFROM {}", q(&s.table)));
    if joined {
        sb.push_str(" t");
    }
    if let Some(j) = &s.join {
        if j.table.is_empty() || j.column.is_empty() || j.r#ref.is_empty() {
            return Err("say how the tables link".into());
        }
        sb.push_str(&format!(
            "\nJOIN {} j ON j.{} = t.{}",
            q(&j.table),
            q(&j.r#ref),
            q(&j.column)
        ));
    }
    for (i, f) in s.filters.iter().enumerate() {
        let cond = condition(driver, &col(&f.column), f)?;
        sb.push_str(if i == 0 { "\nWHERE " } else { "\n  AND " });
        sb.push_str(&cond);
    }
    if !s.measures.is_empty() && !groups.is_empty() {
        sb.push_str(&format!("\nGROUP BY {}", groups.join(", ")));
    }
    if !s.order_by.is_empty() {
        if measures.contains(&s.order_by) {
            sb.push_str(&format!("\nORDER BY {}", quote_name(driver, &s.order_by)));
        } else {
            sb.push_str(&format!("\nORDER BY {}", col(&s.order_by)));
        }
        if s.desc {
            sb.push_str(" DESC");
        }
    }
    if s.limit > 0 {
        sb.push_str(&format!("\nLIMIT {}", s.limit));
    }
    Ok(sb)
}

/// The SQL that adds a column up.
fn measure(
    m: &Measure,
    reference: &dyn Fn(&str, bool) -> Result<String, String>,
) -> Result<String, String> {
    let f = match m.r#fn.as_str() {
        "count" | "count_distinct" => "COUNT",
        "sum" => "SUM",
        "avg" => "AVG",
        "min" => "MIN",
        "max" => "MAX",
        _ => return Err("pick how to add the rows up".into()),
    };
    if m.column.trim().is_empty() {
        if m.r#fn == "count" {
            return Ok("COUNT(*)".into());
        }
        return Err("pick a column to add up".into());
    }
    let c = reference(&m.column, m.joined)?;
    if m.r#fn == "count_distinct" {
        return Ok(format!("COUNT(DISTINCT {c})"));
    }
    Ok(format!("{f}({c})"))
}

/// What a measure is called when nobody named it: "sum_amount", "row_count".
fn measure_name(m: &Measure) -> String {
    // Each run of anything but ASCII letters, digits and _ becomes one _.
    let mut c = String::new();
    let mut in_run = false;
    for ch in m.column.chars() {
        if ch.is_ascii_alphanumeric() || ch == '_' {
            c.push(ch);
            in_run = false;
        } else if !in_run {
            c.push('_');
            in_run = true;
        }
    }
    let c = c.to_lowercase();
    if c.is_empty() {
        return "row_count".into();
    }
    format!("{}_{c}", m.r#fn)
}

fn condition(driver: &str, col: &str, f: &Filter) -> Result<String, String> {
    if f.column.trim().is_empty() {
        return Err("a condition needs a column".into());
    }
    match f.op.as_str() {
        "empty" => return Ok(format!("{col} IS NULL")),
        "not_empty" => return Ok(format!("{col} IS NOT NULL")),
        "contains" => {
            return Ok(format!(
                "{col} LIKE {} ESCAPE {}",
                literal(driver, &format!("%{}%", like_escape(&f.value))),
                literal(driver, "\\")
            ))
        }
        "last" => {
            let n = atoi(f.value.trim())
                .filter(|n| *n > 0 && *n <= 100_000)
                .ok_or("give a whole number for how far back")?;
            return Ok(format!("{col} > {}", ago(driver, n, &f.unit)?));
        }
        _ => {}
    }
    let op = match f.op.as_str() {
        "eq" => "=",
        "ne" => "<>",
        "gt" => ">",
        "ge" => ">=",
        "lt" => "<",
        "le" => "<=",
        _ => return Err("pick what the condition checks".into()),
    };
    Ok(format!("{col} {op} {}", value(driver, &f.value)))
}

/// Go's `strconv.Atoi`: an optional sign and decimal digits.
fn atoi(s: &str) -> Option<i64> {
    let digits = s.strip_prefix(['+', '-']).unwrap_or(s);
    if digits.is_empty() || !digits.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    s.parse().ok()
}

/// The moment `n` units before now, in the driver's dialect.
pub(super) fn ago(driver: &str, n: i64, unit: &str) -> Result<String, String> {
    let u = match unit {
        "days" => "day",
        "months" => "month",
        "years" => "year",
        _ => return Err("pick days, months or years".into()),
    };
    Ok(match driver {
        "mysql" => format!("NOW() - INTERVAL {n} {}", u.to_uppercase()),
        "sqlite" => format!("datetime('now', '-{n} {u}s')"),
        _ => format!("now() - interval '{n} {u}s'"),
    })
}

/// Whether `v` is `-?[0-9]+(\.[0-9]+)?`.
fn is_number(v: &str) -> bool {
    let v = v.strip_prefix('-').unwrap_or(v);
    let (whole, frac) = match v.split_once('.') {
        Some((w, f)) => (w, Some(f)),
        None => (v, None),
    };
    let digits = |s: &str| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit());
    digits(whole) && frac.is_none_or(digits)
}

/// What a person typed as a literal: a number stays one, anything else is
/// a quoted string.
fn value(driver: &str, v: &str) -> String {
    let v = v.trim();
    if is_number(v) {
        return v.to_owned();
    }
    literal(driver, v)
}

/// A string quoted for SQL. MySQL reads backslashes in a string as escapes
/// by default, so there they are doubled too.
fn literal(driver: &str, s: &str) -> String {
    let s = if driver == "mysql" {
        s.replace('\\', "\\\\")
    } else {
        s.to_owned()
    };
    format!("'{}'", s.replace('\'', "''"))
}

fn like_escape(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for ch in s.chars() {
        match ch {
            '\\' => out.push_str("\\\\"),
            '%' => out.push_str("\\%"),
            '_' => out.push_str("\\_"),
            c => out.push(c),
        }
    }
    out
}

/// Words that can't be a bare name in a query.
const RESERVED: &[&str] = &[
    "all",
    "and",
    "as",
    "asc",
    "between",
    "by",
    "case",
    "check",
    "column",
    "create",
    "default",
    "desc",
    "distinct",
    "else",
    "end",
    "from",
    "group",
    "having",
    "in",
    "index",
    "inner",
    "is",
    "join",
    "key",
    "left",
    "like",
    "limit",
    "not",
    "null",
    "offset",
    "on",
    "or",
    "order",
    "outer",
    "primary",
    "right",
    "select",
    "table",
    "then",
    "to",
    "union",
    "user",
    "using",
    "when",
    "where",
    "with",
    "rows",
    "row",
    "rank",
    "range",
    "groups",
    "window",
    "over",
    "partition",
    "values",
    "current",
    "interval",
    "natural",
    "cross",
];

/// Go's `dbsource.Quote`: a table or column name, quoted only when it needs
/// it; "schema.table" part by part.
pub fn quote(driver: &str, name: &str) -> String {
    name.split('.')
        .map(|p| quote_name(driver, p))
        .collect::<Vec<_>>()
        .join(".")
}

/// Go's `dbsource.QuoteName`: one name, a dot in it part of the name.
pub fn quote_name(driver: &str, name: &str) -> String {
    let plain = name
        .bytes()
        .next()
        .is_some_and(|b| b.is_ascii_lowercase() || b == b'_')
        && name
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_');
    if plain && !RESERVED.contains(&name) {
        return name.to_owned();
    }
    if driver == "mysql" {
        return format!("`{}`", name.replace('`', "``"));
    }
    format!("\"{}\"", name.replace('"', "\"\""))
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::panic)]
mod tests {
    use super::*;
    use serde_json::Value;

    fn strs(v: &Value) -> Vec<String> {
        v.as_array()
            .map(|a| {
                a.iter()
                    .map(|s| s.as_str().unwrap_or("").to_owned())
                    .collect()
            })
            .unwrap_or_default()
    }

    fn s(v: &Value) -> String {
        v.as_str().unwrap_or("").to_owned()
    }

    fn spec(v: &Value) -> Spec {
        Spec {
            table: s(&v["Table"]),
            columns: strs(&v["Columns"]),
            join: v["Join"].as_object().map(|_| Join {
                table: s(&v["Join"]["Table"]),
                column: s(&v["Join"]["Column"]),
                r#ref: s(&v["Join"]["Ref"]),
                columns: strs(&v["Join"]["Columns"]),
            }),
            filters: v["Filters"]
                .as_array()
                .into_iter()
                .flatten()
                .map(|f| Filter {
                    column: s(&f["Column"]),
                    op: s(&f["Op"]),
                    value: s(&f["Value"]),
                    unit: s(&f["Unit"]),
                })
                .collect(),
            order_by: s(&v["OrderBy"]),
            desc: v["Desc"].as_bool().unwrap_or(false),
            limit: v["Limit"].as_i64().unwrap_or(0),
            renames: v["Renames"]
                .as_array()
                .into_iter()
                .flatten()
                .map(|r| Rename {
                    column: s(&r["Column"]),
                    joined: r["Joined"].as_bool().unwrap_or(false),
                    name: s(&r["Name"]),
                })
                .collect(),
            measures: v["Measures"]
                .as_array()
                .into_iter()
                .flatten()
                .map(|m| Measure {
                    r#fn: s(&m["Fn"]),
                    column: s(&m["Column"]),
                    joined: m["Joined"].as_bool().unwrap_or(false),
                    name: s(&m["Name"]),
                })
                .collect(),
        }
    }

    /// testdata/build.json holds the Go code's own answers.
    #[test]
    fn writes_queries_as_go() {
        let cases: Vec<Value> =
            serde_json::from_str(include_str!("../../testdata/build.json")).unwrap();
        assert!(cases.len() > 100);
        for c in &cases {
            let driver = s(&c["Driver"]);
            let got = build(&driver, &spec(&c["Spec"]));
            let want = match s(&c["err"]) {
                e if e.is_empty() => Ok(s(&c["query"])),
                e => Err(e),
            };
            assert_eq!(got, want, "{driver} {}", c["Spec"]);
        }
    }
}
