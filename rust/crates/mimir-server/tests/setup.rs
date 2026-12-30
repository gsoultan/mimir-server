// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! First-run setup from the outside.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod common;
mod process;

use common::{call, call_full, field, session_cookie, tables, Model, PgDb, SocketAddr, StatusCode};
use process::{base, port, wait_until_up, Folder, Fresh, Program};

const TOKEN: &str = "first-run-setup-token-123";

fn addr(port: u16) -> SocketAddr {
    SocketAddr::from(([127, 0, 0, 1], port))
}

fn get(addr: SocketAddr, path: &str) -> (StatusCode, String) {
    let url = format!("http://{addr}{path}");
    kinetio::Runtime::new().unwrap().block_on(async move {
        let res = kinetio_http::client::Client::new()
            .get(&url)
            .send()
            .await
            .unwrap();
        (res.status(), res.text().unwrap_or_default().to_owned())
    })
}

fn check(to: SocketAddr, token: &str, url: &str) -> (StatusCode, String) {
    let body = serde_json::json!({"setupToken": token, "databaseUrl": url}).to_string();
    call(to, "AuthService/CheckDatabase", &body, &[])
}

/// The body of a setup call: the owner and the token, with `more`.
fn setup_body(more: serde_json::Value) -> String {
    let mut v = serde_json::json!({
        "setupToken": TOKEN, "email": "Owner@example.com", "name": "Owner",
        "password": "a long enough password",
    });
    for (k, x) in more.as_object().unwrap() {
        v[k] = x.clone();
    }
    v.to_string()
}

fn setup(to: SocketAddr, more: serde_json::Value) -> (StatusCode, String) {
    call(to, "AuthService/Setup", &setup_body(more), &[])
}

