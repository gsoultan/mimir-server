// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! Rows read from a web API: the connection says where it is and how to sign
//! in, the query is the path to call, and the answer, JSON or CSV, is turned
//! into rows.
//!
//! An API on a private network is a fair thing to read, a cloud's metadata
//! service is not. An answer is held whole, at most [`MAX_BYTES`] of it, and
//! its rows are made from it a few at a time: together they would take many
//! times as much.

use std::collections::{BTreeMap, HashMap};
use std::time::Duration;

use base64::Engine;
use kinetio_http::client::Proxies;
use serde_json::Value;

use super::conns::{check_api, Api};
use super::fetch::{few_columns, too_many_columns, weight, BATCH_BYTES, MAX_COLUMNS};
use super::json::{find_rows, Json, Objects, DEEPEST_NAMES, LONGEST_NAME};
use super::source::Failure;
use super::Settings;
use crate::csv;
use crate::datasets::tidy;
use crate::files;
use crate::gourl::{self, Mode};
use crate::outbound::http::{self, Client, Request};
use crate::outbound::Reach;

/// The driver name for rows read from a web API.
pub const DRIVER: &str = "webapi";

/// The largest answer read.
pub const MAX_BYTES: usize = 64 << 20;

/// The most rows taken from an answer.
pub const MAX_ROWS: usize = 1_000_000;

/// How long a call may take, its answer read.
const TIMEOUT: Duration = Duration::from_secs(2 * 60);

/// An answer that rows are read from.
#[derive(Debug, Default)]
pub struct Answer {
    pub columns: Vec<String>,
    /// How many rows there are.
    pub rows: usize,
    /// Where in a JSON answer the rows were, as `data.items`; "" for the
    /// answer itself.
    pub found: String,
    body: Vec<u8>,
    form: Form,
    /// Where in the body the next row begins, and how many there are from
    /// there on.
    at: usize,
    left: usize,
}

/// How an answer writes its rows.
#[derive(Debug)]
enum Form {
    /// As objects, with the place of each column by its name.
    Json(HashMap<String, usize>),
    /// As lines, and how many columns they have.
    Csv(usize),
}

impl Default for Form {
    fn default() -> Form {
        Form::Csv(0)
    }
}

/// `dbsource.ParseAPI`: a connection as it is kept.
pub fn parse(s: &str) -> Result<Api, String> {
    let broken = || "the web API connection isn't valid".to_owned();
    let v: Value = serde_json::from_str(s).map_err(|_| broken())?;
    if !v.is_object() && !v.is_null() {
        return Err(broken());
    }
    let text = |v: Option<&Value>| match v {
        None | Some(Value::Null) => Ok(String::new()),
        Some(Value::String(s)) => Ok(s.clone()),
        Some(_) => Err(broken()),
    };
    let mut headers = HashMap::new();
    match v.get("headers") {
        None | Some(Value::Null) => {}
        Some(Value::Object(set)) => {
            for (name, value) in set {
                headers.insert(name.clone(), text(Some(value))?);
            }
        }
        Some(_) => return Err(broken()),
    }
    Ok(Api {
        address: text(v.get("address"))?,
        auth: text(v.get("auth"))?,
        key_in: text(v.get("key_in"))?,
        key_name: text(v.get("key_name"))?,
        username: text(v.get("username"))?,
        secret: text(v.get("secret"))?,
        headers,
    })
}

/// Reads up to `limit` rows from `path` of the API `dsn` describes, wanting
/// at least `need` columns.
pub async fn fetch(dsn: &str, path: &str, limit: usize, need: usize) -> Result<Answer, Failure> {
    let api = parse(dsn).map_err(Failure::Bad)?;
    let (body, kind) = call(&api, path).await.map_err(Failure::Bad)?;
    let answer = files::work(body.len(), move || rows(body, &kind, limit))
        .await
        .map_err(Failure::Bad)?;
    if answer.columns.len() < need {
        return Err(few_columns());
    }
    if answer.columns.len() > MAX_COLUMNS {
        return Err(too_many_columns());
    }
    Ok(answer)
}

