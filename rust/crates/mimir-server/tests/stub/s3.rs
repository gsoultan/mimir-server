// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! A tiny S3: one bucket in the path, lists of some files at a time, and
//! downloads of files or parts of them.

use std::collections::BTreeMap;
use std::sync::Mutex;

use mimir_server::connections::conns::Storage;

use super::*;

/// The files of a bucket by their keys.
pub type Shelf = Arc<Mutex<BTreeMap<String, Vec<u8>>>>;

pub fn shelf<B: AsRef<[u8]>>(files: &[(&str, B)]) -> Shelf {
    let files = files
        .iter()
        .map(|(k, v)| ((*k).to_owned(), v.as_ref().to_vec()));
    Arc::new(Mutex::new(files.collect()))
}

/// Serves the bucket `name`, whose lists have `page` files at a time.
pub fn bucket(name: &'static str, files: Shelf, page: usize) -> SocketAddr {
    serve(move |got| answer(name, &files, page, &got))
}

/// What the bucket says to one request.
pub fn answer(name: &str, files: &Shelf, page: usize, got: &Got) -> Say {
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
    let Some(body) = files.get(&key) else {
        return Say::status("404 Not Found", "<Error><Code>NoSuchKey</Code></Error>");
    };
    let Some(part) = got.headers.get("range") else {
        return Say::ok(body.clone());
    };
    let part = part.strip_prefix("bytes=").unwrap();
    let (from, to) = part.split_once('-').unwrap();
    let (from, to): (usize, usize) = (from.parse().unwrap(), to.parse().unwrap());
    let part = &body[from..body.len().min(to + 1)];
    let of = format!("bytes {from}-{}/{}", from + part.len() - 1, body.len());
    Say::status("206 Partial Content", part).header("content-range", of)
}

fn list(files: &BTreeMap<String, Vec<u8>>, query: &str, page: usize) -> String {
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

/// A connection to a bucket there.
pub fn conn(at: SocketAddr, bucket: &str) -> Storage {
    Storage {
        provider: "other".into(),
        endpoint: format!("http://{at}"),
        bucket: bucket.into(),
        access_key_id: "key".into(),
        secret_access_key: "secret".into(),
        ..Storage::default()
    }
}
