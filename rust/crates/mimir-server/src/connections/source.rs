// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! What a saved database connection can read, asked of the database itself
//! through dbio's drivers: internal/dbsource's `Tables`, for PostgreSQL and
//! MySQL. The catalog queries are the Go server's, run read-only, so both
//! servers list the same tables, columns, keys, indexes and sizes.
//!
//! These are the team's own databases, not the server's: the catalog
//! queries are the feature, as in Go, and nothing here touches the
//! server's records (which go through stormbreaker).

use std::collections::HashMap;
use std::time::Duration;

use serde::{Deserialize, Serialize};

use super::conns;
use super::fetch::{my_bad, my_connect_failed};
use super::own::{OwnDatabase, OWN_DATABASE};
use crate::workers::remote;

/// A wait bound on one look at a database (`dbsource.Timeout`).
pub const TIMEOUT: Duration = Duration::from_secs(5 * 60);

/// How long connecting may take (the Go dialer's 30 seconds).
const CONNECT_TIMEOUT: Duration = Duration::from_secs(30);

const MAX_TABLES: usize = 500;
/// The most rows one catalog query reads (`maxCatalog`).
const MAX_CATALOG: usize = 20_000;

/// One table or view (`dbsource.Table`).
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "PascalCase", default)]
pub struct Table {
    pub name: String,
    pub rows: i64,
    #[serde(deserialize_with = "remote::list")]
    pub columns: Vec<Column>,
}

/// One column of a [`Table`] (`dbsource.Column`).
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "PascalCase", default)]
pub struct Column {
    pub name: String,
    #[serde(rename = "Type")]
    pub kind_name: String,
    pub kind: String,
    pub nullable: bool,
    pub key: bool,
    pub indexed: bool,
    pub large: bool,
    pub ref_table: String,
    pub ref_column: String,
}

/// Why a look failed: something the person can fix, worded for them (Go's
/// `ErrBadQuery`), or not.
#[derive(Debug)]
pub enum Failure {
    Bad(String),
    /// Something only the Go server reads yet: a setting dbio's drivers
    /// don't take, such as a libpq keyword or a named TLS config.
    NotHere(String),
    /// A wait ran out.
    TimedOut,
}

struct Catalog {
    tables: String,
    columns: &'static str,
    indexes: &'static str,
    foreign: &'static str,
}

fn catalog(driver: &str) -> Option<Catalog> {
    match driver {
        "postgres" => Some(Catalog {
            tables: format!(
                "SELECT n.nspname, c.relname, c.reltuples::bigint::text
FROM pg_class c JOIN pg_namespace n ON n.oid = c.relnamespace
WHERE c.relkind IN ('r', 'p', 'v', 'm') AND n.nspname NOT IN ('pg_catalog', 'information_schema')
  AND n.nspname NOT LIKE 'pg\\_%' AND has_table_privilege(c.oid, 'SELECT')
ORDER BY 1, 2 LIMIT {MAX_TABLES}"
            ),
            columns: "SELECT c.table_schema, c.table_name, c.column_name, c.data_type, c.is_nullable,
  (EXISTS (SELECT 1 FROM information_schema.table_constraints k JOIN information_schema.key_column_usage u
    ON u.constraint_name = k.constraint_name AND u.table_schema = k.table_schema AND u.table_name = k.table_name
    WHERE k.constraint_type = 'PRIMARY KEY' AND k.table_schema = c.table_schema AND k.table_name = c.table_name
      AND u.column_name = c.column_name))::text
FROM information_schema.columns c
WHERE c.table_schema NOT IN ('pg_catalog', 'information_schema') AND c.table_schema NOT LIKE 'pg\\_%'
ORDER BY c.table_schema, c.table_name, c.ordinal_position",
            indexes: "SELECT n.nspname, t.relname, a.attname, i.indisprimary::text
FROM pg_index i JOIN pg_class t ON t.oid = i.indrelid JOIN pg_namespace n ON n.oid = t.relnamespace
JOIN pg_attribute a ON a.attrelid = t.oid AND a.attnum = i.indkey[0]
WHERE n.nspname NOT IN ('pg_catalog', 'information_schema') AND n.nspname NOT LIKE 'pg\\_%'",
            foreign: "SELECT n.nspname, t.relname, a.attname, rn.nspname, rt.relname, ra.attname
FROM pg_constraint c JOIN pg_class t ON t.oid = c.conrelid JOIN pg_namespace n ON n.oid = t.relnamespace
JOIN pg_class rt ON rt.oid = c.confrelid JOIN pg_namespace rn ON rn.oid = rt.relnamespace
JOIN pg_attribute a ON a.attrelid = t.oid AND a.attnum = c.conkey[1]
JOIN pg_attribute ra ON ra.attrelid = rt.oid AND ra.attnum = c.confkey[1]
WHERE c.contype = 'f' AND array_length(c.conkey, 1) = 1",
        }),
        "mysql" => Some(Catalog {
            tables: format!(
                "SELECT '', table_name, CAST(COALESCE(table_rows, -1) AS CHAR)
FROM information_schema.tables WHERE table_schema = DATABASE() ORDER BY 2 LIMIT {MAX_TABLES}"
            ),
            columns: "SELECT '', table_name, column_name, data_type, is_nullable, IF(column_key = 'PRI', '1', '0')
FROM information_schema.columns WHERE table_schema = DATABASE() ORDER BY table_name, ordinal_position",
            indexes: "SELECT '', table_name, column_name, IF(index_name = 'PRIMARY', '1', '0')
FROM information_schema.statistics WHERE table_schema = DATABASE() AND seq_in_index = 1",
            foreign: "SELECT '', table_name, column_name, '', referenced_table_name, referenced_column_name
FROM information_schema.key_column_usage
WHERE table_schema = DATABASE() AND referenced_table_name IS NOT NULL AND ordinal_position = 1",
        }),
        _ => None,
    }
}

