// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! Checking a query: how the database means to run it, from its own
//! EXPLAIN, and how to make it faster. Go's `dbsource.Explain` and
//! `dbsource.Advise` (internal/dbsource/explain.go and advice.go), with the
//! same patterns and the same words.

use std::collections::{HashMap, HashSet};
use std::sync::LazyLock;
use std::time::Duration;

use regex::Regex;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::build::{ago, quote};
use super::conns::REMOTE;
use super::fetch::{self, first_word};
use super::own::OwnDatabase;
use super::source::{Column, Failure, Table};
use crate::workers::remote;

/// How a database means to run a query. Go's `dbsource.Plan`.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "PascalCase", default)]
pub struct Plan {
    /// About how many rows the database reads and gives back; -1 unknown.
    pub rows_read: i64,
    pub rows_out: i64,
    #[serde(deserialize_with = "remote::list")]
    pub steps: Vec<Step>,
}

/// One part of a plan. Go's `dbsource.Step`.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "PascalCase", default)]
pub struct Step {
    /// "scan", "index", "join", "sort", "group" or "other".
    pub kind: String,
    pub table: String,
    pub rows: i64,
    #[serde(deserialize_with = "remote::list")]
    pub columns: Vec<String>,
}

/// One way to make a query faster. Go's `dbsource.Tip`.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Tip {
    pub level: String,
    pub kind: String,
    pub title: String,
    pub why: String,
    pub sql: String,
    pub query: String,
}

/// What `advise` looks at. Go's `dbsource.Advice`.
pub struct Advice<'a> {
    pub driver: &'a str,
    pub query: &'a str,
    pub plan: &'a Plan,
    pub tables: &'a [Table],
    pub target: &'a str,
    pub keep_learning: bool,
}

/// Go's `MaxRows`: the most rows a model learns from at once.
const MAX_ROWS: i64 = 1_000_000;
/// The sizes where reading a whole table starts to matter.
const BIG_TABLE: i64 = 100_000;
const SOME_TABLE: i64 = 10_000;
/// How long the plan may take: Go's `run` bound.
const EXPLAIN_TIMEOUT: Duration = Duration::from_secs(5 * 60);

/// A Go (RE2) pattern: `\b` there is an ASCII word boundary.
fn re(p: &str) -> Regex {
    #[allow(clippy::expect_used)]
    Regex::new(&p.replace(r"\b", r"(?-u:\b)")).expect("a fixed pattern")
}

static WORD: LazyLock<Regex> = LazyLock::new(|| re(r"[A-Za-z_][A-Za-z0-9_]*"));
static TABLE_WORD: LazyLock<Regex> = LazyLock::new(|| re(r"[A-Za-z_][A-Za-z0-9_.]*"));
static TABLE_OF: LazyLock<Regex> = LazyLock::new(|| re(r"\b([A-Za-z_][A-Za-z0-9_]*)\.[A-Za-z_]"));
static SELECT_STAR: LazyLock<Regex> =
    LazyLock::new(|| re(r"(?is)^\s*select\s+(distinct\s+)?\*\s+from\s"));
static HAS_LIMIT: LazyLock<Regex> = LazyLock::new(|| re(r"(?i)\blimit\s+\d+"));
static HAS_WHERE: LazyLock<Regex> = LazyLock::new(|| re(r"(?i)\bwhere\b"));
static TAIL_CLAUSE: LazyLock<Regex> =
    LazyLock::new(|| re(r"(?i)\b(group\s+by|order\s+by|limit|having|union)\b"));
static ORDER_BY: LazyLock<Regex> = LazyLock::new(|| re(r"(?i)\border\s+by\b"));
static NOT_NAME: LazyLock<Regex> = LazyLock::new(|| re(r"[^A-Za-z0-9_]+"));

fn bad(msg: &str) -> Failure {
    Failure::Bad(msg.to_owned())
}