/// `APIConn.Check`: what is wrong with the connection, in words for people.
fn check(api: &Api) -> Result<(), String> {
    let settings = Settings {
        address: api.address.clone(),
        auth: api.auth.clone(),
        key_in: api.key_in.clone(),
        key_name: api.key_name.clone(),
        username: api.username.clone(),
        headers: api.headers.clone(),
        ..Settings::default()
    };
    check_api(&settings, &api.secret)
}

/// Joins the connection's address and a path into the address to call. The
/// path stays under the address: a whole address, which could be another
/// server's, is refused.
fn target(api: &Api, path: &str) -> Result<String, String> {
    let address = api.address.trim();
    let base = gourl::parse(address)?;
    let path = path.trim();
    if path.contains("://") || path.starts_with("//") {
        return Err("give a path like /orders, not a whole address".to_owned());
    }
    let (path, query) = path.split_once('?').unwrap_or((path, ""));
    let whole = if path.is_empty() {
        gourl::escape(&base.path, Mode::Path)
    } else {
        let folder = base.path.strip_suffix('/').unwrap_or(&base.path);
        let path = path.strip_prefix('/').unwrap_or(path);
        gourl::escape(&format!("{folder}/{path}"), Mode::Path)
    };
    let mut values: BTreeMap<String, Vec<String>> = BTreeMap::new();
    for (name, value) in base.query() {
        values.entry(name).or_default().push(value);
    }
    let mut extra: BTreeMap<String, Vec<String>> = BTreeMap::new();
    for (name, value) in
        strict_query(query).ok_or_else(|| "the path's ?... part isn't valid".to_owned())?
    {
        extra.entry(name).or_default().push(value);
    }
    values.extend(extra);
    if api.auth == "key" && api.key_in == "query" {
        values.insert(api.key_name.clone(), vec![api.secret.clone()]);
    }
    let query: Vec<String> = values
        .iter()
        .flat_map(|(name, set)| {
            let name = gourl::query_escape(name);
            set.iter()
                .map(move |value| format!("{name}={}", gourl::query_escape(value)))
        })
        .collect();
    let mark = if query.is_empty() { "" } else { "?" };
    Ok(format!(
        "{}://{}{whole}{mark}{}",
        base.scheme,
        base.host,
        query.join("&")
    ))
}

/// The pairs, or `None` when one isn't well formed.
fn strict_query(query: &str) -> Option<Vec<(String, String)>> {
    query
        .split('&')
        .filter(|pair| !pair.is_empty())
        .map(|pair| {
            if pair.contains(';') {
                return None;
            }
            let (name, value) = pair.split_once('=').unwrap_or((pair, ""));
            Some((
                gourl::query_unescape(name).ok()?,
                gourl::query_unescape(value).ok()?,
            ))
        })
        .collect()
}

/// The headers a call carries. A later one takes the place of one of the
/// same name, as setting a header does.
fn headers(api: &Api) -> Vec<(String, String)> {
    let mut out: Vec<(String, String)> = Vec::new();
    let mut set = |name: &str, value: String| {
        out.retain(|(n, _)| !n.eq_ignore_ascii_case(name));
        out.push((name.to_owned(), value));
    };
    set(
        "Accept",
        "application/json, text/csv;q=0.9, */*;q=0.5".to_owned(),
    );
    set("User-Agent", "mimir-server".to_owned());
    let mut own: Vec<(&String, &String)> = api.headers.iter().collect();
    own.sort();
    for (name, value) in own {
        set(name, value.trim().to_owned());
    }
    match api.auth.as_str() {
        "key" if api.key_in == "header" => set(&api.key_name, api.secret.clone()),
        "bearer" => set("Authorization", format!("Bearer {}", api.secret)),
        "basic" => {
            let pair = format!("{}:{}", api.username, api.secret);
            let pair = base64::engine::general_purpose::STANDARD.encode(pair);
            set("Authorization", format!("Basic {pair}"));
        }
        _ => {}
    }
    out
}

