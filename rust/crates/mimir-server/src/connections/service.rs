// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! `ConnectionService`, answered as internal/api's connections.go answers
//! it: listing, viewing, making, changing and deleting saved connections,
//! reading a pasted connection string, and trying a PostgreSQL or MySQL
//! database and listing its tables through dbio. The rest that reaches an
//! outside source (SQLite files, databases read through workers, storage,
//! web APIs, queries) is passed to the Go server.

use std::rc::Rc;

use kakarot::grpcx::{self, Named};
use kakarot::{Code, Ctx, Endpoint, Error, Result};
use mimir_api::mimir::v1 as pb;
use stormbreaker::driver::postgres::AsyncPgDb;

use super::build;
use super::check;
use super::conns::{self, REMOTE};
use super::fetch;
use super::own;
use super::source;
use super::store::{self, Connection, Delete, New, Write};
use super::webapi;
use super::{summary, Settings};
use crate::accounts::service::{actor, clean_name, timestamp, valid_id, Recorder};
use crate::auth::{self, internal, Guard, Principal};
use crate::db::Database;
use crate::front::pass_to_go;
use crate::secret::SecretBox;
use crate::storage;
use crate::text::go_quote;
use crate::workers::remote;

kakarot::grpc_service!(pub ConnectionService = "mimir.v1.ConnectionService");

/// What the connection calls read from.
#[derive(Clone)]
pub struct Connections {
    db: Database,
    record: Recorder,
    secrets: Option<SecretBox>,
    /// The server's data directory (`-data`), which no SQLite connection
    /// may point into.
    data: String,
}

impl Connections {
    pub fn new(
        db: Database,
        record: Recorder,
        secrets: Option<SecretBox>,
        data: String,
    ) -> Connections {
        Connections {
            db,
            record,
            secrets,
            data,
        }
    }

    async fn db(&self) -> Result<AsyncPgDb> {
        self.db.get().await.map_err(|e| internal("database", e))
    }

    fn secrets(&self) -> Result<&SecretBox> {
        self.secrets.as_ref().ok_or_else(|| {
            internal(
                "connection secret",
                "no secret key: start the Go server once to make it",
            )
        })
    }

    /// The service, behind `guard`.
    pub fn service(&self, guard: &Guard) -> grpcx::Service<ConnectionService> {
        let s = Rc::new(self.clone());
        let svc = grpcx::Service::<ConnectionService>::new(&[]);
        svc.intercept(guard.interceptor());
        svc.unary(
            "ListConnections",
            endpoint(&s, Connections::list_connections),
        );
        svc.unary("GetConnection", endpoint(&s, Connections::get_connection));
        svc.unary(
            "CreateConnection",
            endpoint(&s, Connections::create_connection),
        );
        svc.unary(
            "UpdateConnection",
            endpoint(&s, Connections::update_connection),
        );
        svc.unary(
            "ParseConnectionString",
            endpoint(&s, Connections::parse_connection_string),
        );
        svc.unary("ListTables", endpoint(&s, Connections::list_tables));
        svc.unary("BuildQuery", endpoint(&s, Connections::build_query));
        svc.unary("PreviewQuery", endpoint(&s, Connections::preview_query));
        svc.unary("CheckQuery", endpoint(&s, Connections::check_query));
        svc.unary("TestConnection", endpoint(&s, Connections::test_connection));
        svc.unary(
            "DeleteConnection",
            endpoint(&s, Connections::delete_connection),
        );
        svc
    }

    /// One of the caller's team's connections, or "No such connection.".
    pub(crate) async fn owned(
        &self,
        db: &AsyncPgDb,
        p: &Principal,
        id: &str,
    ) -> Result<Connection> {
        let missing = || Error::new(Code::NOT_FOUND, "No such connection.");
        if !valid_id(id) {
            return Err(missing());
        }
        match store::get(db, self.secrets()?, id).await? {
            Some(c) if c.team_id == p.team() => Ok(c),
            _ => Err(missing()),
        }
    }

