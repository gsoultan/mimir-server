// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! The account calls served here, on rows written the way the Go server
//! writes them: sign-in by session cookie and API key, permissions, the
//! two-step policy, and what each list answers. Needs
//! MIMIR_TEST_DATABASE_URL (a database the Go server's migrations made);
//! without it the test says so and passes. docs/rust-port.md has the
//! side-by-side check against the Go server itself.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::net::SocketAddr;
use std::rc::Rc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc;
use std::thread::JoinHandle;
use std::time::Duration;

use chrono::{DateTime, Utc};
use kinetio_http::client::Client;
use kinetio_http::grpc::Routes;
use kinetio_http::{serve_on, Config, Shutdown, StatusCode};
use mimir_server::accounts::service::Accounts;
use mimir_server::auth::{agent_hash, device, hash_token, Guard};
use mimir_server::db::Database;
use mimir_server::front::Front;
use mimir_server::health;
use mimir_server::proxies::Proxies;
use mimir_server::ui::Ui;
use mimir_store as tables;
use stormbreaker::driver::postgres::PgDb;
use stormbreaker::{Crud, Model};

const CHROME: &str =
    "Mozilla/5.0 (X11; Linux x86_64) AppleWebKit/537.36 Chrome/120.0 Safari/537.36";

struct Running {
    addr: SocketAddr,
    shutdown: Shutdown,
    thread: Option<JoinHandle<()>>,
}

