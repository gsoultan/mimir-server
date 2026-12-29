// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! Reading from outside: files in storage, web APIs and databases, and the
//! dataset and connection calls that do, against stand-ins for each.

#![allow(clippy::unwrap_used, clippy::panic)]

mod common;
mod stub;

use std::collections::BTreeMap;
use std::sync::Mutex;

use common::*;
use mimir_server::connections::conns::Storage;
use mimir_server::storage;
use serde_json::{json, Value};
use stub::{serve, Got as Asked, Say};

type Shelf = Arc<Mutex<BTreeMap<String, String>>>;

fn shelf(files: &[(&str, &str)]) -> Shelf {
    let files = files
        .iter()
        .map(|(k, v)| ((*k).to_owned(), (*v).to_owned()));
    Arc::new(Mutex::new(files.collect()))
}

/// A tiny S3: one bucket in the path, lists of `page` files at a time, and
/// downloads.
fn bucket(name: &'static str, files: Shelf, page: usize) -> SocketAddr {
    serve(move |got: Asked| {
        let signed = got.headers.get("authorization").map_or("", String::as_str);
        if !signed.starts_with("AWS4-HMAC-SHA256 Credential=key/")
            || !signed.contains("SignedHeaders=host;x-amz-content-sha256;x-amz-date, ")
        {
            return Say::status(
                "403 Forbidden",
                "<Error><Code>InvalidAccessKeyId</Code></Error>",
            );
        }
        let (path, query) = got.path.split_once('?').unwrap_or((&got.path, ""));
        let Some(key) = path.strip_prefix(&format!("/{name}/")) else {
            return Say::status("404 Not Found", "<Error><Code>NoSuchBucket</Code></Error>");
        };
        let files = files.lock().unwrap();
        if key.is_empty() {
            return Say::ok(list(&files, query, page));
        }
        let key = mimir_server::gourl::path_unescape(key).unwrap();
        match files.get(&key) {
            Some(body) => Say::ok(body.clone()),
            None => Say::status("404 Not Found", "<Error><Code>NoSuchKey</Code></Error>"),
        }
    })
}

fn list(files: &BTreeMap<String, String>, query: &str, page: usize) -> String {
    let asked = mimir_server::gourl::parse_query(query);
    let get = |name: &str| {
        let found = asked.iter().find(|(n, _)| n == name);
        found.map_or("", |(_, v)| v.as_str())
    };
    assert_eq!(get("list-type"), "2");
    let page = get("max-keys").parse().unwrap_or(1000).min(page);
    let after = get("continuation-token");
    let mut found = files
        .iter()
        .filter(|(k, _)| k.starts_with(get("prefix")) && k.as_str() > after);
    let mut out = String::from("<ListBucketResult>");
    let mut last = "";
    for (k, v) in found.by_ref().take(page) {
        last = k;
        out.push_str(&format!(
            "<Contents><Key>{k}</Key><Size>{}</Size></Contents>",
            v.len()
        ));
    }
    if found.next().is_some() {
        out.push_str(&format!(
            "<IsTruncated>true</IsTruncated><NextContinuationToken>{last}</NextContinuationToken>"
        ));
    }
    out + "</ListBucketResult>"
}

fn conn(at: SocketAddr, bucket: &str) -> Storage {
    Storage {
        provider: "other".into(),
        endpoint: format!("http://{at}"),
        bucket: bucket.into(),
        access_key_id: "key".into(),
        secret_access_key: "secret".into(),
        ..Storage::default()
    }
}