/// Does one GET and gives the body and its content type.
async fn call(api: &Api, path: &str) -> Result<(Vec<u8>, String), String> {
    check(api)?;
    let url = target(api, path)?;
    let headers = headers(api);
    let headers: Vec<(&str, &str)> = headers
        .iter()
        .map(|(name, value)| (name.as_str(), value.as_str()))
        .collect();
    let mut settings = http::Settings::new(Reach::NotMetadata, TIMEOUT);
    settings.handshake = Duration::from_secs(30);
    settings.redirects = 5;
    settings.keep = 0;
    settings.proxies = Proxies::from_env()
        .map_err(|name| format!("couldn't reach the API: ${name} isn't a proxy it can use"))?;
    let request = Request {
        method: "GET",
        url: &url,
        headers: &headers,
        body: &[],
    };
    let answer = Client::new(settings)
        .send(request, MAX_BYTES)
        .await
        .map_err(|e| {
            if e.began() {
                format!("the API stopped answering: {e}")
            } else {
                format!("couldn't reach the API: {e}")
            }
        })?;
    if answer.more {
        return Err(format!(
            "the answer is over {} MB; ask for fewer rows",
            MAX_BYTES >> 20
        ));
    }
    match answer.status {
        401 | 403 => {
            return Err(format!(
                "the API refused to sign in ({}); check the key",
                answer.status_line
            ))
        }
        404 => return Err("nothing at that path (404)".to_owned()),
        300.. => return Err(format!("the API answered {}", answer.status_line)),
        _ => {}
    }
    let kind = answer.header("content-type").unwrap_or("").to_owned();
    Ok((answer.body, kind))
}

/// `APIRows`: an answer that up to `limit` rows are read from. CSV is read as
/// it is. In JSON the rows are the first list of objects found, looking at the
/// answer itself, then its fields, then theirs; nested objects become "a.b"
/// columns and lists stay as JSON text.
///
/// The whole answer is looked through for what is wrong with it and for the
/// columns, of which it gives no more than one over [`MAX_COLUMNS`]. Beside the
/// answer it holds one row.
pub fn rows(mut body: Vec<u8>, content_type: &str, limit: usize) -> Result<Answer, String> {
    body.truncate(body.trim_ascii_end().len());
    body.drain(..body.len() - body.trim_ascii_start().len());
    let Some(first) = body.first() else {
        return Err("the API's answer is empty".to_owned());
    };
    if content_type.contains("csv") || !matches!(first, b'{' | b'[') {
        return csv_rows(&body, limit);
    }
    let found = find_rows(&body).map_err(|e| format!("the answer isn't valid JSON: {e}"))?;
    let Some((at, found)) = found else {
        return Err("found no list of rows in the answer".to_owned());
    };
    let mut columns: Vec<String> = Vec::new();
    let mut places: HashMap<String, usize> = HashMap::new();
    let mut rows = 0;
    for fields in Objects::new(&body, at).take(limit) {
        let fields = fields
            .map_err(|_| "one row of the answer is too big; ask for fewer fields".to_owned())?;
        for name in flat(&fields).into_keys() {
            places.entry(name).or_insert_with_key(|name| {
                columns.push(name.clone());
                columns.len() - 1
            });
        }
        rows += 1;
        // Told apart by its caller.
        if columns.len() > MAX_COLUMNS {
            columns.truncate(MAX_COLUMNS + 1);
            break;
        }
    }
    Ok(Answer {
        columns,
        rows,
        found,
        body,
        form: Form::Json(places),
        at,
        left: rows,
    })
}

fn csv_rows(body: &[u8], limit: usize) -> Result<Answer, String> {
    let table = tidy::commas(body);
    let mut from = lines(&table);
    let csv::Read::Record(columns) = from.read_most(MAX_COLUMNS + 1) else {
        return Err("the answer is neither JSON nor CSV".to_owned());
    };
    let at = table.len() - from.remaining();
    let mut rows = 0;
    while rows < limit {
        match from.read_each(|_, _| {}) {
            csv::Step::Record => rows += 1,
            csv::Step::Broken(e) => return Err(format!("the CSV answer is broken: {e}")),
            csv::Step::End => break,
        }
    }
    Ok(Answer {
        form: Form::Csv(columns.len()),
        columns,
        rows,
        found: String::new(),
        at,
        left: rows,
        body: table,
    })
}

/// The lines of a CSV answer, each of any length.
fn lines(table: &[u8]) -> csv::Reader<'_> {
    let mut from = csv::Reader::new(table);
    from.fields_per_record = -1;
    from.lazy_quotes = true;
    from
}