type Rows = Vec<Vec<String>>;

/// Which database a PostgreSQL connection reached, and at which address
/// (none through a socket) and port.
const REACHED: &str = "SELECT current_database()::text, host(inet_server_addr()), \
COALESCE(inet_server_port(), current_setting('port')::int)::text";

/// A PostgreSQL connection for reading, each wait bounded by `wait`, and
/// never the server's own database: where it really landed is asked of
/// the server it reached before anything is read.
pub(super) async fn pg_conn(
    dsn: &str,
    own: Option<&OwnDatabase>,
    wait: Duration,
) -> Result<dbio_postgres::kinetio::Conn, Failure> {
    let connect_failed = |e: &dyn std::fmt::Display| Failure::Bad(format!("couldn't connect: {e}"));
    let mut cfg: dbio_postgres::Config = dsn
        .parse()
        .map_err(|e: dbio_postgres::Error| Failure::NotHere(e.to_string()))?;
    cfg.connect_timeout(CONNECT_TIMEOUT).io_timeout(Some(wait));
    let mut conn = dbio_postgres::kinetio::Conn::connect_config(&cfg)
        .await
        .map_err(|e| connect_failed(&e))?;
    if let Some(own) = own {
        let (database, ip, port): (String, Option<String>, String) = conn
            .query_one(REACHED, &())
            .await
            .map_err(|e| connect_failed(&e))?;
        let ip = match ip {
            Some(ip) => Some(ip.parse().map_err(|_| connect_failed(&OWN_DATABASE))?),
            None => None,
        };
        if own.reached(ip, port.parse().unwrap_or(0), &database) {
            return Err(connect_failed(&OWN_DATABASE));
        }
    }
    Ok(conn)
}

/// A MySQL connection for reading, each wait bounded by `wait`, and
/// whether its DSN asks for `parseTime`.
pub(super) async fn my_conn(
    dsn: &str,
    wait: Duration,
) -> Result<(dbio_mysql::kinetio::Conn, bool), Failure> {
    let (mut cfg, parse_time) = mysql_config(dsn)?;
    cfg.io_timeout(Some(wait));
    let conn = dbio_mysql::kinetio::Conn::connect_config(&cfg)
        .await
        .map_err(|e| my_connect_failed(&e))?;
    Ok((conn, parse_time))
}