#[test]
fn a_folder_s_tables_are_read_as_one() {
    let files = shelf(&[
        ("sales/2026-01.csv", "\u{feff}a,b\r\n1,x\r\n"),
        ("sales/2026-02.csv", "a,b\n2,y"),
        ("sales/2026-03.csv", "a,b\n3,z\n"),
        ("sales/notes.txt", "not a table"),
        ("sales/.hidden.csv", "a,b\n9,no\n"),
        ("sales2/other.csv", "c,d\n"),
        ("one file.csv", "a,b\n5,q\n"),
        ("bad/1.csv", "a,b\n1,x\n"),
        ("bad/2.csv", "a,c\n1,x\n"),
        ("notes/1.txt", "x"),
    ]);
    let at = bucket("shop", files, 2);
    kinetio::block_on(async move {
        let from = storage::Client::new(&conn(at, "shop")).unwrap();
        let table = |path: &'static str, limit| {
            let from = from.clone();
            async move { from.table(path, limit).await }
        };
        assert_eq!(
            table("sales", 1 << 20).await.unwrap(),
            b"a,b\r\n1,x\r\n2,y\n3,z\n"
        );
        assert_eq!(
            table(" /one file.csv", 1 << 20).await.unwrap(),
            b"a,b\n5,q\n"
        );
        for (path, limit, want) in [
            (
                "bad/",
                1 << 20,
                "2.csv has different columns from 1.csv; every table in the folder needs the same header row",
            ),
            ("sales", 10, "the tables come to 0 MB; up to 0 MB work here"),
            ("missing/", 1 << 20, "nothing is in missing/ in the bucket"),
            ("notes", 1 << 20, "there are no .csv files in notes/"),
        ] {
            assert_eq!(table(path, limit).await.unwrap_err(), want);
        }
        assert_eq!(from.list("sales", 3).await.unwrap().len(), 3);
        assert_eq!(from.find("").await.unwrap().objects.len(), 9);
    });
}

#[test]
fn a_folder_s_photos_are_packed_as_an_upload_would_be() {
    let files = shelf(&[
        ("pets/cat/1.jpg", "c1"),
        ("pets/cat/2.jpg", "c2"),
        ("pets/dog/1.jpg", "d1"),
        ("pets/.DS_Store", "x"),
        ("all.zip", "a zip"),
        ("all.txt", "not one"),
    ]);
    let at = bucket("pics", files, 1000);
    kinetio::block_on(async move {
        let from = storage::Client::new(&conn(at, "pics")).unwrap();
        let packed = from.archive("/pets/", 1 << 20).await.unwrap();
        let text = String::from_utf8_lossy(&packed).into_owned();
        // Each name stands once by its file and once in the directory.
        for name in ["cat/1.jpg", "cat/2.jpg", "dog/1.jpg"] {
            assert_eq!(text.matches(name).count(), 2, "{name}");
        }
        assert!(!text.contains("DS_Store"));
        assert_eq!(from.archive("all.zip", 1 << 20).await.unwrap(), b"a zip");
        assert_eq!(
            from.archive("all.txt", 1 << 20).await.unwrap_err(),
            "pick a .zip file or a folder"
        );
    });
}

