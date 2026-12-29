// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! Rows read from a web API (internal/dbsource's webapi.go): the connection
//! says where it is and how to sign in, the query is the path to call, and
//! the answer, JSON or CSV, is turned into rows.
//!
//! An API on a private network is a fair thing to read, a cloud's metadata
//! service is not. An answer is held whole, at most [`MAX_BYTES`] of it.

use std::collections::{BTreeMap, HashMap};
use std::time::Duration;

use base64::Engine;
use kinetio_http::client::Proxies;
use serde_json::Value;

use super::conns::{check_api, Api};
use super::fetch::{few_columns, too_many_columns, MAX_COLUMNS};
use super::json::{decode, Json};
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

/// An answer's rows.
#[derive(Debug, Default, PartialEq)]
pub struct Answer {
    pub columns: Vec<String>,
    pub rows: Vec<Vec<String>>,
    /// Where in a JSON answer the rows were, as `data.items`; "" for the
    /// answer itself.
    pub found: String,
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
    let answer = files::work(body.len(), move || rows(&body, &kind, limit))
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

/// Go's `url.ParseQuery`: the pairs, or `None` when one isn't well formed.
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

/// `APIRows`: an answer as rows. CSV is read as it is. In JSON the rows are
/// the first list of objects found, looking at the answer itself, then its
/// fields, then theirs; nested objects become "a.b" columns and lists stay
/// as JSON text.
pub fn rows(body: &[u8], content_type: &str, limit: usize) -> Result<Answer, String> {
    let body = body.trim_ascii();
    let Some(first) = body.first() else {
        return Err("the API's answer is empty".to_owned());
    };
    if content_type.contains("csv") || !matches!(first, b'{' | b'[') {
        return csv_rows(body, limit);
    }
    let answer = decode(body).map_err(|e| format!("the answer isn't valid JSON: {e}"))?;
    let Some((list, found)) = find_list(&answer) else {
        return Err("found no list of rows in the answer".to_owned());
    };
    let mut columns: Vec<String> = Vec::new();
    let mut index: HashMap<String, usize> = HashMap::new();
    let mut read: Vec<Vec<(usize, String)>> = Vec::new();
    for item in list {
        if read.len() >= limit {
            break;
        }
        let Json::Object(fields) = item else { continue };
        // Sorted, so the columns come in the same order on every read.
        let mut row = BTreeMap::new();
        flatten("", fields, &mut row);
        read.push(
            row.into_iter()
                .map(|(name, value)| {
                    let at = *index.entry(name).or_insert_with_key(|name| {
                        columns.push(name.clone());
                        columns.len() - 1
                    });
                    (at, value)
                })
                .collect(),
        );
        // Told apart by its caller; what is past the most is never kept.
        if columns.len() > MAX_COLUMNS {
            break;
        }
    }
    let rows = read
        .into_iter()
        .map(|cells| {
            let mut row = vec![String::new(); columns.len()];
            for (at, value) in cells {
                if let Some(cell) = row.get_mut(at) {
                    *cell = value;
                }
            }
            row
        })
        .collect();
    Ok(Answer {
        columns,
        rows,
        found,
    })
}

/// The first list of objects, breadth first, and where it was.
fn find_list(v: &Json) -> Option<(&Vec<Json>, String)> {
    let mut queue = std::collections::VecDeque::from([(v, String::new())]);
    while let Some((v, at)) = queue.pop_front() {
        match v {
            Json::List(items) => {
                if items.iter().any(|item| matches!(item, Json::Object(_))) {
                    return Some((items, at));
                }
            }
            Json::Object(fields) => {
                for (name, value) in fields {
                    if !matches!(value, Json::List(_) | Json::Object(_)) {
                        continue;
                    }
                    let at = if at.is_empty() {
                        name.clone()
                    } else {
                        format!("{at}.{name}")
                    };
                    queue.push_back((value, at));
                }
            }
            _ => {}
        }
    }
    None
}

/// Writes an object's values into `row` as text, nested objects under
/// "parent.child".
fn flatten(prefix: &str, fields: &[(String, Json)], row: &mut BTreeMap<String, String>) {
    for (name, value) in fields {
        let name = if prefix.is_empty() {
            name.clone()
        } else {
            format!("{prefix}.{name}")
        };
        let text = match value {
            Json::Object(fields) => {
                flatten(&name, fields, row);
                continue;
            }
            Json::List(_) => {
                let mut text = String::new();
                value.write(&mut text);
                text
            }
            Json::Null => String::new(),
            Json::Bool(b) => if *b { "1" } else { "0" }.to_owned(),
            Json::Number(n) => n.clone(),
            Json::Text(s) => s.clone(),
        };
        row.insert(name, text);
    }
}

fn csv_rows(body: &[u8], limit: usize) -> Result<Answer, String> {
    let table = tidy::commas(body);
    let mut from = csv::Reader::new(&table);
    from.fields_per_record = -1;
    from.lazy_quotes = true;
    let csv::Read::Record(columns) = from.read() else {
        return Err("the answer is neither JSON nor CSV".to_owned());
    };
    let mut rows = Vec::new();
    while rows.len() < limit {
        match from.read() {
            csv::Read::Record(mut row) => {
                row.resize(columns.len(), String::new());
                rows.push(row);
            }
            csv::Read::Broken(e) => return Err(format!("the CSV answer is broken: {e}")),
            csv::Read::End => break,
        }
    }
    Ok(Answer {
        columns,
        rows,
        found: String::new(),
    })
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

    #[test]
    fn finds_the_rows_in_an_answer() {
        let body = br#"{"meta":{"n":2,"tags":["a"]},"data":{"items":[
            {"id":12345678901234567890,"who":{"name":"Ani","ok":true},"tags":["x",{"b":1,"a":"<"}]},
            7,
            {"id":2,"extra":null,"price":1.50}]}}"#;
        let got = rows(body, "application/json", 100).unwrap();
        assert_eq!(got.found, "data.items");
        assert_eq!(
            got.columns,
            ["id", "tags", "who.name", "who.ok", "extra", "price"]
        );
        assert_eq!(
            got.rows,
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
        assert_eq!(rows(body, "", 1).unwrap().rows.len(), 1);
        for (body, want) in [
            ("  ", "the API's answer is empty"),
            ("{\"a\":[1,2]}", "found no list of rows in the answer"),
            (
                "{\"a\":[1,2}",
                "the answer isn't valid JSON: invalid character '}' after array element",
            ),
        ] {
            assert_eq!(rows(body.as_bytes(), "", 9).unwrap_err(), want);
        }
    }

    #[test]
    fn reads_an_answer_in_csv() {
        let got = rows(b"a;b\n1;2\n3;4\n", "text/csv; charset=utf-8", 9).unwrap();
        assert_eq!(got.rows, [["1", "2"], ["3", "4"]]);
        let got = rows(b"a,b\n1,2\n3\n4,5,6\n", "", 9).unwrap();
        assert_eq!(got.columns, ["a", "b"]);
        assert_eq!(got.rows, [["1", "2"], ["3", ""], ["4", "5"]]);
    }
}
