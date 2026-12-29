// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! The settings calls served here: alerts, retention, the ways to sign in,
//! the company's days off and first-run setup's questions, on rows written
//! the way the Go server writes them. The settings are the server's, not a
//! team's, so the test puts back what it found. Needs
//! MIMIR_TEST_DATABASE_URL; without it the test says so and passes.
//! docs/rust-port.md has the side-by-side check against the Go server.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod common;

use common::*;

const KEYS: [&str; 5] = [
    "alerts.email",
    "alerts.telegram",
    "retention",
    "signin.providers",
    "company.days_off",
];

/// The settings rows as they were, put back when the test ends.
struct Restore {
    db: PgDb,
    had: Vec<(String, Option<tables::Setting>)>,
}

impl Restore {
    fn new(url: &str) -> Restore {
        let db = PgDb::connect(url).unwrap();
        let had = KEYS
            .iter()
            .map(|k| {
                (
                    (*k).to_owned(),
                    tables::Setting::find(&db, (*k).to_owned()).unwrap(),
                )
            })
            .collect();
        let r = Restore { db, had };
        r.clear();
        r
    }

    fn clear(&self) {
        for k in KEYS {
            if let Some(s) = tables::Setting::find(&self.db, k.to_owned()).unwrap() {
                s.delete(&self.db).unwrap();
            }
        }
    }

    fn value(&self, key: &str) -> Option<String> {
        tables::Setting::find(&self.db, key.to_owned())
            .unwrap()
            .map(|s| s.value)
    }
}

impl Drop for Restore {
    fn drop(&mut self) {
        self.clear();
        for (_, s) in &mut self.had {
            if let Some(s) = s {
                s.insert(&self.db).unwrap();
            }
        }
    }
}

fn opened(raw: &str, key: &str) -> String {
    SecretBox::new(&KEY)
        .open(raw, &format!("settings.value:{key}"))
        .unwrap()
}