    async fn list_connections(
        &self,
        ctx: Ctx,
        _req: pb::ListConnectionsRequest,
    ) -> Result<pb::ListConnectionsResponse> {
        let p = caller(&ctx)?;
        let db = self.db().await?;
        let mut connections = Vec::new();
        for c in store::list(&db, self.secrets()?, p.team()).await? {
            let uses = store::uses(&db, &c.id).await?;
            connections.push(connection_proto(&c, uses.len()));
        }
        Ok(pb::ListConnectionsResponse { connections })
    }

    async fn get_connection(
        &self,
        ctx: Ctx,
        req: pb::GetConnectionRequest,
    ) -> Result<pb::GetConnectionResponse> {
        let p = caller(&ctx)?;
        let db = self.db().await?;
        let c = self.owned(&db, p, &req.id).await?;
        let uses = store::uses(&db, &c.id).await?;
        Ok(pb::GetConnectionResponse {
            connection: Some(connection_proto(&c, uses.len())),
            uses: uses
                .into_iter()
                .map(|u| pb::ConnectionUse {
                    kind: u.kind.to_owned(),
                    id: u.id,
                    name: u.name,
                })
                .collect(),
        })
    }

    async fn create_connection(
        &self,
        ctx: Ctx,
        req: pb::CreateConnectionRequest,
    ) -> Result<pb::CreateConnectionResponse> {
        let p = caller(&ctx)?;
        let name = clean_name("connection", &req.name)?;
        let kind = req.kind.as_str();
        let settings = clean_connection(kind, req.settings.as_ref(), &req.secret)?;
        let db = self.db().await?;
        self.check_via(&db, &settings.via).await?;
        let (driver, dsn) = conns::source(kind, &settings, &req.secret);
        self.check_source(&driver, &dsn)?;
        let new = New {
            name: &name,
            kind,
            settings: &settings,
            secret: &req.secret,
            team: p.team(),
            created_by: &actor(p),
        };
        let c = match store::create(&db, self.secrets()?, new).await? {
            Write::Done(c) => c,
            Write::NameTaken => return Err(name_taken(&name)),
        };
        self.record
            .audit(
                p,
                "connection.create",
                &c.name,
                &summary(&c.kind, &c.settings),
            )
            .await;
        Ok(pb::CreateConnectionResponse {
            connection: Some(connection_proto(&c, 0)),
        })
    }

    async fn update_connection(
        &self,
        ctx: Ctx,
        req: pb::UpdateConnectionRequest,
    ) -> Result<pb::UpdateConnectionResponse> {
        let p = caller(&ctx)?;
        let db = self.db().await?;
        let mut c = self.owned(&db, p, &req.id).await?;
        c.name = clean_name("connection", &req.name)?;
        if !req.keep_secret {
            c.secret = req.secret.clone();
        }
        c.settings = clean_connection(&c.kind, req.settings.as_ref(), &c.secret)?;
        self.check_via(&db, &c.settings.via).await?;
        let (driver, dsn) = conns::source(&c.kind, &c.settings, &c.secret);
        self.check_source(&driver, &dsn)?;
        let c = match store::update(&db, self.secrets()?, &c).await? {
            Write::Done(c) => c,
            // Go words this one with the name as sent, before trimming.
            Write::NameTaken => return Err(name_taken(&req.name)),
        };
        let uses = store::uses(&db, &c.id).await?;
        self.record
            .audit(
                p,
                "connection.update",
                &c.name,
                &summary(&c.kind, &c.settings),
            )
            .await;
        Ok(pb::UpdateConnectionResponse {
            connection: Some(connection_proto(&c, uses.len())),
        })
    }

    async fn parse_connection_string(
        &self,
        _ctx: Ctx,
        req: pb::ParseConnectionStringRequest,
    ) -> Result<pb::ParseConnectionStringResponse> {
        let (settings, secret) =
            conns::parse(&req.kind, req.connection_string.trim()).map_err(bad_connection)?;
        Ok(pb::ParseConnectionStringResponse {
            settings: Some(settings_proto(&settings)),
            secret,
        })
    }