#[test]
fn storage_says_what_is_wrong_in_words() {
    let at = bucket("real", shelf(&[("creds.csv", "a,b\n1,2\n")]), 10);
    // One that lists more than it says, sends on to another address, or
    // answers with what isn't a list.
    let secret = serve(|_| Say::ok("AccessKeyId,SecretAccessKey\nAKIA,shh\n"));
    let odd = serve(move |got| {
        if got.path.ends_with("/creds.csv") {
            return Say::status("302 Found", "").header("location", format!("http://{secret}/x"));
        }
        if got.path.ends_with("/big.csv") {
            return Say::ok("x".repeat(3000));
        }
        if got.path.contains("prefix=html") {
            return Say::ok("<html><p>Welcome</html>");
        }
        let name = if got.path.contains("big") {
            "big.csv"
        } else {
            "creds.csv"
        };
        Say::ok(format!(
            "<L><Contents><Key>{name}</Key><Size>5</Size></Contents></L>"
        ))
    });
    kinetio::block_on(async move {
        let find = |c: Storage, path: &'static str| async move {
            storage::Client::new(&c).unwrap().table(path, 2048).await
        };
        assert_eq!(
            find(conn(at, "nope"), "").await.unwrap_err(),
            "there's no bucket called nope"
        );
        let mut wrong = conn(at, "real");
        wrong.access_key_id = "other".into();
        assert_eq!(
            find(wrong, "").await.unwrap_err(),
            "the storage didn't accept the access key; check the key ID and secret"
        );
        let moved = find(conn(odd, "b"), "creds.csv").await.unwrap_err();
        assert_eq!(moved, "the storage answered 302 Found (reading creds.csv)");
        let more = find(conn(odd, "b"), "big.csv").await.unwrap_err();
        assert_eq!(
            more,
            "a file is bigger than the 0 MB that work here (reading big.csv)"
        );
        assert_eq!(
            find(conn(odd, "b"), "html/").await.unwrap_err(),
            "the storage gave a list it couldn't read; is the address an S3-compatible storage?"
        );
        let mut inside = conn(at, "latest");
        inside.endpoint = "http://169.254.169.254".into();
        let why = find(inside, "meta-data/").await.unwrap_err();
        assert!(
            why.starts_with("couldn't reach 169.254.169.254: ")
                && why.contains("inside the network"),
            "{why}"
        );
        let mut gone = conn(at, "real");
        gone.endpoint = "http://127.0.0.1:1".into();
        assert_eq!(
            find(gone, "").await.unwrap_err(),
            "couldn't reach 127.0.0.1:1: dial tcp 127.0.0.1:1: connect: connection refused"
        );
    });
}

struct Home {
    server: Running,
    db: PgDb,
    team: tables::Team,
    admin: String,
    url: String,
}

impl Home {
    fn new(name: &str) -> Option<Home> {
        let Ok(url) = std::env::var("MIMIR_TEST_DATABASE_URL") else {
            eprintln!("MIMIR_TEST_DATABASE_URL is not set; skipping");
            return None;
        };
        let db = PgDb::connect(&url).unwrap();
        let team = team(&db, name);
        let admin = user(&db, &team.id, &format!("{}@example.com", id()), 3, "");
        Some(Home {
            server: server(url.clone()),
            admin: session(&db, &admin).1,
            db,
            team,
            url,
        })
    }

    fn call(&self, method: &str, body: Value) -> (StatusCode, Value) {
        let headers = [("cookie", self.admin.as_str()), ("user-agent", CHROME)];
        let (status, body) = call(self.server.addr, method, &body.to_string(), &headers);
        let body = serde_json::from_str(&body).unwrap_or(Value::String(body));
        (status, body)
    }

    fn ok(&self, method: &str, body: Value) -> Value {
        let (status, body) = self.call(method, body);
        assert_eq!(status, StatusCode::OK, "{method}: {body}");
        body
    }

    /// What a call that fails says.
    fn no(&self, method: &str, body: Value) -> String {
        let (status, body) = self.call(method, body);
        assert_ne!(status, StatusCode::OK, "{method}: {body}");
        body["message"].as_str().unwrap_or_default().to_owned()
    }

    fn saved(&self, name: &str, kind: &str, settings: Value, secret: &str) -> String {
        let made = self.ok(
            "ConnectionService/CreateConnection",
            json!({"name": name, "kind": kind, "settings": settings, "secret": secret}),
        );
        made["connection"]["id"].as_str().unwrap().to_owned()
    }

    fn file(&self, id: &str) -> String {
        let path = test_data().join("datasets").join(format!("{id}.csv"));
        std::fs::read_to_string(path).unwrap()
    }

    fn dataset(&self, id: &str) -> tables::Dataset {
        let key = tables::Dataset::ID.eq(id.to_owned());
        let found = tables::Dataset::query().filter(key).first(&self.db);
        found.unwrap().unwrap()
    }
}