/// Go's `Explain`: plans the query without running it.
pub async fn explain(
    driver: &str,
    dsn: &str,
    own: Option<&OwnDatabase>,
    query: &str,
    tables: &[Table],
) -> Result<Plan, Failure> {
    if driver == REMOTE {
        return remote::explain(dsn, query, tables).await;
    }
    let query = query.trim().trim_end_matches([';', ' ', '\n', '\t']);
    if query.is_empty() {
        return Err(bad("the query is empty"));
    }
    let first = first_word(query).to_lowercase();
    if first != "select" && first != "with" && first != "values" {
        return Err(bad("only a SELECT can be checked"));
    }
    let stmt = match driver {
        "postgres" => format!("EXPLAIN (FORMAT JSON) {query}"),
        "mysql" => format!("EXPLAIN FORMAT=JSON {query}"),
        "sqlite" => return Err(Failure::NotHere("driver sqlite".into())),
        _ => return Err(bad("only database queries have a plan")),
    };
    let r = fetch::run(driver, dsn, own, &stmt, 10_000, 1, EXPLAIN_TIMEOUT).await?;
    let doc = r.rows.first().and_then(|row| row.first());
    let Some(doc) = doc else {
        return Err(bad("the database gave no plan"));
    };
    let mut p = match driver {
        "postgres" => postgres_plan(doc)?,
        _ => mysql_plan(doc)?,
    };
    fill(&mut p, tables);
    Ok(p)
}

/// Go's `Table.Column`: a column by name, case aside.
fn column<'a>(t: &'a Table, name: &str) -> Option<&'a Column> {
    t.columns.iter().find(|c| equal_fold(&c.name, name))
}

fn equal_fold(a: &str, b: &str) -> bool {
    a.eq_ignore_ascii_case(b) || a.to_lowercase() == b.to_lowercase()
}

/// Go's `fill`: what the plan leaves out, from what the catalog knows.
fn fill(p: &mut Plan, tables: &[Table]) {
    let mut by_name: HashMap<String, &Table> = HashMap::new();
    for t in tables {
        by_name.insert(t.name.to_lowercase(), t);
        if let Some((_, n)) = t.name.split_once('.') {
            by_name.insert(n.to_lowercase(), t);
        }
    }
    let mut read = 0i64;
    let mut known = false;
    for s in &mut p.steps {
        if let Some(t) = by_name.get(&s.table.to_lowercase()) {
            s.table = t.name.clone();
            if s.kind == "scan" && t.rows >= 0 {
                s.rows = t.rows;
            }
            s.columns = columns_in(&s.columns, t);
        }
        if !s.table.is_empty() && s.rows >= 0 {
            read += s.rows;
            known = true;
        }
    }
    if p.rows_read < 0 && known {
        p.rows_read = read;
    }
}

/// Go's `columnsIn`: the names in conditions that are columns of t, once
/// each, in order.
fn columns_in(conds: &[String], t: &Table) -> Vec<String> {
    let mut out = Vec::new();
    let mut seen = HashSet::new();
    for cond in conds {
        for w in WORD.find_iter(cond) {
            if let Some(c) = column(t, w.as_str()) {
                if seen.insert(c.name.clone()) {
                    out.push(c.name.clone());
                }
            }
        }
    }
    out
}

fn postgres_plan(doc: &str) -> Result<Plan, Failure> {
    let v: Value = serde_json::from_str(doc).map_err(|_| bad("couldn't read the plan"))?;
    // Go reads `[]struct{ Plan map[string]any }`: anything else is unreadable.
    let Some(list) = v.as_array() else {
        return Err(bad("couldn't read the plan"));
    };
    let Some(first) = list.first() else {
        return Err(bad("couldn't read the plan"));
    };
    if !first.is_object() {
        return Err(bad("couldn't read the plan"));
    }
    let root = match first.get("Plan") {
        Some(Value::Object(m)) => Some(m),
        None | Some(Value::Null) => None,
        Some(_) => return Err(bad("couldn't read the plan")),
    };
    let empty = serde_json::Map::new();
    let root = root.unwrap_or(&empty);
    let mut p = Plan {
        rows_read: -1,
        rows_out: num(root.get("Plan Rows")),
        steps: Vec::new(),
    };
    walk_pg(root, &mut p);
    table_of(&mut p);
    Ok(p)
}