#[test]
fn first_run_setup() {
    let Some(base) = base() else { return };
    let (db, log) = (Fresh::new(&base, "setup"), Fresh::new(&base, "setuplog"));
    let data = Folder::new("setup");
    let web = Folder::new("web");
    std::fs::write(
        format!("{}/index.html", web.0),
        "<!doctype html><title>mimir</title>",
    )
    .unwrap();
    let (first, moved) = (port(), port());
    let args = ["-data", &data.0, "--web-dir", &web.0, "-config="];
    let first_addr = format!("127.0.0.1:{first}");
    // The configuration file will say where to listen, so no -addr: the
    // first start says it in the file it can't have yet. Setup may move it.
    let mut server = Program::start(
        &[&args[..], &["-addr", &first_addr]].concat(),
        &[("MIMIR_SETUP_TOKEN", TOKEN)],
    );
    let said = server.wait_for("no configuration yet");
    assert!(!said.contains(TOKEN), "a token that was set isn't printed");
    let to = addr(first);
    wait_until_up(to.port());

    let (status, state) = call(to, "AuthService/GetSetupState", "{}", &[]);
    assert_eq!(status, StatusCode::OK, "{state}");
    for want in [
        r#""needsSetup":true"#,
        r#""needsConfig":true"#,
        r#""secretKey":"SECRET_KEY_SOURCE_NONE""#,
        r#""auditDays":365"#,
        r#""listenFixed":true"#,
    ] {
        assert!(state.contains(want), "{want} in {state}");
    }

    // Nothing but the setup calls answers yet, and the web app loads.
    let (status, body) = call(to, "ModelService/ListModels", "{}", &[]);
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(
        body,
        r#"{"code":"unavailable","message":"This server isn't set up yet. Finish setup first."}"#
    );
    assert_eq!(get(to, "/setup").0, StatusCode::OK);
    assert_eq!(get(to, "/healthz"), (StatusCode::OK, "ok\n".to_owned()));
    assert_eq!(get(to, "/readyz").0, StatusCode::SERVICE_UNAVAILABLE);
    let (status, body) = call(to, "AuthService/WhoAmI", "{}", &[]);
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    assert_eq!(field(&body, "message"), "This server isn't set up yet.");

    let (status, body) = check(to, "wrong", &db.url);
    assert_eq!(status, StatusCode::FORBIDDEN, "{body}");
    let (status, body) = check(to, TOKEN, &db.url);
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(
        field(&body, "version").starts_with("PostgreSQL 1"),
        "{body}"
    );
    assert!(!body.contains("hasAccounts"));
    // A database that isn't there says so without its password.
    let missing = "postgres://mimir:s3cr3t-pw@127.0.0.1:1/x?connect_timeout=2";
    let (status, body) = check(to, TOKEN, missing);
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    assert!(body.contains("Couldn't connect: ") && !body.contains("s3cr3t-pw"));
    assert!(body.contains("failed_precondition"), "{body}");

    // References to the server's environment and files are for the
    // configuration file, not the setup screen.
    for (more, says) in [
        (
            serde_json::json!({"databaseUrl": "file:/etc/passwd"}),
            "The database URL must be a PostgreSQL URL",
        ),
        (
            serde_json::json!({"databaseUrl": db.url, "password": "short"}),
            "Passwords need at least",
        ),
        (
            serde_json::json!({"databaseUrl": db.url, "retention": {"auditDays": -1, "deliveryDays": 1}}),
            "Keep audit events for 0 (forever) to 3650 days",
        ),
        (
            serde_json::json!({"databaseUrl": db.url, "secretKey": "x"}),
            "The secret key must be 32 bytes",
        ),
        (
            serde_json::json!({"databaseUrl": db.url, "trustedProxies": "x"}),
            "Proxy addresses: ",
        ),
    ] {
        let (status, body) = setup(to, more);
        assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
        assert!(
            body.contains(says) && body.contains("invalid_argument"),
            "{body}"
        );
    }
    let config = format!("{}/mimir.json", data.0);
    assert!(!std::path::Path::new(&config).exists());

    let (status, body) = setup(
        to,
        serde_json::json!({
            "databaseUrl": db.url, "logDatabaseUrl": log.url,
            "retention": {"auditDays": 90, "deliveryDays": 7},
            "listenAddress": format!("127.0.0.1:{moved}"), // -addr comes first
        }),
    );
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(body.contains(r#""signInNext":true"#), "{body}");
    server.wait_for("setup: done");
    server.wait_for(r#""msg":"listening""#);

    // The file and the key are private, and the file holds no URL in the
    // clear.
    for file in [&config, &format!("{}/secret.key", data.0)] {
        let meta = std::fs::metadata(file).unwrap();
        assert_eq!(mimir_os::files::open_to_others(&meta), None, "{file}");
    }
    let text = std::fs::read_to_string(&config).unwrap();
    assert!(
        !text.contains(&db.url) && !text.contains(&log.url),
        "{text}"
    );
    assert_eq!(text.matches("enc:v1:").count(), 2, "{text}");
    assert!(!text.contains("listen"), "{text}");

    // The full server is there: setup is closed, and the owner signs in.
    wait_until_up(to.port());
    let (status, body) = setup(to, serde_json::json!({}));
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert!(body.contains("This server is already set up. Sign in instead."));
    let (status, body) = check(to, TOKEN, &db.url);
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert!(body.contains("This server already has its database."));
    let (_, state) = call(to, "AuthService/GetSetupState", "{}", &[]);
    assert_eq!(state, "{}");
    let (status, body, cookies) = call_full(
        to,
        "AuthService/SignIn",
        r#"{"email":"owner@example.com","password":"a long enough password"}"#,
        &[],
    );
    assert_eq!(status, StatusCode::OK, "{body}");
    let cookie = session_cookie(&cookies);
    let (status, body) = call(
        to,
        "AuditService/ListAuditEvents",
        "{}",
        &[("cookie", &cookie)],
    );
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(body.contains(r#""action":"server.setup""#), "{body}");
    assert!(body.contains(r#""teamName":"My team""#), "{body}");
    // The audit log is in its own database.
    let main = PgDb::connect(&db.url).unwrap();
    assert_eq!(tables::AuditEvent::query().count(&main).unwrap(), 0);
    let kept = tables::Setting::query().all(&main).unwrap();
    assert!(kept
        .iter()
        .any(|s| s.value == r#"{"audit_days":90,"delivery_days":7}"#));
    drop(main);
    server.terminate();
    assert!(server.end().0.success());

    // The next start reads what setup left, and has nothing to set up.
    let mut again = Program::start(&[&args[..], &["-addr", &first_addr]].concat(), &[]);
    again.wait_for("configuration: loaded");
    let ready = again.wait_for("database ready");
    assert!(ready.contains(r#""migration_steps":0"#), "{ready}");
    again.wait_for(r#""msg":"listening""#);
    assert!(!again.log.iter().any(|l| l.contains("setup_token")));
}

/// Without -addr setup may move the console, which then starts there; the
/// random token is printed; and a database that has accounts keeps them.
#[test]
fn setup_moves_and_keeps_accounts() {
    let Some(base) = base() else { return };
    let db = Fresh::new(&base, "keep");
    // A database another console made, with its owner.
    let theirs = Folder::new("theirs");
    let made = process::command(&[
        "setup",
        "-data",
        &theirs.0,
        "-database-url",
        &db.url,
        "-owner-email",
        "old@example.com",
        "-owner-name",
        "Old",
    ])
    .env("MIMIR_OWNER_PASSWORD", "their long password")
    .output()
    .unwrap();
    assert!(made.status.success(), "{made:?}");
    let said = String::from_utf8(made.stderr).unwrap();
    let start = format!(
        "Set up. Start the server with -data {} and sign in.",
        theirs.0
    );
    assert!(said.contains(&start), "{said}");

    let data = Folder::new("move");
    let (first, moved) = (port(), port());
    // An address in the environment is as fixed as a flag; the file's isn't.
    std::fs::write(format!("{}/other.json", data.0), "{}").unwrap();
    let mut server = Program::start(
        &["-data", &data.0],
        &[("MIMIR_ADDR", &format!("127.0.0.1:{first}"))],
    );
    let said = server.wait_for("no configuration yet");
    let token = field(&said, "setup_token").to_owned();
    assert_eq!(token.len(), 26);
    let to = addr(first);
    wait_until_up(to.port());
    let (_, state) = call(to, "AuthService/GetSetupState", "{}", &[]);
    assert!(state.contains(r#""listenFixed":true"#), "{state}");
    let (status, body) = check(to, &token, &db.url);
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(body.contains(r#""hasAccounts":true"#), "{body}");
    // The database's secrets are sealed with their key; without any the
    // setup takes a new one, and it needs no owner.
    let body = serde_json::json!({"setupToken": token, "databaseUrl": db.url,
        "listenAddress": format!("127.0.0.1:{moved}")})
    .to_string();
    let (status, body) = call(to, "AuthService/Setup", &body, &[]);
    assert_eq!(status, StatusCode::OK, "{body}");
    server.wait_for(r#""msg":"listening""#);
    wait_until_up(to.port());
    let (status, body, _) = call_full(
        to,
        "AuthService/SignIn",
        r#"{"email":"old@example.com","password":"their long password"}"#,
        &[],
    );
    assert_eq!(status, StatusCode::OK, "{body}");
}

/// A database made elsewhere with no accounts: the console starts, and its
/// first owner needs the token.
#[test]
fn first_owner_of_a_database() {
    let Some(base) = base() else { return };
    let db = Fresh::new(&base, "owner");
    let data = Folder::new("owner");
    let at = port();
    let mut server = Program::start(
        &[
            "-data",
            &data.0,
            "-addr",
            &format!("127.0.0.1:{at}"),
            "-database-url",
            &db.url,
        ],
        &[("MIMIR_SETUP_TOKEN", TOKEN)],
    );
    server.wait_for("made a new key for encrypting stored secrets");
    server.wait_for("database ready");
    server.wait_for("no accounts yet: open the console");
    server.wait_for(r#""msg":"listening""#);
    let to = addr(at);
    wait_until_up(to.port());
    let (_, state) = call(to, "AuthService/GetSetupState", "{}", &[]);
    assert!(state.contains(r#""needsSetup":true"#) && !state.contains("needsConfig"));
    let wrong = serde_json::json!({"setupToken": "nope"});
    let (status, body) = setup(to, wrong);
    assert_eq!(status, StatusCode::FORBIDDEN);
    assert!(body.contains("when it starts with no accounts."), "{body}");
    let (status, body) = setup(to, serde_json::json!({"databaseUrl": "postgres://a@b/c"}));
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert!(body.contains("This server already has its database and secret key"));
    let (status, body, cookies) = call_full(
        to,
        "AuthService/Setup",
        &setup_body(serde_json::json!({"retention": {"auditDays": 30, "deliveryDays": 3}})),
        &[],
    );
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(body.contains(r#""email":"owner@example.com""#), "{body}");
    assert!(!body.contains("signInNext"), "{body}");
    let cookie = session_cookie(&cookies);
    let (status, body) = call(to, "AuthService/WhoAmI", "{}", &[("cookie", &cookie)]);
    assert_eq!(status, StatusCode::OK, "{body}");
    let (status, _) = setup(to, serde_json::json!({}));
    assert_eq!(status, StatusCode::BAD_REQUEST);
    server.terminate();
    assert!(server.end().0.success());
}

/// Being asked to stop while the setup call is at work isn't forgotten: the
/// call finishes, and the full server doesn't start.
#[test]
#[cfg(unix)]
fn a_stop_while_setup_finishes_isnt_forgotten() {
    let Some(base) = base() else { return };
    let db = Fresh::new(&base, "setupstop");
    let data = Folder::new("setupstop");
    let at = port();
    let mut server = Program::start(
        &["-data", &data.0, "-addr", &format!("127.0.0.1:{at}")],
        &[("MIMIR_SETUP_TOKEN", TOKEN)],
    );
    server.wait_for("no configuration yet");
    wait_until_up(at);
    let url = db.url.clone();
    let asked =
        std::thread::spawn(move || setup(addr(at), serde_json::json!({"databaseUrl": url})).0);
    // Its tables are being made.
    let watching = PgDb::connect(&db.url).unwrap();
    while tables::Setting::query().count(&watching).is_err() {
        assert!(!asked.is_finished(), "setup ended without its tables");
        std::thread::sleep(std::time::Duration::from_millis(2));
    }
    server.terminate();
    let (status, log) = server.end();
    assert!(status.success(), "{log:?}");
    assert_eq!(asked.join().unwrap(), StatusCode::OK, "{log:?}");
    let said = |what: &str| log.iter().any(|l| l.contains(what));
    assert!(said("setup: done") && !said("database ready"), "{log:?}");
    assert!(std::path::Path::new(&format!("{}/mimir.json", data.0)).exists());
}