fn rows(n: usize) -> String {
    (0..n)
        .map(|i| format!("{i},{}\n", if i % 3 == 0 { "yes" } else { "no" }))
        .collect()
}

#[test]
fn a_dataset_from_storage_is_read_and_read_again() {
    let _one = serial();
    let Some(h) = Home::new("Stored") else { return };
    let files = shelf(&[
        ("sales/1.csv", &format!("n,won\n{}", rows(30))),
        ("sales/2.csv", "n,won\n77,yes\n"),
        ("pets/a.jpg", "x"),
    ]);
    let at = bucket("shop", files.clone(), 100);
    let settings =
        json!({"endpoint": format!("http://{at}"), "bucket": "shop", "accessKeyId": "key"});
    let conn = h.saved("Minio", "other", settings.clone(), "secret");

    let test = |body: Value| h.ok("ConnectionService/TestConnection", body);
    let tried = test(json!({"id": conn}));
    assert_eq!(tried["ok"], true);
    assert_eq!(tried["message"], "Connected. Found 3 files.");
    assert_eq!(tried["files"], "3");
    let tried = test(json!({"id": conn, "path": "sales/2"}));
    assert_eq!(tried["message"], "Connected. Found 1 file.");
    let mut wrong = settings;
    wrong["bucket"] = json!("nope");
    let tried = test(json!({"kind": "other", "settings": wrong, "secret": "s"}));
    assert_eq!(tried, json!({"message": "There's no bucket called nope."}));

    let named = json!({"connectionId": conn});
    let found = h.ok(
        "DatasetService/TestBucket",
        json!({"bucket": named, "path": "sales/"}),
    );
    assert_eq!(found["names"], json!(["1.csv", "2.csv"]));
    assert_eq!(found["columns"], json!(["n", "won"]));
    assert_eq!(found["rows"], "31");
    assert_eq!(found["sample"].as_array().unwrap().len(), 5);
    assert_eq!(
        h.no(
            "DatasetService/TestBucket",
            json!({"bucket": named, "path": "gone/"})
        ),
        "Nothing is in gone/ in the bucket."
    );

    let made = h.ok(
        "DatasetService/CreateDataset",
        json!({"name": "Sales", "kind": "DATASET_KIND_TABLE", "bucket": named, "path": " sales/ "}),
    );
    let id = made["dataset"]["id"].as_str().unwrap();
    assert_eq!(made["dataset"]["rows"], "31", "{made}");
    let d = h.dataset(id);
    assert_eq!(
        (d.driver.as_str(), d.source_query.as_str()),
        ("s3", "sales/")
    );
    assert_eq!(d.connection_id, conn);
    assert!(d.refresh_time.is_some() && !d.dsn.is_empty());
    assert!(!d.dsn.contains("secret"), "{}", d.dsn);
    assert!(h.file(id).ends_with("77,yes\n"));

    // New rows come in; a file that no longer fits leaves them be.
    files
        .lock()
        .unwrap()
        .insert("sales/3.csv".into(), "n,won\n78,no\n79,no\n".into());
    let again = |id: &str| json!({"id": id});
    let got = h.ok("DatasetService/RefreshDataset", again(id));
    assert_eq!(got["dataset"]["rows"], "33");
    assert!(h.file(id).ends_with("79,no\n"));
    files
        .lock()
        .unwrap()
        .insert("sales/4.csv".into(), "other\n1\n".into());
    assert_eq!(
        h.no("DatasetService/RefreshDataset", again(id)),
        "The files in storage didn't give usable rows: 4.csv has different columns from 1.csv; every table in the folder needs the same header row"
    );
    assert_eq!(h.dataset(id).rows, 33);
    let audits = audits(&h.db, &h.team.id);
    assert!(
        audits.contains(&("dataset.refresh".into(), "Sales".into(), "33 rows".into())),
        "{audits:?}"
    );
}