fn walk_pg(n: &serde_json::Map<String, Value>, p: &mut Plan) {
    let s = |k: &str| n.get(k).and_then(Value::as_str).unwrap_or("");
    let typ = s("Node Type");
    let mut rel = s("Relation Name").to_owned();
    let schema = s("Schema");
    if !schema.is_empty() && schema != "public" && !rel.is_empty() {
        rel = format!("{schema}.{rel}");
    }
    let conds = strs(
        n,
        &[
            "Filter",
            "Index Cond",
            "Recheck Cond",
            "Hash Cond",
            "Merge Cond",
            "Join Filter",
        ],
    );
    let rows = num(n.get("Plan Rows"));
    let step = |kind: &str, table: String, columns: Vec<String>| Step {
        kind: kind.to_owned(),
        table,
        rows,
        columns,
    };
    if typ == "Seq Scan" {
        p.steps.push(step("scan", rel, conds));
    } else if typ.contains("Index") || typ == "Bitmap Heap Scan" {
        if !rel.is_empty() {
            p.steps.push(step("index", rel, conds));
        }
    } else if typ == "Hash Join" || typ == "Merge Join" || typ == "Nested Loop" {
        p.steps.push(step("join", String::new(), conds));
    } else if typ == "Sort" || typ == "Incremental Sort" {
        let keys = match n.get("Sort Key") {
            Some(Value::Array(a)) => a
                .iter()
                .filter_map(|k| k.as_str().map(str::to_owned))
                .collect(),
            _ => Vec::new(),
        };
        p.steps.push(step("sort", String::new(), keys));
    } else if typ == "Aggregate" || typ == "HashAggregate" || typ == "GroupAggregate" {
        p.steps.push(step("group", String::new(), Vec::new()));
    }
    if let Some(Value::Array(kids)) = n.get("Plans") {
        for k in kids {
            if let Value::Object(m) = k {
                walk_pg(m, p);
            }
        }
    }
}

fn mysql_plan(doc: &str) -> Result<Plan, Failure> {
    let v: Value = serde_json::from_str(doc).map_err(|_| bad("couldn't read the plan"))?;
    if !v.is_object() && !v.is_null() {
        return Err(bad("couldn't read the plan"));
    }
    let mut p = Plan {
        rows_read: -1,
        rows_out: -1,
        steps: Vec::new(),
    };
    walk_my(&v, &mut p);
    Ok(p)
}

fn walk_my(v: &Value, p: &mut Plan) {
    match v {
        Value::Object(x) => {
            if let Some(Value::String(name)) = x.get("table_name") {
                let access = x.get("access_type").and_then(Value::as_str).unwrap_or("");
                let kind = if access == "ALL" || access == "index" {
                    "scan"
                } else {
                    "index"
                };
                p.steps.push(Step {
                    kind: kind.to_owned(),
                    table: name.clone(),
                    rows: num(x.get("rows_examined_per_scan")),
                    columns: strs(x, &["attached_condition", "ref"]),
                });
                p.rows_out = num(x.get("rows_produced_per_join"));
            }
            if x.get("using_filesort").and_then(Value::as_bool) == Some(true) {
                p.steps.push(Step {
                    kind: "sort".into(),
                    rows: -1,
                    ..Step::default()
                });
            }
            let mut keys: Vec<&String> = x.keys().collect();
            keys.sort();
            for k in keys {
                if let Some(it) = x.get(k) {
                    walk_my(it, p);
                }
            }
        }
        Value::Array(a) => {
            for it in a {
                walk_my(it, p);
            }
        }
        _ => {}
    }
}

/// Go's `tableOf`: a join or sort step gets the table its first column
/// names, as "t.col" does.
fn table_of(p: &mut Plan) {
    for s in &mut p.steps {
        if !s.table.is_empty() {
            continue;
        }
        let Some(first) = s.columns.first() else {
            continue;
        };
        if let Some(m) = TABLE_OF.captures(first).and_then(|c| c.get(1)) {
            s.table = m.as_str().to_owned();
        }
    }
}

fn strs(n: &serde_json::Map<String, Value>, keys: &[&str]) -> Vec<String> {
    let mut out = Vec::new();
    for k in keys {
        match n.get(*k) {
            Some(Value::String(s)) => out.push(s.clone()),
            Some(Value::Array(a)) => {
                out.extend(a.iter().filter_map(|x| x.as_str().map(str::to_owned)))
            }
            _ => {}
        }
    }
    out
}