impl Drop for Running {
    fn drop(&mut self) {
        self.shutdown.shutdown();
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

/// The Rust server with nothing behind it: only what it serves answers.
fn server(url: String) -> Running {
    let shutdown = Shutdown::new();
    let handle = shutdown.clone();
    let (tx, rx) = mpsc::channel();
    let thread = std::thread::spawn(move || {
        kinetio::Runtime::new().unwrap().block_on(async move {
            let listener = kinetio::net::TcpListener::bind("127.0.0.1:0").unwrap();
            tx.send(listener.local_addr().unwrap()).unwrap();
            let db = Database::new(Some(url));
            let proxies = Rc::new(Proxies::parse("").unwrap());
            let guard = Guard::new(db.clone(), proxies.clone());
            let accounts = Accounts::new(db.clone(), db.clone()).services(&guard);
            let served = accounts.paths();
            let local = Routes::new()
                .add_service(accounts.auth)
                .add_service(accounts.users)
                .add_service(accounts.api_keys)
                .add_service(accounts.audit)
                .add_service(accounts.teams)
                .fallback(health::router(db, None));
            let front = Front::new(local, Ui::new("/nonexistent"), None, proxies).serving(served);
            serve_on(listener, front, Config::default(), Some(handle))
                .await
                .unwrap();
        });
    });
    let addr = rx.recv_timeout(Duration::from_secs(10)).unwrap();
    Running {
        addr,
        shutdown,
        thread: Some(thread),
    }
}

/// A Connect JSON call: the status and the body.
fn call(
    addr: SocketAddr,
    method: &str,
    body: &str,
    headers: &[(&str, &str)],
) -> (StatusCode, String) {
    let url = format!("http://{addr}/mimir.v1.{method}");
    let body = body.to_owned();
    let headers: Vec<(String, String)> = headers
        .iter()
        .map(|(n, v)| ((*n).to_owned(), (*v).to_owned()))
        .collect();
    kinetio::Runtime::new().unwrap().block_on(async move {
        let mut req = Client::new()
            .post(&url)
            .header("content-type", "application/json")
            .body(body.into_bytes());
        for (n, v) in &headers {
            req = req.header(n, v);
        }
        let res = req.send().await.unwrap();
        (res.status(), res.text().unwrap_or_default().to_owned())
    })
}

static NEXT: AtomicU64 = AtomicU64::new(1);

/// A fresh UUID-shaped id, so runs and tests never meet.
fn id() -> String {
    let n = NEXT.fetch_add(1, Ordering::Relaxed);
    let t = u64::try_from(Utc::now().timestamp_nanos_opt().unwrap()).unwrap();
    format!(
        "{:08x}-{:04x}-7{:03x}-8{:03x}-{:012x}",
        (t >> 32) as u32,
        (t >> 16) & 0xffff,
        t & 0xfff,
        n & 0xfff,
        std::process::id() as u64 * 4096 + n
    )
}

fn at(s: &str) -> DateTime<Utc> {
    DateTime::parse_from_rfc3339(s).unwrap().with_timezone(&Utc)
}

fn user(db: &PgDb, team: &str, email: &str, role: i32, totp: &str) -> tables::User {
    let mut u = tables::User {
        id: id(),
        email: email.into(),
        name: email.split('@').next().unwrap().into(),
        password_hash: "x".into(),
        role,
        all_models: role >= 3,
        disabled: false,
        create_time: at("2026-01-02T03:04:05.678Z"),
        last_sign_in: None,
        totp_secret: totp.into(),
        totp_pending: String::new(),
        totp_last_step: 0,
        team_id: Some(team.into()),
    };
    u.insert(db).unwrap();
    u
}

/// A session for `u` from Chrome, and its cookie.
fn session(db: &PgDb, u: &tables::User) -> (tables::Session, String) {
    let token = format!("tok-{}", id());
    let now = Utc::now();
    let mut s = tables::Session {
        id: id(),
        token_hash: hash_token(&token),
        user_id: u.id.clone(),
        agent_hash: agent_hash(&device(CHROME)),
        device: device(CHROME),
        ip: "127.0.0.1".into(),
        pending: false,
        create_time: now,
        last_seen: now - chrono::Duration::minutes(5),
        expire_time: now + chrono::Duration::days(30),
    };
    s.insert(db).unwrap();
    (s, format!("mimir_session={token}"))
}

#[test]
fn accounts_answer_as_go_does() {
    let Ok(url) = std::env::var("MIMIR_TEST_DATABASE_URL") else {
        eprintln!("MIMIR_TEST_DATABASE_URL is not set; skipping");
        return;
    };
    let db = PgDb::connect(&url).unwrap();
    let suffix = id();
    let mut team = tables::Team {
        id: id(),
        name: format!("Zeta {suffix}"),
        create_time: at("2026-01-01T00:00:00Z"),
    };
    team.insert(&db).unwrap();
    let owner = user(&db, &team.id, &format!("owner-{suffix}@example.com"), 4, "");
    let viewer = user(
        &db,
        &team.id,
        &format!("viewer-{suffix}@example.com"),
        1,
        "sealed",
    );
    let (owner_session, owner_cookie) = session(&db, &owner);
    let (_, viewer_cookie) = session(&db, &viewer);
    let secret = format!("mimir_{}", id().replace('-', ""));
    let mut key = tables::ApiKey {
        id: id(),
        user_id: viewer.id.clone(),
        name: "ci".into(),
        prefix: secret[..14].into(),
        secret_hash: hash_token(&secret),
        role: 2,
        all_models: true,
        create_time: at("2026-01-03T00:00:00Z"),
        last_used: None,
    };
    key.insert(&db).unwrap();
    for (n, action) in ["user.create", "apikey.create", "team.rename"]
        .iter()
        .enumerate()
    {
        tables::AuditEvent {
            id: id(),
            time: at("2026-01-04T00:00:00Z") + chrono::Duration::seconds(n as i64),
            actor: owner.email.clone(),
            action: (*action).into(),
            target: format!("t{n}"),
            detail: String::new(),
            team_id: Some(team.id.clone()),
        }
        .insert(&db)
        .unwrap();
    }

    let rust = server(url);
    let a = rust.addr;
    let as_owner = [("cookie", owner_cookie.as_str()), ("user-agent", CHROME)];
    let as_viewer = [("cookie", viewer_cookie.as_str()), ("user-agent", CHROME)];

    // Who am I, by cookie: the team's name, the role's permissions and
    // this browser's session.
    let (status, body) = call(a, "AuthService/WhoAmI", "{}", &as_owner);
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(
        body.contains(&format!(r#""teamName":"Zeta {suffix}""#)),
        "{body}"
    );
    assert!(body.contains(r#""role":"ROLE_OWNER""#), "{body}");
    assert!(body.contains(r#""teams.manage""#), "{body}");
    assert!(
        body.contains(&format!(r#""sessionId":"{}""#, owner_session.id)),
        "{body}"
    );
    assert!(
        body.contains(r#""createTime":"2026-01-02T03:04:05.678Z""#),
        "{body}"
    );

    // Nobody, a stale cookie, and the wrong browser are all signed out;
    // the wrong browser also ends the session.
    let (status, body) = call(a, "AuthService/WhoAmI", "{}", &[]);
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    assert!(body.contains("Sign in to continue."), "{body}");
    let (status, _) = call(
        a,
        "AuthService/WhoAmI",
        "{}",
        &[("cookie", "mimir_session=nope")],
    );
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    let (status, _) = call(
        a,
        "AuthService/ListSessions",
        "{}",
        &[("cookie", &viewer_cookie), ("user-agent", "curl/8.5.0")],
    );
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    let (status, _) = call(a, "AuthService/WhoAmI", "{}", &as_viewer);
    assert_eq!(
        status,
        StatusCode::UNAUTHORIZED,
        "the session should have ended"
    );

    // An API key: its access capped by its owner's, and its use noted.
    let bearer = format!("Bearer {secret}");
    let as_key = [("authorization", bearer.as_str())];
    let (status, body) = call(a, "AuthService/WhoAmI", "{}", &as_key);
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(body.contains(r#""role":"ROLE_VIEWER""#), "{body}");
    assert!(!body.contains("sessionId"), "{body}");
    let (status, body) = call(a, "ApiKeyService/ListApiKeys", "{}", &as_key);
    assert_eq!(status, StatusCode::OK);
    assert!(
        body.contains(r#""prefix":""#) && body.contains("lastUsedTime"),
        "{body}"
    );
    let (status, body) = call(a, "UserService/ListUsers", "{}", &as_key);
    assert_eq!(status, StatusCode::FORBIDDEN);
    assert!(
        body.contains("You don't have permission to do that."),
        "{body}"
    );
    let (status, body) = call(
        a,
        "AuthService/WhoAmI",
        "{}",
        &[("authorization", "Bearer mimir_nope")],
    );
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    assert!(body.contains("That API key isn't valid."), "{body}");
    let (status, body) = call(
        a,
        "AuthService/WhoAmI",
        "{}",
        &[("authorization", "Basic eDp5")],
    );
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    assert!(body.contains("Use an API key"), "{body}");

    // Lists.
    let (status, body) = call(a, "AuthService/ListSessions", "{}", &as_owner);
    assert_eq!(status, StatusCode::OK);
    assert!(
        body.contains(r#""current":true"#) && body.contains("Chrome on Linux"),
        "{body}"
    );
    let (status, body) = call(a, "UserService/ListUsers", "{}", &as_owner);
    assert_eq!(status, StatusCode::OK);
    assert!(
        body.contains(&viewer.email) && body.contains(r#""twoFactor":true"#),
        "{body}"
    );
    let (status, body) = call(a, "TeamService/ListTeams", "{}", &as_owner);
    assert_eq!(status, StatusCode::OK);
    assert!(
        body.contains(&format!(
            r#""name":"Zeta {suffix}","createTime":"2026-01-01T00:00:00Z","members":2"#
        )),
        "{body}"
    );

    // The audit log, a page at a time, newest first.
    let (status, body) = call(
        a,
        "AuditService/ListAuditEvents",
        r#"{"pageSize":2}"#,
        &as_owner,
    );
    assert_eq!(status, StatusCode::OK);
    let page: Vec<&str> = body
        .match_indices(r#""action":""#)
        .map(|(i, _)| &body[i + 10..i + 21])
        .collect();
    assert_eq!(page.len(), 2, "{body}");
    assert!(body.contains("nextPageToken"), "{body}");
    let (status, body) = call(
        a,
        "AuditService/ListAuditEvents",
        r#"{"pageToken":"../x"}"#,
        &as_owner,
    );
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert!(body.contains("That page token isn't valid."), "{body}");

    // A policy that makes everyone use two-step verification: only WhoAmI
    // (which says so) and setting it up are left.
    let mut policy = tables::Setting {
        key: "security".into(),
        value: r#"{"two_factor":3}"#.into(),
    };
    let had = tables::Setting::find(&db, "security".to_owned()).unwrap();
    policy
        .upsert(
            &db,
            stormbreaker::OnConflict::columns([tables::Setting::KEY.any()]).update_all(),
        )
        .unwrap();
    let (status, body) = call(a, "AuthService/WhoAmI", "{}", &as_owner);
    assert_eq!(status, StatusCode::OK);
    assert!(body.contains(r#""mustSetUpTwoFactor":true"#), "{body}");
    let (status, body) = call(a, "AuthService/ListSessions", "{}", &as_owner);
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    assert!(body.contains(r#""code":"failed_precondition""#), "{body}");
    match had {
        Some(mut old) => {
            let _ = old
                .upsert(
                    &db,
                    stormbreaker::OnConflict::columns([tables::Setting::KEY.any()]).update_all(),
                )
                .unwrap();
        }
        None => {
            policy.delete(&db).unwrap();
        }
    }

    // A call not served here answers 404 with no server behind.
    let (status, _) = call(a, "UserService/CreateUser", "{}", &as_owner);
    assert_eq!(status, StatusCode::NOT_FOUND);

    // Clean up: the users' sessions and keys go with them.
    tables::User::query()
        .filter(tables::User::TEAM_ID.eq(Some(team.id.clone())))
        .delete(&db)
        .unwrap();
    tables::AuditEvent::query()
        .filter(tables::AuditEvent::TEAM_ID.eq(Some(team.id.clone())))
        .delete(&db)
        .unwrap();
    team.delete(&db).unwrap();
}
