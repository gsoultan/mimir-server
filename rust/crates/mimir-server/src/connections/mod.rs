// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! Saved connections: the databases, buckets and web APIs a team reads
//! data from (internal/conns, and internal/api's connections.go).
//!
//! Listing, viewing, making, changing and deleting them, and reading a
//! pasted connection string, are served here, as are testing storage and
//! web APIs, and testing, listing tables, building, checking and previewing
//! queries on PostgreSQL and MySQL databases, here or through workers.
//! Connections to SQLite files stay listed, but nothing reads them.

pub mod build;
pub mod check;
pub mod conns;
pub mod fetch;
mod govalue;
pub mod json;
mod mydsn;
pub mod own;
mod pgdsn;
pub mod service;
pub mod source;
pub mod store;
pub mod webapi;

use std::collections::HashMap;

use serde_json::Value;

/// How a connection reaches its source, as Go's `conns.Settings` holds it
/// (the `settings` column).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Settings {
    pub host: String,
    pub port: i64,
    pub database: String,
    pub user: String,
    pub ssl: String,
    pub path: String,
    pub raw: bool,
    pub endpoint: String,
    pub region: String,
    pub account_id: String,
    pub bucket: String,
    pub access_key_id: String,
    pub address: String,
    pub auth: String,
    pub key_in: String,
    pub key_name: String,
    pub username: String,
    pub headers: HashMap<String, String>,
    pub via: Vec<String>,
}

impl Settings {
    /// Reads the column as Go's encoding/json does: what is missing stays
    /// empty.
    pub fn from_json(v: &Value) -> Settings {
        let s = |k: &str| {
            v.get(k)
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_owned()
        };
        Settings {
            host: s("host"),
            port: v.get("port").and_then(Value::as_i64).unwrap_or_default(),
            database: s("database"),
            user: s("user"),
            ssl: s("ssl"),
            path: s("path"),
            raw: v.get("raw").and_then(Value::as_bool).unwrap_or(false),
            endpoint: s("endpoint"),
            region: s("region"),
            account_id: s("account_id"),
            bucket: s("bucket"),
            access_key_id: s("access_key_id"),
            address: s("address"),
            auth: s("auth"),
            key_in: s("key_in"),
            key_name: s("key_name"),
            username: s("username"),
            headers: v
                .get("headers")
                .and_then(Value::as_object)
                .map(|m| {
                    m.iter()
                        .filter_map(|(k, x)| x.as_str().map(|x| (k.clone(), x.to_owned())))
                        .collect()
                })
                .unwrap_or_default(),
            via: v
                .get("via")
                .and_then(Value::as_array)
                .map(|a| {
                    a.iter()
                        .filter_map(|x| x.as_str().map(str::to_owned))
                        .collect()
                })
                .unwrap_or_default(),
        }
    }
}

/// One line saying where a connection points. Go's `conns.Summary`.
pub fn summary(kind: &str, s: &Settings) -> String {
    match kind {
        "postgres" | "mysql" => {
            if s.raw {
                "connection string".to_owned()
            } else {
                format!("{}:{} / {}", s.host, s.port, s.database)
            }
        }
        "sqlite" => s.path.clone(),
        "s3" | "r2" | "other" => format!("bucket {}", s.bucket),
        "webapi" => s.address.clone(),
        _ => String::new(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn summaries_as_go_writes_them() {
        let v = serde_json::json!({"host":"db","port":5432,"database":"shop","user":"u","ssl":"prefer"});
        let s = Settings::from_json(&v);
        assert_eq!(summary("postgres", &s), "db:5432 / shop");
        let raw = Settings {
            raw: true,
            ..Settings::default()
        };
        assert_eq!(summary("mysql", &raw), "connection string");
        let b = Settings::from_json(&serde_json::json!({"bucket":"b1"}));
        assert_eq!(summary("r2", &b), "bucket b1");
        assert_eq!(summary("nope", &b), "");
    }
}