/// Go's `num`: a JSON number or a number in a string, rounded; -1 else.
fn num(v: Option<&Value>) -> i64 {
    let f = match v {
        Some(Value::Number(n)) => n.as_f64(),
        Some(Value::String(s)) => go_parse_float(s),
        _ => None,
    };
    match f {
        Some(f) => f.round() as i64,
        None => -1,
    }
}

/// Go's `strconv.ParseFloat` for what a plan holds: digits, a sign, a
/// point, an exponent, and Inf or NaN.
fn go_parse_float(s: &str) -> Option<f64> {
    s.parse::<f64>().ok()
}

/// Go's `Advise`: indexes for whole-table reads and sorts, naming columns
/// instead of *, reading fewer rows, and leaving out rows with no answer.
/// The biggest wins come first.
pub fn advise(a: &Advice) -> Vec<Tip> {
    let mut big = Vec::new();
    let mut small = Vec::new();
    let mut add = |t: Tip| {
        if t.level == "big" {
            big.push(t);
        } else {
            small.push(t);
        }
    };
    let used = tables_in(a.query, a.tables);
    let mut indexed: HashSet<String> = HashSet::new();
    let mut tip_for = |add: &mut dyn FnMut(Tip), t: &Table, c: &Column, why: String| {
        let key = format!("{}.{}", t.name, c.name);
        if indexed.contains(&key) || c.indexed {
            return;
        }
        indexed.insert(key);
        let level = if t.rows >= BIG_TABLE { "big" } else { "small" };
        add(Tip {
            level: level.into(),
            kind: "index".into(),
            title: format!("Add an index on {}", c.name),
            why,
            sql: index_sql(a.driver, &t.name, &c.name),
            query: String::new(),
        });
    };

    // Whole-table reads to find a few rows. A plan that doesn't say what
    // a scan filters on leaves it to the query's own WHERE.
    for s in &a.plan.steps {
        if s.kind != "scan" || s.rows < SOME_TABLE {
            continue;
        }
        let Some(t) = find(a.tables, &s.table) else {
            continue;
        };
        let cols = if s.columns.is_empty() {
            columns_in(&[where_of(a.query).to_owned()], t)
        } else {
            s.columns.clone()
        };
        for name in &cols {
            if let Some(c) = column(t, name) {
                if !c.indexed {
                    let why = format!(
                        "To find the rows it needs, the database reads all {} rows of {}. With an index on {} it reads only those.",
                        count(t.rows),
                        t.name,
                        c.name
                    );
                    tip_for(&mut add, t, c, why);
                    break;
                }
            }
        }
    }
    // Sorting many rows.
    for s in &a.plan.steps {
        if s.kind != "sort" {
            continue;
        }
        let mut keys = s.columns.clone();
        if keys.is_empty() {
            if let Some(m) = ORDER_BY.find(a.query) {
                keys = a.query[m.end()..].split(',').map(str::to_owned).collect();
            }
        }
        for key in &keys {
            if let Some((t, c)) = column_of(key, &used) {
                if t.rows >= BIG_TABLE {
                    let why = format!(
                        "Sorting {} rows by {} takes a while. An index keeps them in order already.",
                        count(t.rows),
                        c.name
                    );
                    tip_for(&mut add, t, c, why);
                    break;
                }
            }
        }
    }
    // Links between tables with no index on the linking column.
    for t in &used {
        for c in &t.columns {
            if c.ref_table.is_empty() || c.indexed || t.rows < SOME_TABLE {
                continue;
            }
            if find(&used, &c.ref_table).is_none() {
                continue;
            }
            let level = if t.rows >= BIG_TABLE { "big" } else { "small" };
            let key = format!("{}.{}", t.name, c.name);
            if indexed.contains(&key) {
                continue;
            }
            indexed.insert(key);
            add(Tip {
                level: level.into(),
                kind: "index".into(),
                title: format!("Index the link to {}", c.ref_table),
                why: format!(
                    "{} links to {} by {}, which has no index, so each link is looked up the slow way.",
                    t.name, c.ref_table, c.name
                ),
                sql: index_sql(a.driver, &t.name, &c.name),
                query: String::new(),
            });
        }
    }
    // SELECT *.
    if let [t] = used.as_slice() {
        if SELECT_STAR.is_match(a.query) {
            let large: Vec<&str> = t
                .columns
                .iter()
                .filter(|c| c.large)
                .map(|c| c.name.as_str())
                .collect();
            let mut tip = Tip {
                level: "small".into(),
                kind: "columns".into(),
                title: format!("SELECT * reads all {} columns", t.columns.len()),
                why: "Name only the columns the model learns from, plus the answer.".into(),
                ..Tip::default()
            };
            if !large.is_empty() {
                tip.level = "big".into();
                tip.why.push_str(&format!(
                    " {} {} long text, slow to send and rarely useful.",
                    large.join(", "),
                    if large.len() == 1 { "is" } else { "are" }
                ));
                let keep: Vec<String> = t
                    .columns
                    .iter()
                    .filter(|c| !c.large)
                    .map(|c| quote(a.driver, &c.name))
                    .collect();
                if keep.len() >= 2 {
                    let with = format!("SELECT {} FROM ", keep.join(", "));
                    tip.query = SELECT_STAR.replace_all(a.query, with.as_str()).into_owned();
                }
            }
            add(tip);
        }
    }
    // More rows than a model learns from at once.
    if !HAS_LIMIT.is_match(a.query) && a.plan.rows_out > MAX_ROWS {
        add(Tip {
            level: "small".into(),
            kind: "limit".into(),
            title: "mimir learns from a sample of these rows".into(),
            why: format!(
                "The query gives about {} rows, more than a model learns from at once. mimir reads them all and keeps up to a million that stand for the rest: each answer in its share, or whole histories. Leave out columns the model doesn't need, so more rows fit.",
                count(a.plan.rows_out)
            ),
            ..Tip::default()
        });
    }
    // Rows with no answer.
    if !a.target.is_empty() {
        if let Some((_, c)) = column_of(a.target, &used) {
            let not_null = re(&format!(
                r"(?i)\b{}\b\s+is\s+not\s+null",
                regex::escape(&c.name)
            ));
            if c.nullable && !not_null.is_match(a.query) {
                add(Tip {
                    level: "small".into(),
                    kind: "answer".into(),
                    title: "Your answer column can be empty".into(),
                    why: format!(
                        "Rows where {} is empty can't teach anything. Leave them out.",
                        c.name
                    ),
                    query: add_condition(
                        a.query,
                        &format!("{} IS NOT NULL", quote(a.driver, &c.name)),
                    ),
                    ..Tip::default()
                });
            }
        }
    }
    // Keep learning reads every row each time.
    if a.keep_learning {
        if let Some(t) = used.first() {
            for c in &t.columns {
                if c.kind != "time" || t.rows < BIG_TABLE {
                    continue;
                }
                let named = re(&format!(r"(?i)\b{}\b", regex::escape(&c.name)));
                if named.is_match(tail_of(a.query)) {
                    break;
                }
                let since = ago(a.driver, 12, "months").unwrap_or_default();
                let cond = format!("{} > {since}", quote(a.driver, &c.name));
                add(Tip {
                    level: "big".into(),
                    kind: "recent".into(),
                    title: "Keep learning can read only recent rows".into(),
                    why: format!(
                        "Each time it keeps learning, it reads all {} rows again. Keeping to the last 12 months by {} reads far fewer.",
                        count(t.rows),
                        c.name
                    ),
                    query: add_condition(a.query, &cond),
                    ..Tip::default()
                });
                break;
            }
        }
    }
    let mut tips = big;
    tips.append(&mut small);
    if tips.is_empty() {
        tips.push(Tip {
            level: "ok".into(),
            title: "Nothing slow found".into(),
            why: "The database finds these rows without reading more than it needs.".into(),
            ..Tip::default()
        });
    }
    tips
}