    /// Go's `checkVia`: the workers a connection reads through exist.
    async fn check_via(&self, db: &AsyncPgDb, via: &[String]) -> Result<()> {
        for id in via {
            if !store::worker_exists(db, id).await? {
                return Err(invalid(
                    "One of the workers picked to read this database was deleted. Pick another.",
                ));
            }
        }
        Ok(())
    }

    /// Go's `checkSource`: never the server's own database or files.
    pub(crate) fn check_source(&self, driver: &str, dsn: &str) -> Result<()> {
        let mut driver = driver.to_owned();
        let mut dsn = dsn.trim().to_owned();
        if driver == REMOTE {
            // The worker opens the database on its own network; a saved
            // connection's workers and driver are already checked.
            let v: serde_json::Value = serde_json::from_str(&dsn).unwrap_or_default();
            driver = v["driver"].as_str().unwrap_or_default().to_owned();
            dsn = v["dsn"].as_str().unwrap_or_default().trim().to_owned();
        }
        if driver == "sqlite" {
            let bad = || invalid("That file path isn't valid.");
            let path = own::sqlite_path(&dsn).ok_or_else(bad)?;
            if own::inside_data(&path, &self.data).ok_or_else(bad)? {
                return Err(invalid(
                    "That file is part of this server's own data. Point at another database.",
                ));
            }
        }
        if driver == "postgres" {
            if let Some(ours) = self.db.url() {
                if own::is_own_database(ours, &dsn) {
                    return Err(invalid(
                        "That is this server's own database. Point at another database.",
                    ));
                }
            }
        }
        Ok(())
    }

    /// Go's `ListTables`: what a saved database connection can read.
    async fn list_tables(
        &self,
        ctx: Ctx,
        req: pb::ListTablesRequest,
    ) -> Result<pb::ListTablesResponse> {
        let p = caller(&ctx)?;
        let db = self.db().await?;
        let c = self.owned(&db, p, &req.connection_id).await?;
        drop(db);
        if !conns::is_database(&c.kind) {
            return Err(invalid("Pick a database connection."));
        }
        let (driver, dsn) = conns::source(&c.kind, &c.settings, &c.secret);
        self.check_source(&driver, &dsn)?;
        let tables = match self.tables(&ctx, &driver, &dsn).await? {
            Ok(t) => t,
            Err(msg) => return Err(invalid(&sentence(&msg))),
        };
        Ok(pb::ListTablesResponse {
            tables: tables
                .into_iter()
                .map(|t| pb::DbTable {
                    name: t.name,
                    rows: t.rows,
                    columns: t
                        .columns
                        .into_iter()
                        .map(|c| pb::DbColumn {
                            name: c.name,
                            r#type: c.kind_name,
                            kind: c.kind,
                            nullable: c.nullable,
                            key: c.key,
                            indexed: c.indexed,
                            large: c.large,
                            ref_table: c.ref_table,
                            ref_column: c.ref_column,
                        })
                        .collect(),
                })
                .collect(),
        })
    }