/// Runs the catalog queries in one read-only transaction.
async fn read_catalog(
    driver: &str,
    dsn: &str,
    c: &Catalog,
    own: Option<&OwnDatabase>,
) -> Result<[Rows; 4], Failure> {
    let queries = [c.tables.as_str(), c.columns, c.indexes, c.foreign];
    let mut out: [Rows; 4] = Default::default();
    match driver {
        "postgres" => {
            let bad = |e: dbio_postgres::Error| Failure::Bad(e.to_string());
            let mut conn = pg_conn(dsn, own, TIMEOUT).await?;
            let mut tx = conn
                .transaction_with(dbio_postgres::TxOptions {
                    read_only: true,
                    ..Default::default()
                })
                .await
                .map_err(|e| Failure::Bad(format!("couldn't connect: {e}")))?;
            for (slot, sql) in out.iter_mut().zip(queries) {
                let mut rows = tx.query(sql, &()).await.map_err(bad)?;
                // Past the cap the rows are read and dropped, so the
                // next query finds the connection ready.
                while let Some(row) = rows.next().await.map_err(bad)? {
                    if slot.len() >= MAX_CATALOG {
                        continue;
                    }
                    let mut cells = Vec::with_capacity(row.len());
                    for i in 0..row.len() {
                        let v: Option<String> = row.get(i).map_err(bad)?;
                        cells.push(v.unwrap_or_default());
                    }
                    slot.push(cells);
                }
            }
            let _ = tx.rollback().await;
        }
        "mysql" => {
            let (mut conn, _) = my_conn(dsn, TIMEOUT).await?;
            let mut tx = conn
                .transaction_with(dbio_mysql::TxOptions {
                    read_only: true,
                    ..Default::default()
                })
                .await
                .map_err(|e| my_connect_failed(&e))?;
            for (slot, sql) in out.iter_mut().zip(queries) {
                let mut rows = tx.query(sql, &()).await.map_err(|e| my_bad(&e))?;
                while let Some(row) = rows.next().await.map_err(|e| my_bad(&e))? {
                    if slot.len() >= MAX_CATALOG {
                        continue;
                    }
                    let mut cells = Vec::with_capacity(row.len());
                    for i in 0..row.len() {
                        let v: Option<String> = row.get(i).map_err(|e| my_bad(&e))?;
                        cells.push(v.unwrap_or_default());
                    }
                    slot.push(cells);
                }
            }
            let _ = tx.rollback().await;
        }
        other => return Err(Failure::NotHere(format!("driver {other}"))),
    }
    Ok(out)
}

/// A MySQL DSN, as go-sql-driver/mysql reads it, as dbio's settings.
fn mysql_config(dsn: &str) -> Result<(dbio_mysql::Config, bool), Failure> {
    let d = conns::parse_mysql(dsn).map_err(Failure::NotHere)?;
    let mut cfg = dbio_mysql::Config::new();
    match d.net.as_str() {
        "unix" => {
            cfg.socket(&d.addr);
        }
        "tcp" => {
            let (host, port) = crate::gourl::split_host_port(&d.addr)
                .map_err(|e| Failure::NotHere(format!("address {}: {e}", d.addr)))?;
            let port: u16 = port
                .parse()
                .map_err(|_| Failure::NotHere(format!("address {}: port", d.addr)))?;
            cfg.host(host, port);
        }
        other => return Err(Failure::NotHere(format!("network {other}"))),
    }
    // go-sql-driver's tls: true checks the certificate and the name,
    // skip-verify and preferred check neither.
    let ssl = match d.tls.as_str() {
        "true" => dbio_mysql::SslMode::VerifyIdentity,
        "skip-verify" => dbio_mysql::SslMode::Required,
        "preferred" => dbio_mysql::SslMode::Preferred,
        "" | "false" => dbio_mysql::SslMode::Disabled,
        other => return Err(Failure::NotHere(format!("tls={other}"))),
    };
    cfg.user(&d.user)
        .password(&d.passwd)
        .database(&d.db_name)
        .ssl_mode(ssl)
        .connect_timeout(CONNECT_TIMEOUT)
        .io_timeout(Some(TIMEOUT));
    Ok((cfg, d.parse_time))
}

/// How a query names schema.table: the bare name in PostgreSQL's public
/// schema and wherever there is no schema.
fn table_name(schema: &str, name: &str) -> String {
    if schema.is_empty() || schema == "public" {
        name.to_owned()
    } else {
        format!("{schema}.{name}")
    }
}

/// Go's `kindOf`.
pub fn kind_of(t: &str) -> (&'static str, bool) {
    let t = t.to_lowercase();
    let has = |s: &str| t.contains(s);
    if has("int")
        || has("numeric")
        || has("decimal")
        || has("real")
        || has("double")
        || has("float")
        || has("money")
        || t == "serial"
        || t == "bigserial"
    {
        ("number", false)
    } else if has("bool") || t == "bit" {
        ("bool", false)
    } else if has("date") || has("time") {
        ("time", false)
    } else if has("longtext")
        || has("mediumtext")
        || has("json")
        || has("blob")
        || t == "bytea"
        || t == "xml"
    {
        ("text", true)
    } else if has("char") || has("text") || t == "uuid" || has("enum") || t.is_empty() {
        ("text", false)
    } else {
        ("other", false)
    }
}