#[test]
fn settings_answer_as_go_does() {
    let Ok(url) = std::env::var("MIMIR_TEST_DATABASE_URL") else {
        eprintln!("MIMIR_TEST_DATABASE_URL is not set; skipping");
        return;
    };
    let _one_at_a_time = serial();
    let saved = Restore::new(&url);
    let db = PgDb::connect(&url).unwrap();
    let suffix = id();
    let mut team = tables::Team {
        id: id(),
        name: format!("Settings {suffix}"),
        create_time: at("2026-01-01T00:00:00Z"),
    };
    team.insert(&db).unwrap();
    let owner = user(&db, &team.id, &format!("owner-{suffix}@example.com"), 4, "");
    let viewer = user(
        &db,
        &team.id,
        &format!("viewer-{suffix}@example.com"),
        1,
        "",
    );
    let (_, owner_cookie) = session(&db, &owner);
    let (_, viewer_cookie) = session(&db, &viewer);
    let rust = server(url);
    let a = rust.addr;
    let as_owner = [("cookie", owner_cookie.as_str()), ("user-agent", CHROME)];
    let as_viewer = [("cookie", viewer_cookie.as_str()), ("user-agent", CHROME)];

    // First-run setup: this server has its database and its accounts.
    let (status, body) = call(a, "AuthService/GetSetupState", "{}", &[]);
    assert_eq!((status, body.as_str()), (StatusCode::OK, "{}"));
    let (status, body) = call(a, "AuthService/CheckDatabase", "{}", &[]);
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    assert!(
        body.contains("This server already has its database."),
        "{body}"
    );
    let (status, body) = call(a, "AuthService/Setup", r#"{"email":"x@y.z"}"#, &[]);
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    assert!(
        body.contains("This server is already set up. Sign in instead."),
        "{body}"
    );

    alerts(a, &as_owner, &as_viewer, &saved);
    retention(a, &as_owner, &saved);
    sign_in(a, &as_owner, &as_viewer, &saved, &team);
    days_off(a, &as_owner, &as_viewer, &saved);

    let actions: Vec<(String, String, String)> = tables::AuditEvent::query()
        .filter(tables::AuditEvent::TEAM_ID.eq(Some(team.id.clone())))
        .order_by(tables::AuditEvent::ID.asc())
        .all(&db)
        .unwrap()
        .into_iter()
        .map(|e| (e.action, e.target, e.detail))
        .collect();
    let s = |a: &str, t: &str, d: &str| (a.to_owned(), t.to_owned(), d.to_owned());
    assert_eq!(
        actions,
        vec![
            s("settings.alerts", "", "email off, telegram off"),
            s("settings.alerts", "", "email on, telegram off"),
            s("settings.alerts", "", "email off, telegram on"),
            s(
                "settings.retention",
                "",
                r#"{"audit_days":0,"delivery_days":7}"#
            ),
            s("settings.signin_add", "GitHub", "off"),
            s("settings.signin_change", "GitHub", "on"),
            s("settings.signin_add", "Acme staff", "off"),
            s("settings.signin_remove", "Acme staff", ""),
            s("settings.days_off", "", r#"{"source":"upload","days":2}"#),
            s("settings.days_off", "", r#"{"source":"","days":0}"#),
            s("settings.days_off", "", r#"{"source":"upload","days":1}"#),
        ]
    );
}

/// Go's `GetDatabaseInfo`: where the database is, how large, what is in it
/// and when the janitor last ran.
#[test]
fn what_the_database_holds() {
    let Ok(url) = std::env::var("MIMIR_TEST_DATABASE_URL") else {
        eprintln!("MIMIR_TEST_DATABASE_URL is not set; skipping");
        return;
    };
    let _one_at_a_time = serial();
    let db = PgDb::connect(&url).unwrap();
    let suffix = id();
    let team = team(&db, &format!("Database {suffix}"));
    let owner = user(&db, &team.id, &format!("db-{suffix}@example.com"), 4, "");
    let viewer = user(&db, &team.id, &format!("dbv-{suffix}@example.com"), 1, "");
    let (_, cookie) = session(&db, &owner);
    let owner = [("cookie", cookie.as_str()), ("user-agent", CHROME)];
    let (_, cookie) = session(&db, &viewer);
    let viewer = [("cookie", cookie.as_str()), ("user-agent", CHROME)];
    tables::Setting {
        key: "trim.last".into(),
        value: r#"{"time":"2026-11-02T03:04:05Z","rows":12}"#.into(),
    }
    .upsert(
        &db,
        stormbreaker::OnConflict::columns([tables::Setting::KEY.any()]).update_all(),
    )
    .unwrap();

    let ask = "SettingsService/GetDatabaseInfo";
    // The log database is the main one, unless it has an address of its own.
    let apart = format!("{url}?application_name=log");
    for (log, path) in [(&url, false), (&apart, true)] {
        let rust = server_with(url.clone(), |s| s.log_database_url = Some(log.clone()));
        let (status, body) = call(rust.addr, ask, "{}", &viewer);
        assert_eq!(status, StatusCode::FORBIDDEN, "{body}");
        let (status, body) = call(rust.addr, ask, "{}", &owner);
        assert_eq!(status, StatusCode::OK, "{body}");
        let got = json(&body);
        assert_eq!(got["kind"], "postgres");
        let shown = got["path"].as_str().unwrap();
        assert!(shown.starts_with("postgres://") && shown.contains(":xxxxx@"));
        assert_eq!(got["logPath"].as_str(), path.then_some(shown));
        assert_eq!(
            (&got["schemaVersion"], &got["latestSchemaVersion"]),
            (&54.into(), &54.into())
        );
        assert_eq!(got["lastTrimTime"], "2026-11-02T03:04:05Z");
        assert_eq!(got["lastTrimRows"], "12");
        assert_eq!(got["users"], tables::User::query().count(&db).unwrap());
        let mebibytes = got["sizeBytes"].as_str().unwrap().parse::<i64>().unwrap() >> 20;
        assert!((1..1 << 20).contains(&mebibytes), "{body}");
    }
}

fn alerts(a: SocketAddr, owner: &[(&str, &str)], viewer: &[(&str, &str)], saved: &Restore) {
    let (status, body) = call(a, "SettingsService/UpdateAlerts", "{}", viewer);
    assert_eq!(status, StatusCode::FORBIDDEN, "{body}");
    for (req, want) in [
        (
            r#"{"email":{"to":["nobody"]}}"#,
            r#""nobody" doesn't look like an email address."#,
        ),
        (
            r#"{"email":{"enabled":true,"host":"smtp.example.com","from":"a@example.com"}}"#,
            "Email alerts need a mail server, a from address and at least one to address.",
        ),
        (
            r#"{"email":{"enabled":true,"host":"smtp.example.com","port":70000,"from":"a@example.com","to":["b@example.com"]}}"#,
            "The port must be between 1 and 65535.",
        ),
        (
            r#"{"telegram":{"enabled":true,"botToken":"t"}}"#,
            "Telegram alerts need a bot token and a chat id.",
        ),
    ] {
        let (status, body) = call(a, "SettingsService/UpdateAlerts", req, owner);
        assert_eq!(status, StatusCode::BAD_REQUEST, "{req}: {body}");
        assert!(body.contains(&want.replace('"', "\\\"")), "{req}: {body}");
    }
    assert_eq!(saved.value("alerts.email"), None);
    // Go's mail.ParseAddress takes a name and a comment, and it's kept so.
    let (status, body) = call(
        a,
        "SettingsService/UpdateAlerts",
        r#"{"email":{"to":["Ann <ann@example.com>","bob@example.com (Bob)"]}}"#,
        owner,
    );
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(
        body,
        r#"{"email":{"to":["Ann <ann@example.com>","bob@example.com (Bob)"]},"telegram":{}}"#
    );

    let (status, body) = call(
        a,
        "SettingsService/UpdateAlerts",
        r#"{"email":{"enabled":true,"host":" smtp.example.com ","port":587,"username":"u","password":"secret","from":"a@example.com","to":[" b@example.com ",""]}}"#,
        owner,
    );
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(
        body,
        r#"{"email":{"enabled":true,"host":"smtp.example.com","port":587,"username":"u","passwordSet":true,"from":"a@example.com","to":["b@example.com"]},"telegram":{}}"#
    );
    let raw = saved.value("alerts.email").unwrap();
    assert!(raw.starts_with("enc:v1:"), "{raw}");
    assert_eq!(
        opened(&raw, "alerts.email"),
        r#"{"enabled":true,"host":"smtp.example.com","port":587,"username":"u","password":"secret","from":"a@example.com","to":["b@example.com"]}"#
    );
    assert_eq!(
        opened(&saved.value("alerts.telegram").unwrap(), "alerts.telegram"),
        r#"{"enabled":false,"bot_token":"","chat_id":""}"#
    );

    // An empty password keeps the saved one.
    let (status, body) = call(
        a,
        "SettingsService/UpdateAlerts",
        r#"{"email":{"host":"smtp.example.com"},"telegram":{"enabled":true,"botToken":"123:abc","chatId":"-100"}}"#,
        owner,
    );
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(
        body,
        r#"{"email":{"host":"smtp.example.com","passwordSet":true},"telegram":{"enabled":true,"tokenSet":true,"chatId":"-100"}}"#
    );
    assert_eq!(
        opened(&saved.value("alerts.email").unwrap(), "alerts.email"),
        r#"{"enabled":false,"host":"smtp.example.com","port":0,"username":"","password":"secret","from":"","to":null}"#
    );
}

fn retention(a: SocketAddr, owner: &[(&str, &str)], saved: &Restore) {
    let (status, body) = call(
        a,
        "SettingsService/UpdateRetention",
        r#"{"retention":{"auditDays":4000,"deliveryDays":7}}"#,
        owner,
    );
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    assert!(
        body.contains(
            "Keep audit events for 0 (forever) to 3650 days, and deliveries for 1 to 3650 days."
        ),
        "{body}"
    );
    let (status, body) = call(
        a,
        "SettingsService/UpdateRetention",
        r#"{"retention":{"deliveryDays":7}}"#,
        owner,
    );
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body, r#"{"retention":{"deliveryDays":7}}"#);
    assert_eq!(
        saved.value("retention").unwrap(),
        r#"{"audit_days":0,"delivery_days":7}"#
    );
}

fn sign_in(
    a: SocketAddr,
    owner: &[(&str, &str)],
    viewer: &[(&str, &str)],
    saved: &Restore,
    team: &tables::Team,
) {
    let (status, body) = call(a, "SignInService/ListSignInOptions", "{}", &[]);
    assert_eq!((status, body.as_str()), (StatusCode::OK, "{}"));
    let (status, _) = call(a, "SignInService/ListSignInProviders", "{}", viewer);
    assert_eq!(status, StatusCode::FORBIDDEN);
    let (status, body) = call(a, "SignInService/ListSignInProviders", "{}", owner);
    assert_eq!((status, body.as_str()), (StatusCode::OK, "{}"));

    let tid = &team.id;
    for (provider, want) in [
        (r#"{"id":"Bad id"}"#.to_owned(), "Give it a short id of lowercase letters, digits and dashes, such as google."),
        (r#"{"id":"x","name":" "}"#.to_owned(), "Give the way to sign in a name of up to 100 characters."),
        (r#"{"id":"x","name":"X"}"#.to_owned(), "Pick Google, GitHub or OpenID Connect."),
        (
            r#"{"id":"x","name":"X","kind":"SIGN_IN_KIND_OIDC","issuer":"http://login.example.com/"}"#.to_owned(),
            "The issuer address needs https.",
        ),
        (
            r#"{"id":"x","name":"X","kind":"SIGN_IN_KIND_OIDC","issuer":"login.example.com"}"#.to_owned(),
            "Give the provider's issuer address, such as https://login.example.com.",
        ),
        (r#"{"id":"x","name":"X","kind":"SIGN_IN_KIND_GITHUB"}"#.to_owned(), "Give the client id from X."),
        (
            r#"{"id":"x","name":"X","kind":"SIGN_IN_KIND_GITHUB","clientId":"c"}"#.to_owned(),
            "Give the client secret from X.",
        ),
        (
            format!(r#"{{"id":"x","name":"X","kind":"SIGN_IN_KIND_GITHUB","clientId":"c","clientSecret":"s","rules":[{{"domain":"a.com","group":"g","teamId":"{tid}"}}]}}"#),
            "Each rule needs an email domain or a group, not both.",
        ),
        (
            format!(r#"{{"id":"x","name":"X","kind":"SIGN_IN_KIND_GITHUB","clientId":"c","clientSecret":"s","rules":[{{"domain":"@Nope","teamId":"{tid}"}}]}}"#),
            r#""nope" doesn't look like an email domain, such as example.com."#,
        ),
        (
            r#"{"id":"x","name":"X","kind":"SIGN_IN_KIND_GITHUB","clientId":"c","clientSecret":"s","rules":[{"group":"g","teamId":"none"}]}"#.to_owned(),
            "Pick a team for each rule.",
        ),
        (
            format!(r#"{{"id":"x","name":"X","kind":"SIGN_IN_KIND_GITHUB","clientId":"c","clientSecret":"s","rules":[{{"group":"g","teamId":"{tid}","role":"ROLE_OWNER"}}]}}"#),
            "New people can be viewers, editors or admins.",
        ),
    ] {
        let req = format!(r#"{{"provider":{provider}}}"#);
        let (status, body) = call(a, "SignInService/SaveSignInProvider", &req, owner);
        assert_eq!(status, StatusCode::BAD_REQUEST, "{req}: {body}");
        assert!(body.contains(&want.replace('"', "\\\"")), "{req}: {body}");
    }
    assert_eq!(saved.value("signin.providers"), None);

    // GitHub, off and then on: served here, since it reads no issuer.
    let req = format!(
        r#"{{"provider":{{"id":"github","name":" GitHub ","kind":"SIGN_IN_KIND_GITHUB","clientId":" c1 ","clientSecret":"s1","issuer":"ignored","rules":[{{"domain":" @Example.COM ","teamId":"{tid}","role":"ROLE_EDITOR"}}]}}}}"#
    );
    let (status, body) = call(a, "SignInService/SaveSignInProvider", &req, owner);
    assert_eq!(status, StatusCode::OK, "{body}");
    let rule = format!(
        r#"{{"domain":"example.com","teamId":"{tid}","role":"ROLE_EDITOR","teamName":"{}"}}"#,
        team.name
    );
    assert_eq!(
        body,
        format!(
            r#"{{"provider":{{"id":"github","kind":"SIGN_IN_KIND_GITHUB","name":"GitHub","clientId":"c1","clientSecretSet":true,"rules":[{rule}]}}}}"#
        )
    );
    let raw = saved.value("signin.providers").unwrap();
    assert!(raw.starts_with("enc:v1:"), "{raw}");
    assert_eq!(
        opened(&raw, "signin.providers"),
        format!(
            r#"[{{"id":"github","kind":2,"name":"GitHub","enabled":false,"client_id":"c1","client_secret":"s1","rules":[{{"domain":"example.com","team_id":"{tid}","role":2}}]}}]"#
        )
    );
    let req = r#"{"provider":{"id":"github","name":"GitHub","kind":"SIGN_IN_KIND_GITHUB","enabled":true,"clientId":"c2"}}"#;
    let (status, body) = call(a, "SignInService/SaveSignInProvider", req, owner);
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(
        body.contains(r#""enabled":true"#) && !body.contains("rules"),
        "{body}"
    );
    assert!(opened(
        &saved.value("signin.providers").unwrap(),
        "signin.providers"
    )
    .contains(r#""client_secret":"s1""#));
    let req = r#"{"provider":{"id":"github","name":"GitHub","kind":"SIGN_IN_KIND_OIDC","issuer":"https://x.example.com"}}"#;
    let (status, body) = call(a, "SignInService/SaveSignInProvider", req, owner);
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    assert!(
        body.contains("A provider can't change kind. Add a new one instead."),
        "{body}"
    );

    // A provider turned on is asked for its settings; one turned off isn't.
    let req = r#"{"provider":{"id":"acme","name":"Acme","kind":"SIGN_IN_KIND_OIDC","issuer":"http://127.0.0.1:1/","enabled":true,"clientId":"c","clientSecret":"s"}}"#;
    let (status, body) = call(a, "SignInService/SaveSignInProvider", req, owner);
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    assert!(
        body.contains(
            "Couldn't reach Acme at http://127.0.0.1:1 to read its settings. Check the issuer address."
        ),
        "{body}"
    );
    let req = r#"{"provider":{"id":"acme","name":"Acme staff","kind":"SIGN_IN_KIND_OIDC","issuer":" https://login.example.com/// ","clientId":"c","clientSecret":"s","groupsClaim":" roles ","trustEmails":true}}"#;
    let (status, body) = call(a, "SignInService/SaveSignInProvider", req, owner);
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(
        body,
        r#"{"provider":{"id":"acme","kind":"SIGN_IN_KIND_OIDC","name":"Acme staff","issuer":"https://login.example.com","clientId":"c","clientSecretSet":true,"groupsClaim":"roles","trustEmails":true}}"#
    );

    let (status, body) = call(a, "SignInService/ListSignInOptions", "{}", &[]);
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        body,
        r#"{"options":[{"id":"github","name":"GitHub","kind":"SIGN_IN_KIND_GITHUB"}]}"#
    );
    let (status, body) = call(a, "SignInService/ListSignInProviders", "{}", owner);
    assert_eq!(status, StatusCode::OK);
    assert!(
        body.contains(r#""id":"github""#) && body.contains(r#""id":"acme""#),
        "{body}"
    );
    assert!(!body.contains("clientSecret\""), "{body}");

    let (status, body) = call(
        a,
        "SignInService/DeleteSignInProvider",
        r#"{"id":"nope"}"#,
        owner,
    );
    assert_eq!(status, StatusCode::NOT_FOUND, "{body}");
    assert!(body.contains("No such way to sign in."), "{body}");
    let (status, body) = call(
        a,
        "SignInService/DeleteSignInProvider",
        r#"{"id":"acme"}"#,
        owner,
    );
    assert_eq!((status, body.as_str()), (StatusCode::OK, "{}"));
    let left = opened(
        &saved.value("signin.providers").unwrap(),
        "signin.providers",
    );
    assert!(
        left.starts_with(r#"[{"id":"github""#) && !left.contains("acme"),
        "{left}"
    );
}

fn days_off(a: SocketAddr, owner: &[(&str, &str)], viewer: &[(&str, &str)], saved: &Restore) {
    let (status, body) = call(a, "SettingsService/GetCompanyDaysOff", "{}", viewer);
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body, r#"{"daysOff":{}}"#);
    for (req, want) in [
        (
            r#"{"daysOff":{"source":"upload"}}"#,
            "Choose a file of days off.",
        ),
        (
            r#"{"daysOff":{"source":"query","connectionId":"x"}}"#,
            "Write the query that reads the days off.",
        ),
        (
            r#"{"daysOff":{"source":"elsewhere"}}"#,
            "Take the days off from a file, a query, or none.",
        ),
        (
            r#"{"daysOff":{"source":"upload","csv":"d2hlbgoyMDI2LTAxLTAxCg=="}}"#,
            "The company's days off: the days off need a date column.",
        ),
        (
            r#"{"daysOff":{"source":"upload","csv":"ZGF0ZQpzb29uCg=="}}"#,
            r#"The company's days off: the only day off couldn't be read: date "soon" isn't a date."#,
        ),
        // A byte that isn't UTF-8.
        (
            r#"{"daysOff":{"source":"upload","csv":"ZGF0ZQr/Cg=="}}"#,
            "The company's days off: the only day off couldn't be read: date \"\u{fffd}\" isn't a date.",
        ),
    ] {
        let (status, body) = call(a, "SettingsService/UpdateCompanyDaysOff", req, owner);
        assert_eq!(status, StatusCode::BAD_REQUEST, "{req}: {body}");
        assert!(body.contains(&want.replace('"', "\\\"")), "{req}: {body}");
    }
    let (status, _) = call(a, "SettingsService/UpdateCompanyDaysOff", "{}", viewer);
    assert_eq!(status, StatusCode::FORBIDDEN);
    assert_eq!(saved.value("company.days_off"), None);

    let csv = "ZGF0ZSxlbmRfZGF0ZSxuYW1lCjIwMjYtMTItMjUsLENocmlzdG1hcwoyMDI2LTAzLTIwLDIwMjYtMDMtMjEsTGViYXJhbgo=";
    let days = r#""days":[{"date":"2026-03-20","endDate":"2026-03-21","name":"Lebaran"},{"date":"2026-12-25","name":"Christmas"}]"#;
    let req = format!(r#"{{"daysOff":{{"source":" upload ","csv":"{csv}","query":"kept"}}}}"#);
    let (status, body) = call(a, "SettingsService/UpdateCompanyDaysOff", &req, owner);
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(
        body,
        format!(r#"{{"daysOff":{{"source":"upload","csv":"{csv}"}},{days}}}"#)
    );
    let raw = saved.value("company.days_off").unwrap();
    assert_eq!(
        raw,
        r#"{"source":"upload","csv":"date,end_date,name\n2026-12-25,,Christmas\n2026-03-20,2026-03-21,Lebaran\n"}"#
    );
    let (status, body) = call(a, "SettingsService/GetCompanyDaysOff", "{}", owner);
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(
        body,
        format!(r#"{{"daysOff":{{"source":"upload","csv":"{csv}"}},{days}}}"#)
    );
    let (status, body) = call(a, "SettingsService/GetCompanyDaysOff", "{}", viewer);
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(
        body,
        format!(r#"{{"daysOff":{{"source":"upload"}},{days}}}"#)
    );

    // A saved list that no longer reads is a problem, not an error.
    tables::Setting {
        key: "company.days_off".into(),
        value: r#"{"source":"upload","csv":"date\nsoon\n"}"#.into(),
    }
    .upsert(
        &saved.db,
        stormbreaker::OnConflict::columns([tables::Setting::KEY.any()]).update_all(),
    )
    .unwrap();
    let (status, body) = call(a, "SettingsService/GetCompanyDaysOff", "{}", owner);
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(
        body,
        r#"{"daysOff":{"source":"upload","csv":"ZGF0ZQpzb29uCg=="},"problem":"The company's days off: the only day off couldn't be read: date \"soon\" isn't a date."}"#
    );

    let (status, body) = call(
        a,
        "SettingsService/UpdateCompanyDaysOff",
        r#"{"daysOff":{}}"#,
        owner,
    );
    assert_eq!(
        (status, body.as_str()),
        (StatusCode::OK, r#"{"daysOff":{}}"#)
    );
    assert_eq!(saved.value("company.days_off").unwrap(), "{}");

    // A name in another encoding is kept as Go's encoding/json keeps it.
    // "date,name\n2026-12-25,No\xebl\n"
    let req = r#"{"daysOff":{"source":"upload","csv":"ZGF0ZSxuYW1lCjIwMjYtMTItMjUsTm/rbAo="}}"#;
    let (status, body) = call(a, "SettingsService/UpdateCompanyDaysOff", req, owner);
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(body.contains("\"name\":\"No\u{fffd}l\""), "{body}");
    assert_eq!(
        saved.value("company.days_off").unwrap(),
        "{\"source\":\"upload\",\"csv\":\"date,name\\n2026-12-25,No\u{fffd}l\\n\"}"
    );
}