    /// Go's `BuildQuery`: the SQL for what was picked, in the connection's
    /// dialect.
    async fn build_query(
        &self,
        ctx: Ctx,
        req: pb::BuildQueryRequest,
    ) -> Result<pb::BuildQueryResponse> {
        let p = caller(&ctx)?;
        let db = self.db().await?;
        let c = self.owned(&db, p, &req.connection_id).await?;
        drop(db);
        if !conns::is_database(&c.kind) {
            return Err(invalid("Pick a database connection to build a query."));
        }
        let sp = req.spec.unwrap_or_default();
        let spec = build::Spec {
            table: sp.table,
            columns: sp.columns,
            join: sp
                .join
                .filter(|j| !j.table.is_empty())
                .map(|j| build::Join {
                    table: j.table,
                    column: j.column,
                    r#ref: j.r#ref,
                    columns: j.columns,
                }),
            filters: sp
                .filters
                .into_iter()
                .map(|f| build::Filter {
                    column: f.column,
                    op: f.op,
                    value: f.value,
                    unit: f.unit,
                })
                .collect(),
            order_by: sp.order_by,
            desc: sp.desc,
            limit: sp.limit,
            renames: sp
                .renames
                .into_iter()
                .map(|r| build::Rename {
                    column: r.column,
                    joined: r.joined,
                    name: r.name,
                })
                .collect(),
            measures: sp
                .measures
                .into_iter()
                .map(|m| build::Measure {
                    r#fn: m.r#fn,
                    column: m.column,
                    joined: m.joined,
                    name: m.name,
                })
                .collect(),
        };
        let query = build::build(&c.kind, &spec).map_err(|msg| invalid(&sentence(&msg)))?;
        Ok(pb::BuildQueryResponse { query })
    }

    /// Go's `databaseSource`: the driver and DSN of a saved database
    /// connection, checked against the server's own data.
    pub async fn database_source(&self, ctx: &Ctx, id: &str) -> Result<(String, String)> {
        let p = caller(ctx)?;
        let db = self.db().await?;
        let c = self.owned(&db, p, id).await?;
        drop(db);
        if !conns::is_database(&c.kind) {
            return Err(invalid("Pick a database connection."));
        }
        let (driver, dsn) = conns::source(&c.kind, &c.settings, &c.secret);
        self.check_source(&driver, &dsn)?;
        Ok((driver, dsn))
    }

    /// Go's `PreviewQuery`: a query run read-only, its first rows, what
    /// each column holds and how many rows there are.
    async fn preview_query(
        &self,
        ctx: Ctx,
        req: pb::PreviewQueryRequest,
    ) -> Result<pb::PreviewQueryResponse> {
        let (driver, dsn) = self.database_source(&ctx, &req.connection_id).await?;
        let query = req.query.trim();
        if query.is_empty() {
            return Err(invalid("Write or build a query first."));
        }
        if !fetch::reads(&driver) {
            return Err(pass_to_go(
                &ctx,
                "Reading this kind of database isn't served here yet.",
            ));
        }
        let own = self.db.url().and_then(own::OwnDatabase::new);
        let p = match fetch::preview(&driver, &dsn, own.as_ref(), query).await {
            Ok(p) => p,
            Err(f) => return Err(self.query_failed(&ctx, f)),
        };
        Ok(pb::PreviewQueryResponse {
            columns: p
                .columns
                .into_iter()
                .zip(p.kinds)
                .map(|(name, kind)| pb::PreviewColumn {
                    name,
                    kind: kind.to_owned(),
                })
                .collect(),
            sample: p
                .rows
                .into_iter()
                .map(|values| pb::PreviewRow { values })
                .collect(),
            rows: p.total,
        })
    }

    /// Go's `CheckQuery`: plans a query without running it and says how to
    /// make it faster.
    async fn check_query(
        &self,
        ctx: Ctx,
        req: pb::CheckQueryRequest,
    ) -> Result<pb::CheckQueryResponse> {
        let (driver, dsn) = self.database_source(&ctx, &req.connection_id).await?;
        let query = req.query.trim();
        if query.is_empty() {
            return Err(invalid("Write or build a query first."));
        }
        let tables = match self.tables(&ctx, &driver, &dsn).await? {
            Ok(t) => t,
            Err(msg) => return Err(invalid(&sentence(&msg))),
        };
        let own = self.db.url().and_then(own::OwnDatabase::new);
        let plan = match check::explain(&driver, &dsn, own.as_ref(), query, &tables).await {
            Ok(p) => p,
            Err(f) => return Err(self.query_failed(&ctx, f)),
        };
        let tips = check::advise(&check::Advice {
            driver: &remote::dialect(&driver, &dsn),
            query,
            plan: &plan,
            tables: &tables,
            target: req.target.trim(),
            keep_learning: req.keep_learning,
        });
        Ok(pb::CheckQueryResponse {
            rows_read: plan.rows_read,
            rows_out: plan.rows_out,
            steps: plan
                .steps
                .into_iter()
                .map(|s| pb::PlanStep {
                    kind: s.kind,
                    table: s.table,
                    rows: s.rows,
                    columns: s.columns,
                })
                .collect(),
            tips: tips
                .into_iter()
                .map(|t| pb::QueryTip {
                    level: t.level,
                    kind: t.kind,
                    title: t.title,
                    why: t.why,
                    sql: t.sql,
                    query: t.query,
                })
                .collect(),
        })
    }