impl Answer {
    /// The next rows, each as wide as the columns: at most `most` of them, and
    /// no more than a batch may weigh. None after the last.
    pub async fn next(&mut self, most: usize) -> Vec<Vec<String>> {
        let mut all = std::mem::take(self);
        let size = all.body.len();
        let work = move || {
            let rows = all.read(most.min(all.left));
            (all, rows)
        };
        let (all, rows) = files::work(size, work).await;
        *self = all;
        rows
    }

    fn read(&mut self, most: usize) -> Vec<Vec<String>> {
        let mut out = Vec::new();
        let mut bytes = 0;
        let mut keep = |row: Vec<String>| {
            bytes += weight(&row);
            out.push(row);
            out.len() < most && bytes < BATCH_BYTES
        };
        if most > 0 {
            self.at = match &self.form {
                Form::Json(places) => read_json(&self.body, self.at, places, &mut keep),
                Form::Csv(width) => read_csv(&self.body, self.at, *width, &mut keep),
            };
        }
        self.left -= out.len().min(self.left);
        out
    }
}

/// Reads rows from `at` on for as long as `keep` wants more, and says where
/// the next begins.
fn read_json(
    body: &[u8],
    at: usize,
    places: &HashMap<String, usize>,
    keep: &mut impl FnMut(Vec<String>) -> bool,
) -> usize {
    let mut objects = Objects::new(body, at);
    // Each was read before, for its columns.
    while let Some(Ok(fields)) = objects.next() {
        let mut row = vec![String::new(); places.len()];
        for (name, value) in flat(&fields) {
            if let Some(cell) = places.get(&name).and_then(|&at| row.get_mut(at)) {
                *cell = as_cell(value);
            }
        }
        if !keep(row) {
            break;
        }
    }
    objects.at()
}

/// [`read_json`] of lines: a short one gets empty cells, and what a long one
/// has too much is left out.
fn read_csv(
    body: &[u8],
    at: usize,
    width: usize,
    keep: &mut impl FnMut(Vec<String>) -> bool,
) -> usize {
    let mut from = lines(body.get(at..).unwrap_or_default());
    while let csv::Read::Record(mut row) = from.read_most(width) {
        row.resize(width, String::new());
        if !keep(row) {
            break;
        }
    }
    body.len() - from.remaining()
}

/// A row's values by the names of their columns; sorted, so the columns come in
/// the same order on every read. Of more than [`MAX_COLUMNS`] it gives one too
/// many.
fn flat(fields: &[(String, Json)]) -> BTreeMap<String, &Json> {
    let mut row = BTreeMap::new();
    flatten("", fields, DEEPEST_NAMES, &mut row);
    row
}

/// Puts an object's values into `row`, those of an object in it under
/// "parent.child". One `deep` objects down stays whole, and so does one whose
/// names would get longer than [`LONGEST_NAME`]: putting names together at
/// every level could take any amount of memory.
fn flatten<'a>(
    prefix: &str,
    fields: &'a [(String, Json)],
    deep: usize,
    row: &mut BTreeMap<String, &'a Json>,
) {
    let fits = |name: &str, fields: &[(String, Json)]| {
        let after = |(n, _): &(String, Json)| name.len() + 1 + n.len() <= LONGEST_NAME;
        fields.iter().all(after)
    };
    for (name, value) in fields {
        if row.len() > MAX_COLUMNS {
            return;
        }
        let name = if prefix.is_empty() {
            name.clone()
        } else {
            format!("{prefix}.{name}")
        };
        match value {
            Json::Object(fields) if deep > 0 && fits(&name, fields) => {
                flatten(&name, fields, deep - 1, row);
            }
            _ => {
                row.insert(name, value);
            }
        }
    }
}