/// Go's `tailOf`: the query from its WHERE on.
fn tail_of(q: &str) -> &str {
    HAS_WHERE.find(q).map_or("", |m| &q[m.start()..])
}

/// Go's `whereOf`: the query's WHERE clause alone.
fn where_of(q: &str) -> &str {
    let t = tail_of(q);
    TAIL_CLAUSE.find(t).map_or(t, |m| &t[..m.start()])
}

/// Go's `addCondition`: cond added to the query's WHERE, before any GROUP
/// BY, ORDER BY or LIMIT; "" when the query is too involved to change.
fn add_condition(q: &str, cond: &str) -> String {
    let q = q.trim().trim_end_matches(';');
    let lower = q.to_lowercase();
    if lower.contains(" union ") || lower.matches("select").count() > 1 {
        return String::new();
    }
    let (head, tail) = match TAIL_CLAUSE.find(q) {
        Some(m) => (
            q[..m.start()].trim_end_matches([' ', '\n', '\t']),
            format!("\n{}", &q[m.start()..]),
        ),
        None => (q, String::new()),
    };
    if HAS_WHERE.is_match(head) {
        format!("{head}\n  AND {cond}{tail}")
    } else {
        format!("{head}\nWHERE {cond}{tail}")
    }
}

/// Go's `tablesIn`: the tables a query names, in catalog order.
fn tables_in<'a>(q: &str, tables: &'a [Table]) -> Vec<&'a Table> {
    let words: HashSet<String> = TABLE_WORD
        .find_iter(q)
        .map(|m| m.as_str().to_lowercase())
        .collect();
    tables
        .iter()
        .filter(|t| {
            let name = t.name.to_lowercase();
            let bare = name.split_once('.').map_or("", |(_, b)| b);
            words.contains(&name) || (!bare.is_empty() && words.contains(bare))
        })
        .collect()
}