    /// Go's `mapQuery`: a reason people can act on, or the Go server.
    fn query_failed(&self, ctx: &Ctx, f: source::Failure) -> Error {
        match f {
            source::Failure::Bad(msg) => invalid(&sentence(&msg)),
            source::Failure::TimedOut => invalid("The database took too long to answer."),
            source::Failure::NotHere(why) => pass_to_go(
                ctx,
                &format!("Reading this database isn't served here yet ({why})."),
            ),
        }
    }

    /// Go's `TestConnection`: connects and says what it found. A connection
    /// that doesn't work is a result, not an error, so people can read
    /// why. Databases read through workers and SQLite files are still
    /// tried by the Go server.
    async fn test_connection(
        &self,
        ctx: Ctx,
        req: pb::TestConnectionRequest,
    ) -> Result<pb::TestConnectionResponse> {
        let p = caller(&ctx)?;
        let mut saved = None;
        let mut kind = req.kind.clone();
        let mut secret = req.secret.clone();
        if !req.id.is_empty() {
            let db = self.db().await?;
            let c = self.owned(&db, p, &req.id).await?;
            kind = c.kind.clone();
            if req.settings.is_none() || req.keep_secret {
                secret = c.secret.clone();
            }
            saved = Some(c);
        }
        let settings = match (&req.settings, &saved) {
            (None, Some(c)) => c.settings.clone(),
            _ => clean_connection(&kind, req.settings.as_ref(), &secret)?,
        };
        let path = req.path.trim();
        let res = if conns::is_storage(&kind) {
            try_storage(&conns::storage(&kind, &settings, &secret), path).await
        } else if kind == webapi::DRIVER {
            let (_, dsn) = conns::source(&kind, &settings, &secret);
            match webapi::fetch(&dsn, path, webapi::MAX_ROWS, 1).await {
                Ok(answer) => Ok(read_api(answer)),
                Err(source::Failure::Bad(why) | source::Failure::NotHere(why)) => Err(why),
                Err(source::Failure::TimedOut) => Err("the API took too long to answer".into()),
            }
        } else if conns::is_database(&kind) {
            let (driver, dsn) = conns::source(&kind, &settings, &secret);
            self.check_source(&driver, &dsn)?;
            self.tables(&ctx, &driver, &dsn)
                .await?
                .map(|t| read_tables(t.len()))
        } else {
            return Err(invalid("Choose what to connect."));
        };
        let res = res.unwrap_or_else(|why| pb::TestConnectionResponse {
            message: sentence(&why),
            ..Default::default()
        });
        // Recorded only when it was a test of the connection as saved.
        if let Some(c) = &saved {
            if req.settings.is_none() || (settings == c.settings && secret == c.secret) {
                let db = self.db().await?;
                // A failure is logged where it's made; the answer stands.
                let _ = store::set_check(&db, &c.id, res.ok, &res.message).await;
            }
        }
        Ok(res)
    }