/// A value as text. A list, and an object that stayed whole, is JSON.
fn as_cell(value: &Json) -> String {
    match value {
        Json::Null => String::new(),
        Json::Bool(b) => if *b { "1" } else { "0" }.to_owned(),
        Json::Number(s) | Json::Text(s) => s.clone(),
        Json::List(_) | Json::Object(_) => {
            let mut text = String::new();
            value.write(&mut text);
            text
        }
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    fn api(address: &str) -> Api {
        Api {
            address: address.into(),
            auth: "none".into(),
            ..Api::default()
        }
    }

    #[test]
    fn a_path_stays_under_its_address() {
        let a = api("https://api.example.com/v1/?team=7&team=8");
        for (path, want) in [
            ("", "https://api.example.com/v1/?team=7&team=8"),
            ("/orders", "https://api.example.com/v1/orders?team=7&team=8"),
            (
                "orders list?team=9&q=a b",
                "https://api.example.com/v1/orders%20list?q=a+b&team=9",
            ),
        ] {
            assert_eq!(target(&a, path).unwrap(), want, "{path}");
        }
        for path in ["https://evil.example/x", "//evil.example/x"] {
            assert_eq!(
                target(&a, path).unwrap_err(),
                "give a path like /orders, not a whole address"
            );
        }
        for path in ["x?a=%zz", "x?a;b"] {
            assert_eq!(
                target(&a, path).unwrap_err(),
                "the path's ?... part isn't valid"
            );
        }
        let mut a = api("https://api.example.com");
        (a.auth, a.key_in) = ("key".into(), "query".into());
        (a.key_name, a.secret) = ("k".into(), "s&t".into());
        assert_eq!(
            target(&a, "/x?k=mine").unwrap(),
            "https://api.example.com/x?k=s%26t"
        );
    }

    #[test]
    fn signs_in_the_way_it_is_told() {
        let get = |a: &Api, name: &str| {
            let all = headers(a);
            let mut of = all.iter().filter(|(n, _)| n.eq_ignore_ascii_case(name));
            let first = of.next().map(|(_, v)| v.clone());
            assert!(of.next().is_none(), "{name} twice");
            first
        };
        let mut a = api("https://x.example");
        a.headers.insert("accept".into(), "text/csv".into());
        assert_eq!(get(&a, "Accept").unwrap(), "text/csv");
        (a.auth, a.secret) = ("bearer".into(), "tok".into());
        assert_eq!(get(&a, "Authorization").unwrap(), "Bearer tok");
        (a.auth, a.username) = ("basic".into(), "me".into());
        assert_eq!(get(&a, "Authorization").unwrap(), "Basic bWU6dG9r");
        (a.auth, a.key_in, a.key_name) = ("key".into(), "header".into(), "X-Key".into());
        assert_eq!(get(&a, "x-key").unwrap(), "tok");
        assert_eq!(parse(&a.json()).unwrap(), a);
        assert!(parse("[1]").is_err());
    }

    /// An answer, and all its rows, read `most` at a time.
    fn read(body: &[u8], kind: &str, limit: usize, most: usize) -> (Answer, Vec<Vec<String>>) {
        let mut answer = rows(body.to_vec(), kind, limit).unwrap();
        let mut all = Vec::new();
        kinetio::block_on(async {
            loop {
                let some = answer.next(most).await;
                if some.is_empty() {
                    break;
                }
                assert!(some.len() <= most);
                all.extend(some);
            }
        });
        assert_eq!(all.len(), answer.rows);
        (answer, all)
    }

    #[test]
    fn finds_the_rows_in_an_answer() {
        let body = br#"{"meta":{"n":2,"tags":["a"]},"data":{"items":[
            {"id":12345678901234567890,"who":{"name":"Ani","ok":true},"tags":["x",{"b":1,"a":"<"}]},
            7,
            {"id":2,"extra":null,"price":1.50}]}}"#;
        for most in [100, 1] {
            let (got, all) = read(body, "application/json", 100, most);
            assert_eq!(got.found, "data.items");
            assert_eq!(
                got.columns,
                ["id", "tags", "who.name", "who.ok", "extra", "price"]
            );
            assert_eq!(
                all,
                [
                    [
                        "12345678901234567890",
                        r#"["x",{"a":"\u003c","b":1}]"#,
                        "Ani",
                        "1",
                        "",
                        ""
                    ],
                    ["2", "", "", "", "", "1.50"],
                ]
            );
        }
        assert_eq!(read(body, "", 1, 9).1.len(), 1);
        for (body, want) in [
            ("  ", "the API's answer is empty"),
            ("{\"a\":[1,2]}", "found no list of rows in the answer"),
            (
                "{\"a\":[1,2}",
                "the answer isn't valid JSON: invalid character '}' after array element",
            ),
        ] {
            assert_eq!(rows(body.into(), "", 9).unwrap_err(), want);
        }
    }

    #[test]
    fn reads_an_answer_in_csv() {
        for most in [9, 2, 1] {
            let table = b"a;b\n1;2\n3;4\n";
            let (_, all) = read(table, "text/csv; charset=utf-8", 9, most);
            assert_eq!(all, [["1", "2"], ["3", "4"]]);
            let (got, all) = read(b"\n a,b\n1,2\n3\n4,5,6\n", "", 9, most);
            assert_eq!(got.columns, ["a", "b"]);
            assert_eq!(all, [["1", "2"], ["3", ""], ["4", "5"]]);
        }
        assert_eq!(read(b"a,b\n1,2\n3,4\n", "", 1, 9).1, [["1", "2"]]);
    }

    /// Names put together at every level would take gigabytes of an answer of
    /// a megabyte.
    #[test]
    fn deep_objects_stay_whole() {
        let nested = |name: &str, deep: usize, inside: &str| {
            let open = format!("{{\"{name}\":").repeat(deep);
            format!("{open}{inside}{}", "}".repeat(deep))
        };
        let one = |row: &str| {
            let body = format!("[{row}]");
            let (answer, mut all) = read(body.as_bytes(), "", 9, 9);
            answer
                .columns
                .into_iter()
                .zip(all.remove(0))
                .collect::<Vec<_>>()
        };
        let names = |deep| vec!["a"; deep].join(".");
        let own = |name: String, value: &str| (name, value.to_owned());
        assert_eq!(one(&nested("a", 3, "7")), [own(names(3), "7")]);
        // The first is the row itself.
        let deepest = DEEPEST_NAMES + 1;
        assert_eq!(one(&nested("a", deepest, "7")), [own(names(deepest), "7")]);
        assert_eq!(
            one(&nested("a", deepest + 2, "7")),
            [own(names(deepest), r#"{"a":{"a":7}}"#)]
        );
        // As long as a name may get, and a letter longer.
        let half = "n".repeat(LONGEST_NAME / 2);
        let (short, long) = (&half[1..], &half[..]);
        let row = format!(r#"{{"{half}":{{"{short}":1}}}}"#);
        assert_eq!(one(&row), [own(format!("{half}.{short}"), "1")]);
        let row = format!(r#"{{"{half}":{{"{long}":1,"b":2}},"c":3}}"#);
        assert_eq!(
            one(&row),
            [
                own("c".into(), "3"),
                own(half.clone(), &format!(r#"{{"b":2,"{long}":1}}"#)),
            ]
        );
    }

    #[test]
    fn no_more_columns_are_kept_than_a_table_may_have() {
        let fields: Vec<String> = (0..9_000).map(|i| format!("\"{i}\":{i}")).collect();
        let wide = format!("[{{{}}}]", fields.join(","));
        let across: Vec<String> = fields.iter().map(|f| format!("{{{f}}}")).collect();
        let across = format!("[{}]", across.join(","));
        for body in [wide, across, ",".repeat(9_000)] {
            let answer = rows(body.into_bytes(), "", 1_000_000).unwrap();
            assert_eq!(answer.columns.len(), MAX_COLUMNS + 1);
        }
        // Nor is a batch of rows larger for having many.
        let columns: Vec<String> = (0..1000).map(|i| i.to_string()).collect();
        let table = format!("{}\n{}", columns.join(","), "1\n".repeat(200));
        let mut answer = rows(table.into_bytes(), "", 1_000_000).unwrap();
        let some = kinetio::block_on(answer.next(4096));
        let weight =
            |rows: &[Vec<String>]| rows.iter().map(|row| super::weight(row)).sum::<usize>();
        assert!(weight(&some) >= BATCH_BYTES && weight(&some[1..]) < BATCH_BYTES);
        assert_eq!((answer.rows, some.len() + answer.left), (200, 200));
    }
}
