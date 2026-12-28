// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! `ConnectionService`, answered as internal/api's connections.go answers
//! it: `ListConnections`, `GetConnection` and `DeleteConnection` so far.

use std::rc::Rc;

use kakarot::grpcx::{self, Named};
use kakarot::{Code, Ctx, Endpoint, Error, Result};
use mimir_api::mimir::v1 as pb;
use stormbreaker::driver::postgres::AsyncPgDb;

use super::store::{self, Connection, Delete};
use super::{summary, Settings};
use crate::accounts::service::{timestamp, valid_id, Recorder};
use crate::auth::{self, internal, Guard, Principal};
use crate::db::Database;
use crate::secret::SecretBox;

kakarot::grpc_service!(pub ConnectionService = "mimir.v1.ConnectionService");

/// What the connection calls read from.
#[derive(Clone)]
pub struct Connections {
    db: Database,
    record: Recorder,
    secrets: Option<SecretBox>,
}

impl Connections {
    pub fn new(db: Database, record: Recorder, secrets: Option<SecretBox>) -> Connections {
        Connections {
            db,
            record,
            secrets,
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
            "DeleteConnection",
            endpoint(&s, Connections::delete_connection),
        );
        svc
    }

    /// One of the caller's team's connections, or "No such connection.".
    async fn owned(&self, db: &AsyncPgDb, p: &Principal, id: &str) -> Result<Connection> {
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

fn settings_proto(s: &Settings) -> pb::ConnectionSettings {
    pb::ConnectionSettings {
        host: s.host.clone(),
        port: i32::try_from(s.port).unwrap_or_default(),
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