fn cell(r: &[String], i: usize) -> &str {
    r.get(i).map(String::as_str).unwrap_or("")
}

/// Go's `dbsource.Tables` for a PostgreSQL or MySQL database, or one read
/// through workers.
pub async fn tables(
    driver: &str,
    dsn: &str,
    own: Option<&OwnDatabase>,
) -> Result<Vec<Table>, Failure> {
    if driver == conns::REMOTE {
        return remote::tables(dsn).await;
    }
    let Some(c) = catalog(driver) else {
        return Err(Failure::NotHere(format!("driver {driver}")));
    };
    if dsn.trim().is_empty() {
        return Err(Failure::Bad("the connection is empty".to_owned()));
    }
    let [tabs, cols, idx, fks] = read_catalog(driver, dsn, &c, own).await?;
    let mut out: Vec<Table> = Vec::new();
    let mut by_name: HashMap<String, usize> = HashMap::new();
    for r in &tabs {
        let mut t = Table {
            name: table_name(cell(r, 0), cell(r, 1)),
            rows: -1,
            columns: Vec::new(),
        };
        if let Ok(n) = cell(r, 2).parse::<f64>() {
            if n >= 0.0 {
                t.rows = n as i64;
            }
        }
        by_name.insert(t.name.clone(), out.len());
        out.push(t);
    }
    for r in &cols {
        let Some(&i) = by_name.get(&table_name(cell(r, 0), cell(r, 1))) else {
            continue;
        };
        let (kind, large) = kind_of(cell(r, 3));
        let key = matches!(cell(r, 5), "1" | "true");
        let Some(t) = out.get_mut(i) else { continue };
        t.columns.push(Column {
            name: cell(r, 2).to_owned(),
            kind_name: cell(r, 3).to_lowercase(),
            kind: kind.to_owned(),
            large,
            nullable: matches!(cell(r, 4), "YES" | "1" | "true"),
            key,
            // A primary key is always indexed.
            indexed: key,
            ..Column::default()
        });
    }
    fn col<'a>(
        out: &'a mut [Table],
        by_name: &HashMap<String, usize>,
        table: String,
        name: &str,
    ) -> Option<&'a mut Column> {
        let i = *by_name.get(&table)?;
        out.get_mut(i)?.columns.iter_mut().find(|c| c.name == name)
    }
    for r in &idx {
        if let Some(c) = col(
            &mut out,
            &by_name,
            table_name(cell(r, 0), cell(r, 1)),
            cell(r, 2),
        ) {
            c.indexed = true;
            if matches!(cell(r, 3), "1" | "true") {
                c.key = true;
            }
        }
    }
    for r in &fks {
        if let Some(c) = col(
            &mut out,
            &by_name,
            table_name(cell(r, 0), cell(r, 1)),
            cell(r, 2),
        ) {
            c.ref_table = table_name(cell(r, 3), cell(r, 4));
            c.ref_column = cell(r, 5).to_owned();
        }
    }
    out.sort_by(|a, b| a.name.cmp(&b.name));
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn kinds_and_names_as_go() {
        for (t, want) in [
            ("bigint", ("number", false)),
            ("DOUBLE PRECISION", ("number", false)),
            ("bigserial", ("number", false)),
            ("boolean", ("bool", false)),
            ("bit", ("bool", false)),
            ("timestamp with time zone", ("time", false)),
            ("jsonb", ("text", true)),
            ("longtext", ("text", true)),
            ("bytea", ("text", true)),
            ("character varying", ("text", false)),
            ("uuid", ("text", false)),
            ("enum", ("text", false)),
            ("", ("text", false)),
            ("cidr", ("other", false)),
            // Go matches "int" anywhere, so these are numbers too.
            ("point", ("number", false)),
            ("interval", ("number", false)),
        ] {
            assert_eq!(kind_of(t), want, "{t}");
        }
        assert_eq!(table_name("", "t"), "t");
        assert_eq!(table_name("public", "t"), "t");
        assert_eq!(table_name("sales", "t"), "sales.t");
    }

    #[test]
    fn mysql_settings_from_a_dsn() {
        assert!(mysql_config("u:p@tcp(db:3306)/shop?tls=true").is_ok());
        assert!(mysql_config("u:p@unix(/tmp/m.sock)/shop").is_ok());
        assert!(matches!(
            mysql_config("u:p@tcp6(db)/shop"),
            Err(Failure::NotHere(_))
        ));
        assert!(matches!(mysql_config("junk"), Err(Failure::NotHere(_))));
    }
}