    /// The tables a PostgreSQL or MySQL database lists, read here through
    /// dbio; `Ok(Err(why))` when it can't be read, in words for people. A
    /// database this server doesn't read yet goes to the Go server.
    async fn tables(
        &self,
        ctx: &Ctx,
        driver: &str,
        dsn: &str,
    ) -> Result<std::result::Result<Vec<source::Table>, String>> {
        if !fetch::reads(driver) {
            return Err(pass_to_go(
                ctx,
                "Reading this kind of database isn't served here yet.",
            ));
        }
        let own = self.db.url().and_then(own::OwnDatabase::new);
        match source::tables(driver, dsn, own.as_ref()).await {
            Ok(t) => Ok(Ok(t)),
            Err(source::Failure::Bad(msg)) => Ok(Err(msg)),
            Err(source::Failure::TimedOut) => {
                Ok(Err("the database took too long to answer".into()))
            }
            Err(source::Failure::NotHere(why)) => Err(pass_to_go(
                ctx,
                &format!("Reading this database isn't served here yet ({why})."),
            )),
        }
    }

    async fn delete_connection(
        &self,
        ctx: Ctx,
        req: pb::DeleteConnectionRequest,
    ) -> Result<pb::DeleteConnectionResponse> {
        let p = caller(&ctx)?;
        let db = self.db().await?;
        let c = self.owned(&db, p, &req.id).await?;
        if let Delete::InUse = store::delete(&db, &c.id).await? {
            return Err(Error::new(
                auth::failed_precondition(),
                "Something still reads through this connection. Move it to another connection or delete it first.",
            ));
        }
        self.record.audit(p, "connection.delete", &c.name, "").await;
        Ok(pb::DeleteConnectionResponse {})
    }
}

fn invalid(msg: &str) -> Error {
    Error::new(Code::INVALID, msg)
}

fn name_taken(name: &str) -> Error {
    Error::new(
        Code::CONFLICT,
        format!(
            "There's already a connection called {}. Pick another name.",
            go_quote(name)
        ),
    )
}

/// Whether storage lets the key list `path`, and how many files it finds.
async fn try_storage(
    conn: &conns::Storage,
    path: &str,
) -> std::result::Result<pb::TestConnectionResponse, String> {
    let files = storage::Client::new(conn)?.list(path, 1000).await?.len();
    Ok(pb::TestConnectionResponse {
        ok: true,
        message: match files {
            1 => "Connected. Found 1 file.".to_owned(),
            n if n >= 1000 => "Connected. Found more than 1,000 files.".to_owned(),
            n => format!("Connected. Found {n} files."),
        },
        files: i64::try_from(files).unwrap_or(i64::MAX),
        ..Default::default()
    })
}

/// What a web API's answer says of the connection.
fn read_api(answer: webapi::Answer) -> pb::TestConnectionResponse {
    let rows = answer.rows.len();
    pb::TestConnectionResponse {
        ok: true,
        message: if rows == 1 {
            "Connected. Read 1 row.".to_owned()
        } else {
            format!("Connected. Read {rows} rows.")
        },
        columns: answer.columns,
        rows: i64::try_from(rows).unwrap_or(i64::MAX),
        found: answer.found,
        sample: answer
            .rows
            .into_iter()
            .take(5)
            .map(|values| pb::Row { values })
            .collect(),
        ..Default::default()
    }
}

/// What reading a database's tables says of the connection.
fn read_tables(tables: usize) -> pb::TestConnectionResponse {
    pb::TestConnectionResponse {
        ok: true,
        message: if tables == 1 {
            "Connected. This user can read 1 table.".to_owned()
        } else {
            format!("Connected. This user can read {tables} tables.")
        },
        tables: i32::try_from(tables).unwrap_or(i32::MAX),
        ..Default::default()
    }
}

/// Go's `sentence`: trimmed, a capital first and a full stop last.
fn sentence(msg: &str) -> String {
    let msg = msg.trim();
    let mut chars = msg.chars();
    let Some(first) = chars.next() else {
        return String::new();
    };
    let mut out: String = first.to_uppercase().collect();
    out.push_str(chars.as_str());
    if !out.ends_with('.') {
        out.push('.');
    }
    out
}

/// Go's `badConnection`: the reason, as a sentence.
fn bad_connection(msg: String) -> Error {
    invalid(&sentence(&msg))
}