/// Go's `columnOf`: "col" or "alias.col DESC" among the tables.
fn column_of<'a>(r: &str, tables: &[&'a Table]) -> Option<(&'a Table, &'a Column)> {
    let r = r.trim_matches(|c| matches!(c, '(' | ')' | ' '));
    let r = r.split_whitespace().next()?;
    let r = r.rsplit_once('.').map_or(r, |(_, after)| after);
    let r = r.trim_matches(|c| c == '"' || c == '`');
    tables.iter().find_map(|t| column(t, r).map(|c| (*t, c)))
}

/// Go's `find`: a table by its name or its name without the schema.
fn find<'a, T: std::borrow::Borrow<Table>>(tables: &'a [T], name: &str) -> Option<&'a Table> {
    tables.iter().map(|t| t.borrow()).find(|t| {
        equal_fold(&t.name, name)
            || t.name
                .split_once('.')
                .is_some_and(|(_, bare)| equal_fold(bare, name))
    })
}

/// Go's `indexSQL`: a CREATE INDEX for the driver.
fn index_sql(driver: &str, table: &str, column: &str) -> String {
    let base = table.split_once('.').map_or(table, |(_, b)| b);
    let mut name = NOT_NAME
        .replace_all(&format!("{base}_{column}"), "_")
        .to_lowercase();
    name.truncate(60);
    // Builds without locking the table against writes.
    let how = if driver == "postgres" {
        "CONCURRENTLY "
    } else {
        ""
    };
    format!(
        "CREATE INDEX {how}{name} ON {} ({});",
        quote(driver, table),
        quote(driver, column)
    )
}

/// Go's `count`: a row count the way people say it.
fn count(n: i64) -> String {
    if n >= 1_000_000 {
        let s = format!("{:.1}", n as f64 / 1e6);
        format!("{} million", s.strip_suffix(".0").unwrap_or(&s))
    } else if n >= 10_000 {
        format!("{},{:03}", n / 1000, n % 1000)
    } else {
        n.to_string()
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::panic)]
mod tests {
    use super::*;

    #[test]
    fn counts_as_people_say_them() {
        assert_eq!(count(950), "950");
        assert_eq!(count(12_345), "12,345");
        assert_eq!(count(1_000_000), "1 million");
        assert_eq!(count(2_450_000), "2.5 million");
    }

    #[test]
    fn conditions_go_before_the_tail() {
        assert_eq!(
            add_condition("select a from t order by a;", "a IS NOT NULL"),
            "select a from t\nWHERE a IS NOT NULL\norder by a"
        );
        assert_eq!(
            add_condition("select a from t where b > 1 limit 5", "a IS NOT NULL"),
            "select a from t where b > 1\n  AND a IS NOT NULL\nlimit 5"
        );
        assert_eq!(add_condition("select 1 union select 2", "x"), "");
    }
}