#[test]
fn a_dataset_from_a_web_api_or_a_database_is_read_and_read_again() {
    let _one = serial();
    let Some(h) = Home::new("Asked") else { return };
    let n = Arc::new(AtomicU64::new(30));
    let many = n.clone();
    let at = serve(move |got| {
        if got.headers.get("x-key").map(String::as_str) != Some("tok") {
            return Say::status("401 Unauthorized", "");
        }
        if !got.path.starts_with("/v1/orders") {
            return Say::status("404 Not Found", "");
        }
        let rows: Vec<Value> = (0..many.load(Ordering::SeqCst))
            .map(|i| json!({"n": i, "who": {"city": "Bogor"}, "won": i % 3 == 0}))
            .collect();
        Say::ok(json!({"data": rows}).to_string()).header("content-type", "application/json")
    });
    let settings = json!({"address": format!("http://{at}/v1"), "auth": "key", "keyIn": "header", "keyName": "X-Key"});
    let conn = h.saved("Orders", "webapi", settings.clone(), "tok");

    let tried = h.ok(
        "ConnectionService/TestConnection",
        json!({"id": conn, "path": "/orders"}),
    );
    assert_eq!(tried["message"], "Connected. Read 30 rows.");
    assert_eq!(tried["columns"], json!(["n", "who.city", "won"]));
    assert_eq!(tried["found"], "data");
    assert_eq!(tried["sample"][0]["values"], json!(["0", "Bogor", "1"]));
    let tried = h.ok(
        "ConnectionService/TestConnection",
        json!({"kind": "webapi", "settings": settings, "secret": "no"}),
    );
    assert_eq!(
        tried["message"],
        "The API refused to sign in (401 Unauthorized); check the key."
    );

    let named = json!({"connectionId": conn});
    let tested = h.ok(
        "DatasetService/TestQuery",
        json!({"connection": named, "query": "orders"}),
    );
    assert_eq!(tested["rows"], "30");
    let profile = h.ok(
        "DatasetService/ProfileData",
        json!({"connection": named, "query": "orders", "answer": "won"}),
    );
    assert_eq!(profile["profile"]["sample"]["method"], "all", "{profile}");
    assert_eq!(profile["profile"]["sample"]["seen"], "30");
    let made = h.ok(
        "DatasetService/CreateDataset",
        json!({"name": "Orders", "kind": "DATASET_KIND_TABLE", "connection": named, "query": "orders", "target": "won"}),
    );
    let id = made["dataset"]["id"].as_str().unwrap();
    let d = h.dataset(id);
    assert_eq!((d.driver.as_str(), d.rows), ("webapi", 30));
    assert_eq!(d.sample, json!({}));
    n.store(45, Ordering::SeqCst);
    let got = h.ok("DatasetService/RefreshDataset", json!({"id": id}));
    assert_eq!(got["dataset"]["rows"], "45");

    // The same from a database.
    let dsn = with_database(&h.url, "postgres");
    let read = |query: &str| {
        json!({"name": "Numbers", "kind": "DATASET_KIND_TABLE", "query": query,
            "connection": {"driver": "postgres", "dsn": dsn}})
    };
    let made = h.ok(
        "DatasetService/CreateDataset",
        read("select n, n * 1.5 as price, n % 2 as odd from generate_series(1, 6000) n"),
    );
    let id = made["dataset"]["id"].as_str().unwrap();
    assert_eq!(made["dataset"]["rows"], "6000");
    assert!(h.file(id).starts_with("n,price,odd\n1,1.5,1\n"));
    let got = h.ok("DatasetService/RefreshDataset", json!({"id": id}));
    assert_eq!(got["dataset"]["rows"], "6000");
    let why = h.no("DatasetService/CreateDataset", read("select nope, 1"));
    assert!(why.contains("nope"), "{why}");
    let why = h.no("DatasetService/CreateDataset", read("select 1"));
    assert_eq!(
        why,
        "the query should return at least two columns: the answer and something to learn from"
    );
}