/// Go's `cleanConnection`.
fn clean_connection(
    kind: &str,
    p: Option<&pb::ConnectionSettings>,
    secret: &str,
) -> Result<Settings> {
    conns::clean(kind, &settings_of(p), secret).map_err(bad_connection)
}

/// Go's `settingsOf`.
fn settings_of(p: Option<&pb::ConnectionSettings>) -> Settings {
    let Some(p) = p else {
        return Settings::default();
    };
    Settings {
        host: p.host.clone(),
        port: i64::from(p.port),
        database: p.database.clone(),
        user: p.user.clone(),
        ssl: p.ssl.clone(),
        path: p.path.clone(),
        raw: p.raw,
        endpoint: p.endpoint.clone(),
        region: p.region.clone(),
        account_id: p.account_id.clone(),
        bucket: p.bucket.clone(),
        access_key_id: p.access_key_id.clone(),
        address: p.address.clone(),
        auth: p.auth.clone(),
        key_in: p.key_in.clone(),
        key_name: p.key_name.clone(),
        username: p.username.clone(),
        headers: p.headers.clone(),
        via: p.via.clone(),
    }
}

fn settings_proto(s: &Settings) -> pb::ConnectionSettings {
    pb::ConnectionSettings {
        host: s.host.clone(),
        // Go's int32(s.Port), which wraps.
        port: s.port as i32,
        database: s.database.clone(),
        user: s.user.clone(),
        ssl: s.ssl.clone(),
        path: s.path.clone(),
        raw: s.raw,
        endpoint: s.endpoint.clone(),
        region: s.region.clone(),
        account_id: s.account_id.clone(),
        bucket: s.bucket.clone(),
        access_key_id: s.access_key_id.clone(),
        address: s.address.clone(),
        auth: s.auth.clone(),
        key_in: s.key_in.clone(),
        key_name: s.key_name.clone(),
        username: s.username.clone(),
        headers: s.headers.clone(),
        via: s.via.clone(),
    }
}

/// A connection as the API shows it: never its secret, only whether it
/// has one. Go's `connectionProto`.
fn connection_proto(c: &Connection, uses: usize) -> pb::SavedConnection {
    pb::SavedConnection {
        id: c.id.clone(),
        name: c.name.clone(),
        kind: c.kind.clone(),
        settings: Some(settings_proto(&c.settings)),
        has_secret: !c.secret.is_empty(),
        summary: summary(&c.kind, &c.settings),
        check_time: c.check_time.map(timestamp),
        check_ok: c.check_ok,
        check_message: c.check_message.clone(),
        uses: i32::try_from(uses).unwrap_or(i32::MAX),
        created_by: c.created_by.clone(),
        create_time: Some(timestamp(c.created)),
    }
}

/// The paths of the methods served, for the front.
pub fn paths(svc: &grpcx::Service<ConnectionService>) -> Vec<String> {
    svc.methods()
        .into_iter()
        .map(|m| format!("/{}/{m}", ConnectionService::NAME))
        .collect()
}

/// The methods served here for some requests only, the rest passed to the
/// Go server (see [`crate::front::Front::partly`]).
pub fn partly() -> Vec<String> {
    ["ListTables", "TestConnection", "PreviewQuery", "CheckQuery"]
        .iter()
        .map(|m| format!("/{}/{m}", ConnectionService::NAME))
        .collect()
}

/// An endpoint calling `f` on the shared state.
fn endpoint<Req, Resp, F>(s: &Rc<Connections>, f: F) -> Endpoint<Req, Resp>
where
    Req: 'static,
    Resp: 'static,
    F: AsyncFn(&Connections, Ctx, Req) -> Result<Resp> + 'static,
{
    let s = s.clone();
    let f = Rc::new(f);
    Endpoint::new(async move |ctx: Ctx, req: Req| f(&s, ctx, req).await)
}

fn caller(ctx: &Ctx) -> Result<&Principal> {
    auth::principal(ctx).ok_or_else(|| Error::new(Code::UNAUTHORIZED, "Sign in to continue."))
}
