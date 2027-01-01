// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! The account calls served here, on rows: sign-in by session cookie and API
//! key, permissions, the two-step policy, and what each list answers. Needs
//! MIMIR_TEST_DATABASE_URL (a database `mimir-server migrate` made);
//! without it the test says so and passes.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod common;

use base64::engine::general_purpose::STANDARD_NO_PAD;
use base64::Engine as _;
use common::*;

#[test]
fn accounts_answer() {
    let Ok(url) = std::env::var("MIMIR_TEST_DATABASE_URL") else {
        eprintln!("MIMIR_TEST_DATABASE_URL is not set; skipping");
        return;
    };
    let _one_at_a_time = serial();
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
    noticed();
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
    noticed();

    // A call not served here answers 404 with no server behind.
    let (status, _) = call(a, "ModelService/DeleteModel", "{}", &as_owner);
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

#[test]
fn account_writes() {
    let Ok(url) = std::env::var("MIMIR_TEST_DATABASE_URL") else {
        eprintln!("MIMIR_TEST_DATABASE_URL is not set; skipping");
        return;
    };
    let _one_at_a_time = serial();
    let db = PgDb::connect(&url).unwrap();
    let suffix = id();
    let mut team = tables::Team {
        id: id(),
        name: format!("Writes {suffix}"),
        create_time: at("2026-01-01T00:00:00Z"),
    };
    team.insert(&db).unwrap();
    let email = format!("ann-{suffix}@example.com");
    let mut ann = user(&db, &team.id, &email, 2, "");
    ann.password_hash = kinetio::block_on(password::hash("first password".into())).unwrap();
    ann.update(&db).unwrap();

    let rust = server(url);
    let a = rust.addr;
    let sign_in = |pw: &str| {
        call_full(
            a,
            "AuthService/SignIn",
            &format!(
                r#"{{"email":" {} ","password":"{pw}"}}"#,
                email.to_uppercase()
            ),
            &[("user-agent", CHROME)],
        )
    };

    // A wrong password, then the right one: a cookie.
    let (status, body, _) = sign_in("wrong password");
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    assert!(body.contains("Wrong email or password."), "{body}");
    let (status, body, cookies) = sign_in("first password");
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(
        body.contains(&format!(r#""teamName":"Writes {suffix}""#)),
        "{body}"
    );
    assert!(body.contains("lastSignInTime"), "{body}");
    assert_eq!(cookies.len(), 1, "{cookies:?}");
    assert!(
        cookies[0].ends_with("; Path=/; Max-Age=2592000; HttpOnly; SameSite=Lax"),
        "{cookies:?}"
    );
    let first = session_cookie(&cookies);
    let me = |cookie: &str| {
        call(
            a,
            "AuthService/WhoAmI",
            "{}",
            &[("cookie", cookie), ("user-agent", CHROME)],
        )
        .0
    };
    assert_eq!(me(&first), StatusCode::OK);
    let as_ann = |cookie: &str, method: &str, body: &str| {
        call_full(
            a,
            method,
            body,
            &[("cookie", cookie), ("user-agent", CHROME)],
        )
    };

    // A password change needs the current one, and starts a new session.
    let (status, body, _) = as_ann(
        &first,
        "AuthService/ChangePassword",
        r#"{"currentPassword":"nope","newPassword":"second password"}"#,
    );
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert!(body.contains("Your password doesn't match."), "{body}");
    let (status, body, _) = as_ann(
        &first,
        "AuthService/ChangePassword",
        r#"{"currentPassword":"first password","newPassword":"short"}"#,
    );
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert!(
        body.contains("Passwords need at least 10 characters."),
        "{body}"
    );
    let (status, body, cookies) = as_ann(
        &first,
        "AuthService/ChangePassword",
        r#"{"currentPassword":"first password","newPassword":"second password"}"#,
    );
    assert_eq!(status, StatusCode::OK, "{body}");
    let second = session_cookie(&cookies);
    assert_eq!(me(&first), StatusCode::UNAUTHORIZED);
    assert_eq!(me(&second), StatusCode::OK);

    // Two-step verification: start, confirm with a code, get recovery
    // codes; other sessions end, this one stays.
    let (_, _, cookies) = sign_in("second password");
    let elsewhere = session_cookie(&cookies);
    let (status, body, _) = as_ann(
        &second,
        "AuthService/StartTwoFactor",
        r#"{"password":"second password"}"#,
    );
    assert_eq!(status, StatusCode::OK, "{body}");
    let secret = field(&body, "secret").to_owned();
    assert!(
        body.contains(&format!("otpauth://totp/mimir:{email}?algorithm=SHA1&digits=6&issuer=mimir&period=30&secret={secret}")),
        "{body}"
    );
    let stored = tables::User::find(&db, ann.id.clone()).unwrap().unwrap();
    assert!(stored.totp_pending.starts_with("enc:v1:"), "sealed at rest");
    let (status, body, _) = as_ann(
        &second,
        "AuthService/EnableTwoFactor",
        r#"{"code":"000000"}"#,
    );
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    let (status, body, _) = as_ann(
        &second,
        "AuthService/EnableTwoFactor",
        &format!(r#"{{"code":"{}"}}"#, now_code(&secret)),
    );
    assert_eq!(status, StatusCode::OK, "{body}");
    let codes: Vec<String> = body
        .split('"')
        .filter(|s| s.len() == 14 && s.matches('-').count() == 2)
        .map(str::to_owned)
        .collect();
    assert_eq!(codes.len(), 8, "{body}");
    assert_eq!(me(&second), StatusCode::OK);
    assert_eq!(me(&elsewhere), StatusCode::UNAUTHORIZED);

    // Signing out clears both cookies and ends the session.
    let (status, _, cookies) = as_ann(&second, "AuthService/SignOut", "{}");
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        cookies,
        [
            "mimir_session=; Path=/; Max-Age=0; HttpOnly; SameSite=Lax",
            "__Host-mimir_session=; Path=/; Max-Age=0; HttpOnly; Secure; SameSite=Lax"
        ]
    );
    assert_eq!(me(&second), StatusCode::UNAUTHORIZED);

    // With two-step on, the password gives a pending session that only the
    // code step takes; a recovery code finishes it.
    let (status, body, cookies) = sign_in("second password");
    assert_eq!(status, StatusCode::OK);
    assert!(body.contains(r#""secondFactorRequired":true"#), "{body}");
    assert!(cookies[0].contains("Max-Age=600;"), "{cookies:?}");
    let pending = session_cookie(&cookies);
    assert_eq!(me(&pending), StatusCode::UNAUTHORIZED);
    let (status, body, _) = as_ann(
        &pending,
        "AuthService/VerifySecondFactor",
        r#"{"code":"123456"}"#,
    );
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    assert!(body.contains("That code isn't right."), "{body}");
    let (status, body, cookies) = as_ann(
        &pending,
        "AuthService/VerifySecondFactor",
        &format!(r#"{{"code":"{}"}}"#, codes[0].to_uppercase()),
    );
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(
        body.contains(r#""recoveryCodesLeft":7"#) && body.contains(r#""usedRecoveryCode":true"#),
        "{body}"
    );
    let third = session_cookie(&cookies);
    assert_eq!(me(&pending), StatusCode::UNAUTHORIZED);
    assert_eq!(me(&third), StatusCode::OK);
    let (status, body, _) = as_ann(&third, "AuthService/WhoAmI", "{}");
    assert!(
        status == StatusCode::OK && body.contains(r#""twoFactor":true"#),
        "{body}"
    );

    // A used recovery code doesn't work twice, nor does a code the
    // authenticator already gave.
    let (status, body, _) = as_ann(
        &third,
        "AuthService/DisableTwoFactor",
        &format!(r#"{{"password":"second password","code":"{}"}}"#, codes[0]),
    );
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert!(body.contains("already used"), "{body}");
    let (status, body, _) = as_ann(
        &third,
        "AuthService/DisableTwoFactor",
        &format!(r#"{{"password":"second password","code":"{}"}}"#, codes[1]),
    );
    assert_eq!(status, StatusCode::OK, "{body}");
    let stored = tables::User::find(&db, ann.id.clone()).unwrap().unwrap();
    assert!(stored.totp_secret.is_empty());

    // API keys: made once, shown once, revoked.
    let (status, body, _) = as_ann(
        &third,
        "ApiKeyService/CreateApiKey",
        r#"{"name":"  ci  ","access":{"role":"ROLE_OWNER"}}"#,
    );
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert!(
        body.contains("You can't give a role higher than your own."),
        "{body}"
    );
    let (status, body, _) = as_ann(
        &third,
        "ApiKeyService/CreateApiKey",
        r#"{"name":"  ci  ","access":{"role":"ROLE_VIEWER"}}"#,
    );
    assert_eq!(status, StatusCode::OK, "{body}");
    let key = field(&body, "secret").to_owned();
    let key_id = field(&body, "id").to_owned();
    assert!(
        key.starts_with("mimir_") && body.contains(r#""name":"ci""#),
        "{body}"
    );
    assert_eq!(field(&body, "prefix"), &key[..14]);
    let bearer = format!("Bearer {key}");
    let (status, body) = call(a, "AuthService/WhoAmI", "{}", &[("authorization", &bearer)]);
    assert!(
        status == StatusCode::OK && body.contains(r#""role":"ROLE_VIEWER""#),
        "{body}"
    );
    let (status, _) = call(
        a,
        "ApiKeyService/CreateApiKey",
        r#"{"name":"x","access":{"role":"ROLE_VIEWER"}}"#,
        &[("authorization", &bearer)],
    );
    assert_eq!(status, StatusCode::FORBIDDEN);
    let revoke = format!(r#"{{"id":"{key_id}"}}"#);
    let (status, body, _) = as_ann(&third, "ApiKeyService/RevokeApiKey", &revoke);
    assert_eq!(status, StatusCode::OK, "{body}");
    let (status, body, _) = as_ann(&third, "ApiKeyService/RevokeApiKey", &revoke);
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert!(body.contains("No such key."), "{body}");
    let (status, _) = call(a, "AuthService/WhoAmI", "{}", &[("authorization", &bearer)]);
    assert_eq!(status, StatusCode::UNAUTHORIZED);

    // Ending other sessions, and one by id.
    let (_, _, cookies) = sign_in("second password");
    let other = session_cookie(&cookies);
    let (status, body, _) = as_ann(&third, "AuthService/RevokeSessions", "{}");
    assert!(
        status == StatusCode::OK && body.contains(r#""revoked":1"#),
        "{body}"
    );
    assert_eq!(me(&other), StatusCode::UNAUTHORIZED);
    let (_, body, _) = as_ann(&third, "AuthService/WhoAmI", "{}");
    let current = field(&body, "sessionId").to_owned();
    let (status, body, _) = as_ann(
        &third,
        "AuthService/RevokeSessions",
        &format!(r#"{{"id":"{current}"}}"#),
    );
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert!(body.contains("Use Sign out for this device."), "{body}");

    // The audit log has what happened.
    let actions: Vec<String> = tables::AuditEvent::query()
        .filter(tables::AuditEvent::TEAM_ID.eq(Some(team.id.clone())))
        .order_by(tables::AuditEvent::ID.asc())
        .all(&db)
        .unwrap()
        .into_iter()
        .map(|e| e.action)
        .collect();
    for want in [
        "user.signin_failed",
        "user.signin",
        "user.password_changed",
        "user.two_factor_on",
        "user.code_failed",
        "user.two_factor_off",
        "apikey.create",
        "apikey.revoke",
        "user.sessions_revoked",
    ] {
        assert!(
            actions.iter().any(|a| a == want),
            "no {want} in {actions:?}"
        );
    }

    // Guessing runs out of tries.
    let mut limited = None;
    for _ in 0..12 {
        let (status, body, _) = sign_in("wrong again");
        if status == StatusCode::TOO_MANY_REQUESTS {
            limited = Some(body);
            break;
        }
    }
    let body = limited.expect("sign-in should be rate limited");
    assert!(body.contains("Too many attempts. Try again in"), "{body}");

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

#[test]
fn user_and_team_writes() {
    let Ok(url) = std::env::var("MIMIR_TEST_DATABASE_URL") else {
        eprintln!("MIMIR_TEST_DATABASE_URL is not set; skipping");
        return;
    };
    let _one_at_a_time = serial();
    let db = PgDb::connect(&url).unwrap();
    let suffix = id();
    let mut home = tables::Team {
        id: id(),
        name: format!("Home {suffix}"),
        create_time: at("2026-01-01T00:00:00Z"),
    };
    home.insert(&db).unwrap();
    let owner = user(&db, &home.id, &format!("own-{suffix}@example.com"), 4, "");
    let admin = user(&db, &home.id, &format!("adm-{suffix}@example.com"), 3, "");
    let ed = user(
        &db,
        &home.id,
        &format!("ed-{suffix}@example.com"),
        2,
        "sealed",
    );
    let (_, owner_cookie) = session(&db, &owner);
    let (_, admin_cookie) = session(&db, &admin);
    let (_, ed_cookie) = session(&db, &ed);
    let secret = format!("mimir_{}", id().replace('-', ""));
    tables::ApiKey {
        id: id(),
        user_id: ed.id.clone(),
        name: "ci".into(),
        prefix: secret[..14].into(),
        secret_hash: hash_token(&secret),
        role: 2,
        all_models: false,
        create_time: at("2026-01-03T00:00:00Z"),
        last_used: None,
    }
    .insert(&db)
    .unwrap();

    let rust = server(url);
    let a = rust.addr;
    let as_owner = [("cookie", owner_cookie.as_str()), ("user-agent", CHROME)];
    let as_admin = [("cookie", admin_cookie.as_str()), ("user-agent", CHROME)];
    let as_ed = [("cookie", ed_cookie.as_str()), ("user-agent", CHROME)];

    // Teams: made, named twice, renamed.
    let away_name = format!("Away {suffix}");
    let (status, body) = call(
        a,
        "TeamService/CreateTeam",
        &format!(r#"{{"name":"  {away_name} "}}"#),
        &as_owner,
    );
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(body.contains(&format!(r#""name":"{away_name}""#)), "{body}");
    let away = field(&body, "id").to_owned();
    let (status, body) = call(
        a,
        "TeamService/CreateTeam",
        &format!(r#"{{"name":"{away_name}"}}"#),
        &as_owner,
    );
    assert_eq!(status, StatusCode::CONFLICT, "{body}");
    assert!(
        body.contains("There's already a team with that name."),
        "{body}"
    );
    let (status, body) = call(a, "TeamService/CreateTeam", r#"{"name":" "}"#, &as_owner);
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert!(
        body.contains("Give the team a name of up to 100 characters."),
        "{body}"
    );
    let (status, _) = call(a, "TeamService/CreateTeam", r#"{"name":"x"}"#, &as_admin);
    assert_eq!(status, StatusCode::FORBIDDEN);
    let (status, body) = call(
        a,
        "TeamService/UpdateTeam",
        &format!(r#"{{"id":"{away}","name":"{away_name} 2"}}"#),
        &as_owner,
    );
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(
        body.contains(&format!(r#""name":"{away_name} 2""#)),
        "{body}"
    );
    let (status, body) = call(
        a,
        "TeamService/UpdateTeam",
        &format!(r#"{{"id":"{away}","name":"Home {suffix}"}}"#),
        &as_owner,
    );
    assert_eq!(status, StatusCode::CONFLICT, "{body}");
    let (status, body) = call(
        a,
        "TeamService/UpdateTeam",
        r#"{"id":"nope","name":"x"}"#,
        &as_owner,
    );
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert!(body.contains("No such team."), "{body}");

    // People: admins manage their team's non-admins only; nobody demotes
    // themselves; only owners move people.
    let upd = |who: &[(&str, &str)], body: String| call(a, "UserService/UpdateUser", &body, who);
    let (status, _) = upd(
        &as_admin,
        format!(
            r#"{{"id":"{}","name":"x","access":{{"role":"ROLE_VIEWER"}}}}"#,
            owner.id
        ),
    );
    assert_eq!(status, StatusCode::FORBIDDEN);
    let (status, body) = upd(
        &as_admin,
        format!(
            r#"{{"id":"{}","name":"Admin","access":{{"role":"ROLE_EDITOR"}}}}"#,
            admin.id
        ),
    );
    assert_eq!(status, StatusCode::FORBIDDEN, "{body}");
    let (status, body) = upd(
        &as_owner,
        format!(
            r#"{{"id":"{}","name":"Own","access":{{"role":"ROLE_ADMIN"}}}}"#,
            owner.id
        ),
    );
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert!(
        body.contains("You can't disable or demote yourself."),
        "{body}"
    );
    let (status, body) = upd(
        &as_admin,
        format!(
            r#"{{"id":"{}","name":"Ed","access":{{"role":"ROLE_EDITOR"}},"teamId":"{away}"}}"#,
            ed.id
        ),
    );
    assert_eq!(status, StatusCode::FORBIDDEN);
    assert!(
        body.contains("Only owners can move people between teams."),
        "{body}"
    );
    let (status, body) = upd(
        &as_admin,
        format!(
            r#"{{"id":"{}","name":" ","access":{{"role":"ROLE_EDITOR"}}}}"#,
            ed.id
        ),
    );
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert!(
        body.contains("Give the person a name of up to 100 characters."),
        "{body}"
    );
    let (status, body) = upd(&as_admin, r#"{"id":"nope"}"#.into());
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert!(body.contains("No such user."), "{body}");

    // An admin renames the editor and makes them a viewer: their sessions
    // end, their key stays.
    let (status, body) = upd(
        &as_admin,
        format!(
            r#"{{"id":"{}","name":"  Eddie ","access":{{"role":"ROLE_VIEWER"}}}}"#,
            ed.id
        ),
    );
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(
        body.contains(r#""name":"Eddie""#) && body.contains(r#""role":"ROLE_VIEWER""#),
        "{body}"
    );
    assert!(
        body.contains(&format!(r#""teamName":"Home {suffix}""#)),
        "{body}"
    );
    let (status, _) = call(a, "AuthService/WhoAmI", "{}", &as_ed);
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    let bearer = format!("Bearer {secret}");
    let (status, _) = call(a, "AuthService/WhoAmI", "{}", &[("authorization", &bearer)]);
    assert_eq!(status, StatusCode::OK);

    // Two-step reset, a new password (which revokes the key, as it's
    // someone else's account), and a move to the other team.
    let (status, body) = upd(
        &as_owner,
        format!(
            r#"{{"id":"{}","name":"Eddie","access":{{"role":"ROLE_VIEWER"}},"resetTwoFactor":true,"newPassword":"a new password","teamId":"{away}"}}"#,
            ed.id
        ),
    );
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(!body.contains("twoFactor"), "{body}");
    assert!(
        body.contains(&format!(r#""teamName":"{away_name} 2""#)),
        "{body}"
    );
    let (status, _) = call(a, "AuthService/WhoAmI", "{}", &[("authorization", &bearer)]);
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    let (status, body, _) = call_full(
        a,
        "AuthService/SignIn",
        &format!(r#"{{"email":"{}","password":"a new password"}}"#, ed.email),
        &[("user-agent", CHROME)],
    );
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(body.contains(&format!(r#""teamId":"{away}""#)), "{body}");

    // The only owner can't step down; a team with people can't go.
    let (status, body) = upd(
        &as_owner,
        format!(
            r#"{{"id":"{}","name":"Own","access":{{"role":"ROLE_OWNER"}},"disabled":true}}"#,
            owner.id
        ),
    );
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert!(body.contains("disable or demote yourself"), "{body}");
    let (status, body) = call(
        a,
        "TeamService/DeleteTeam",
        &format!(r#"{{"id":"{away}"}}"#),
        &as_owner,
    );
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    assert!(body.contains(r#""code":"failed_precondition""#), "{body}");
    tables::User::query()
        .filter(tables::User::ID.eq(ed.id.clone()))
        .delete(&db)
        .unwrap();
    let (status, body) = call(
        a,
        "TeamService/DeleteTeam",
        &format!(r#"{{"id":"{away}"}}"#),
        &as_owner,
    );
    assert_eq!(status, StatusCode::OK, "{body}");
    let (status, _) = call(
        a,
        "TeamService/DeleteTeam",
        &format!(r#"{{"id":"{away}"}}"#),
        &as_owner,
    );
    assert_eq!(status, StatusCode::NOT_FOUND);

    // The two-step policy: only a known one, and only by someone who
    // already meets it.
    let (status, body) = call(
        a,
        "SettingsService/UpdateSecurity",
        r#"{"security":{}}"#,
        &as_owner,
    );
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert!(
        body.contains("Choose who must use two-step verification."),
        "{body}"
    );
    let (status, body) = call(
        a,
        "SettingsService/UpdateSecurity",
        r#"{"security":{"twoFactor":"TWO_FACTOR_POLICY_ADMINS"}}"#,
        &as_owner,
    );
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert!(body.contains("on your own account first"), "{body}");
    let had = tables::Setting::find(&db, "security".to_owned()).unwrap();
    let (status, body) = call(
        a,
        "SettingsService/UpdateSecurity",
        r#"{"security":{"twoFactor":"TWO_FACTOR_POLICY_OPTIONAL"}}"#,
        &as_owner,
    );
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(body.contains("TWO_FACTOR_POLICY_OPTIONAL"), "{body}");
    let now = tables::Setting::find(&db, "security".to_owned())
        .unwrap()
        .unwrap();
    assert_eq!(now.value, r#"{"two_factor":1}"#);
    match had {
        Some(mut old) => {
            old.upsert(
                &db,
                stormbreaker::OnConflict::columns([tables::Setting::KEY.any()]).update_all(),
            )
            .unwrap();
        }
        None => {
            now.delete(&db).unwrap();
        }
    }
    let (status, body) = call(a, "SettingsService/GetSettings", "{}", &as_owner);
    assert_eq!(status, StatusCode::OK, "{body}");

    let events = tables::AuditEvent::query()
        .filter(tables::AuditEvent::TEAM_ID.eq(Some(home.id.clone())))
        .all(&db)
        .unwrap();
    assert!(
        events.iter().any(
            |e| e.action == "user.move" && e.detail == format!("Home {suffix} → {away_name} 2")
        ),
        "{events:?}"
    );
    let actions: Vec<String> = events.into_iter().map(|e| e.action).collect();
    for want in [
        "team.create",
        "team.rename",
        "team.delete",
        "user.update",
        "user.move",
        "user.two_factor_reset",
        "user.password_reset",
        "settings.security",
    ] {
        assert!(
            actions.iter().any(|a| a == want),
            "no {want} in {actions:?}"
        );
    }

    tables::User::query()
        .filter(tables::User::TEAM_ID.eq(Some(home.id.clone())))
        .delete(&db)
        .unwrap();
    tables::AuditEvent::query()
        .filter(tables::AuditEvent::TEAM_ID.eq(Some(home.id.clone())))
        .delete(&db)
        .unwrap();
    home.delete(&db).unwrap();
}

#[test]
fn webhooks() {
    let Ok(url) = std::env::var("MIMIR_TEST_DATABASE_URL") else {
        eprintln!("MIMIR_TEST_DATABASE_URL is not set; skipping");
        return;
    };
    let _one_at_a_time = serial();
    let db = PgDb::connect(&url).unwrap();
    let suffix = id();
    let mut home = tables::Team {
        id: id(),
        name: format!("Hooks {suffix}"),
        create_time: at("2026-01-01T00:00:00Z"),
    };
    home.insert(&db).unwrap();
    let mut other = tables::Team {
        id: id(),
        name: format!("Other {suffix}"),
        create_time: at("2026-01-01T00:00:00Z"),
    };
    other.insert(&db).unwrap();
    let owner = user(&db, &home.id, &format!("own-{suffix}@example.com"), 4, "");
    let ed = user(&db, &home.id, &format!("ed-{suffix}@example.com"), 2, "");
    let stranger = user(&db, &other.id, &format!("str-{suffix}@example.com"), 4, "");
    let (_, owner_cookie) = session(&db, &owner);
    let (_, ed_cookie) = session(&db, &ed);
    let (_, stranger_cookie) = session(&db, &stranger);

    let rust = server(url);
    let a = rust.addr;
    let as_owner = [("cookie", owner_cookie.as_str()), ("user-agent", CHROME)];
    let as_ed = [("cookie", ed_cookie.as_str()), ("user-agent", CHROME)];
    let as_stranger = [("cookie", stranger_cookie.as_str()), ("user-agent", CHROME)];

    // Editors don't manage webhooks.
    let (status, _) = call(a, "WebhookService/ListWebhooks", "{}", &as_ed);
    assert_eq!(status, StatusCode::FORBIDDEN);

    // Addresses and events are checked with Go's words.
    for (body, want) in [
        (
            r#"{"name":"x","url":"example.com/hook"}"#,
            "Enter a full address, like https://example.com/hook.",
        ),
        (
            r#"{"name":"x","url":"http://example.com/hook"}"#,
            "Use an https:// address, so the data stays private on the way.",
        ),
        (
            r#"{"name":"x","url":"ftp://example.com/hook"}"#,
            "The address must start with https://.",
        ),
        (
            r#"{"name":"x","url":"https://u:p@example.com/hook"}"#,
            "Don't put a username or password in the address.",
        ),
        (
            r#"{"name":"x","url":"https://10.0.0.1/hook"}"#,
            "That address points inside this network, which webhooks can't reach.",
        ),
        (
            r#"{"name":"x","url":"https://example.com/hook","events":["nope"]}"#,
            r#"Unknown event \"nope\"."#,
        ),
    ] {
        let (status, got) = call(a, "WebhookService/CreateWebhook", body, &as_owner);
        assert_eq!(status, StatusCode::BAD_REQUEST, "{body}: {got}");
        assert!(got.contains(want), "{body}: {got}");
    }

    // Made: shown once with its secret, events kept once each.
    let (status, body) = call(
        a,
        "WebhookService/CreateWebhook",
        r#"{"name":" CRM ","url":" https://example.com/hook ","events":["user.created","user.created","user.deleted"]}"#,
        &as_owner,
    );
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(body.contains(r#""secret":"whsec_"#), "{body}");
    assert!(body.contains(r#""name":"CRM""#), "{body}");
    assert!(
        body.contains(r#""url":"https://example.com/hook""#),
        "{body}"
    );
    assert!(
        body.contains(r#""events":["user.created","user.deleted"]"#),
        "{body}"
    );
    let hook = field(&body, "id").to_owned();
    let secret = field(&body, "secret").to_owned();
    let row = tables::Webhook::query()
        .filter(tables::Webhook::ID.eq(hook.clone()))
        .first(&db)
        .unwrap()
        .unwrap();
    assert!(row.secret.starts_with("enc:v1:"), "{}", row.secret);
    let opened = SecretBox::new(&KEY)
        .open(&row.secret, &format!("webhooks.secret:{hook}"))
        .unwrap();
    assert_eq!(opened, secret);
    assert_eq!(row.team_id.as_deref(), Some(home.id.as_str()));
    assert!(row.enabled);

    // Another team doesn't see it.
    let (status, body) = call(a, "WebhookService/ListWebhooks", "{}", &as_stranger);
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(!body.contains(&hook), "{body}");
    let (status, body) = call(
        a,
        "WebhookService/SendTestEvent",
        &format!(r#"{{"id":"{hook}"}}"#),
        &as_stranger,
    );
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert!(body.contains("No such webhook."), "{body}");

    // A test event waits in the outbox to be sent.
    let (status, body) = call(
        a,
        "WebhookService/SendTestEvent",
        &format!(r#"{{"id":"{hook}"}}"#),
        &as_owner,
    );
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(
        body.contains(r#""status":"DELIVERY_STATUS_PENDING""#),
        "{body}"
    );
    let first = field(&body, "id").to_owned();
    let d = tables::Delivery::query()
        .filter(tables::Delivery::ID.eq(first.clone()))
        .first(&db)
        .unwrap()
        .unwrap();
    assert_eq!(d.event_type, "test");
    assert_eq!(d.status, 1);
    assert_eq!(d.next_attempt, Some(d.create_time));
    let want = format!(r#"{{"id":"{}","type":"test","time":""#, d.event_id);
    assert!(d.payload.starts_with(&want), "{}", d.payload);
    assert!(
        d.payload.ends_with(&format!(
            r#"","data":{{"message":"This is a test from mimir.","sent_by":"own-{suffix}@example.com"}}}}"#
        )),
        "{}",
        d.payload
    );

    // Sent again: a new delivery of the same event.
    let (status, body) = call(
        a,
        "WebhookService/Redeliver",
        &format!(r#"{{"id":"{first}"}}"#),
        &as_owner,
    );
    assert_eq!(status, StatusCode::OK, "{body}");
    let second = field(&body, "id").to_owned();
    assert_ne!(second, first);
    assert!(body.contains(&d.event_id), "{body}");
    let (status, body) = call(
        a,
        "WebhookService/Redeliver",
        &format!(r#"{{"id":"{first}"}}"#),
        &as_stranger,
    );
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert!(body.contains("No such delivery."), "{body}");

    // Newest first, a page at a time.
    let (status, body) = call(
        a,
        "WebhookService/ListDeliveries",
        &format!(r#"{{"webhookId":"{hook}","pageSize":1}}"#),
        &as_owner,
    );
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(body.contains(&second) && !body.contains(&first), "{body}");
    assert!(
        body.contains(&format!(r#""nextPageToken":"{second}""#)),
        "{body}"
    );
    let (status, body) = call(
        a,
        "WebhookService/ListDeliveries",
        &format!(r#"{{"webhookId":"{hook}","pageSize":1,"pageToken":"{second}"}}"#),
        &as_owner,
    );
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(
        body.contains(&first) && !body.contains("nextPageToken"),
        "{body}"
    );
    let (status, body) = call(
        a,
        "WebhookService/ListDeliveries",
        &format!(r#"{{"webhookId":"{hook}","pageToken":"nope"}}"#),
        &as_owner,
    );
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert!(body.contains("That page token isn't valid."), "{body}");

    // The list has every event type and each webhook's last delivery.
    let (status, body) = call(a, "WebhookService/ListWebhooks", "{}", &as_owner);
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(body.contains(r#""eventTypes":["#), "{body}");
    assert!(
        body.contains(&format!(r#""lastDelivery":{{"id":"{second}""#)),
        "{body}"
    );

    // Changed and turned off.
    let (status, body) = call(
        a,
        "WebhookService/UpdateWebhook",
        &format!(
            r#"{{"id":"{hook}","name":"CRM 2","url":"https://example.org/h","events":[],"enabled":false}}"#
        ),
        &as_owner,
    );
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(body.contains(r#""name":"CRM 2""#), "{body}");
    assert!(!body.contains(r#""enabled":true"#), "{body}");

    // Deleted with its deliveries.
    let (status, body) = call(
        a,
        "WebhookService/DeleteWebhook",
        &format!(r#"{{"id":"{hook}"}}"#),
        &as_owner,
    );
    assert_eq!(status, StatusCode::OK, "{body}");
    let left = tables::Delivery::query()
        .filter(tables::Delivery::WEBHOOK_ID.eq(hook.clone()))
        .count(&db)
        .unwrap();
    assert_eq!(left, 0);
    let (status, _) = call(
        a,
        "WebhookService/DeleteWebhook",
        &format!(r#"{{"id":"{hook}"}}"#),
        &as_owner,
    );
    assert_eq!(status, StatusCode::NOT_FOUND);

    let events = tables::AuditEvent::query()
        .filter(tables::AuditEvent::TEAM_ID.eq(Some(home.id.clone())))
        .all(&db)
        .unwrap();
    let got: Vec<(String, String, String)> = events
        .iter()
        .map(|e| (e.action.clone(), e.target.clone(), e.detail.clone()))
        .collect();
    for want in [
        ("webhook.create", "CRM", "https://example.com/hook"),
        ("webhook.update", "CRM 2", "https://example.org/h, disabled"),
        ("webhook.delete", "CRM 2", ""),
    ] {
        assert!(
            got.iter()
                .any(|g| (g.0.as_str(), g.1.as_str(), g.2.as_str()) == want),
            "no {want:?} in {got:?}"
        );
    }

    for t in [&home.id, &other.id] {
        tables::User::query()
            .filter(tables::User::TEAM_ID.eq(Some(t.clone())))
            .delete(&db)
            .unwrap();
        tables::AuditEvent::query()
            .filter(tables::AuditEvent::TEAM_ID.eq(Some(t.clone())))
            .delete(&db)
            .unwrap();
    }
    home.delete(&db).unwrap();
    other.delete(&db).unwrap();
}

#[test]
fn users_come_and_go() {
    let Ok(url) = std::env::var("MIMIR_TEST_DATABASE_URL") else {
        eprintln!("MIMIR_TEST_DATABASE_URL is not set; skipping");
        return;
    };
    let _one_at_a_time = serial();
    let db = PgDb::connect(&url).unwrap();
    let suffix = id();
    let mut home = tables::Team {
        id: id(),
        name: format!("People {suffix}"),
        create_time: at("2026-01-01T00:00:00Z"),
    };
    home.insert(&db).unwrap();
    let owner = user(&db, &home.id, &format!("own-{suffix}@example.com"), 4, "");
    let admin = user(&db, &home.id, &format!("adm-{suffix}@example.com"), 3, "");
    let (_, owner_cookie) = session(&db, &owner);
    let (_, admin_cookie) = session(&db, &admin);
    let rust = server(url);
    let a = rust.addr;
    let as_owner = [("cookie", owner_cookie.as_str()), ("user-agent", CHROME)];
    let as_admin = [("cookie", admin_cookie.as_str()), ("user-agent", CHROME)];

    // A webhook that hears about people.
    let (status, body) = call(
        a,
        "WebhookService/CreateWebhook",
        r#"{"name":"HR","url":"https://example.com/hr","events":["user.created","user.deleted"]}"#,
        &as_owner,
    );
    assert_eq!(status, StatusCode::OK, "{body}");
    let hook = field(&body, "id").to_owned();

    for (email, want) in [
        (
            "Bob <bob@example.com>",
            "That doesn't look like an email address.",
        ),
        ("bob", "That doesn't look like an email address."),
    ] {
        let (status, body) = call(
            a,
            "UserService/CreateUser",
            &format!(
                r#"{{"email":"{email}","name":"Bob","password":"correct horse battery","access":{{"role":"ROLE_EDITOR"}}}}"#
            ),
            &as_admin,
        );
        assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
        assert!(body.contains(want), "{body}");
    }
    let (status, body) = call(
        a,
        "UserService/CreateUser",
        &format!(
            r#"{{"email":"bob-{suffix}@example.com","name":"Bob","password":"short","access":{{"role":"ROLE_EDITOR"}}}}"#
        ),
        &as_admin,
    );
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    assert!(body.contains("Passwords need at least"), "{body}");

    // Made, with the address.
    let bob = format!("bob-{suffix}@example.com");
    let (status, body) = call(
        a,
        "UserService/CreateUser",
        &format!(
            r#"{{"email":"  BOB-{}@Example.com ","name":" Bob ","password":"correct horse battery","access":{{"role":"ROLE_EDITOR"}}}}"#,
            suffix.to_uppercase()
        ),
        &as_admin,
    );
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(body.contains(&format!(r#""email":"{bob}""#)), "{body}");
    assert!(body.contains(r#""name":"Bob""#), "{body}");
    let bob_id = field(&body, "id").to_owned();
    let row = tables::User::query()
        .filter(tables::User::ID.eq(bob_id.clone()))
        .first(&db)
        .unwrap()
        .unwrap();
    assert_eq!(row.team_id.as_deref(), Some(home.id.as_str()));
    assert_eq!(row.role, 2);
    assert!(
        row.password_hash.starts_with("$argon2id$"),
        "{}",
        row.password_hash
    );
    let (status, body) = call(
        a,
        "UserService/CreateUser",
        &format!(
            r#"{{"email":"{bob}","name":"Bob 2","password":"correct horse battery","access":{{"role":"ROLE_VIEWER"}}}}"#
        ),
        &as_admin,
    );
    assert_eq!(status, StatusCode::CONFLICT, "{body}");
    assert!(
        body.contains("Someone already has that email address."),
        "{body}"
    );

    // Admins can't remove owners; nobody removes themselves.
    let (status, _) = call(
        a,
        "UserService/DeleteUser",
        &format!(r#"{{"id":"{}"}}"#, owner.id),
        &as_admin,
    );
    assert_eq!(status, StatusCode::FORBIDDEN);
    let (status, body) = call(
        a,
        "UserService/DeleteUser",
        &format!(r#"{{"id":"{}"}}"#, owner.id),
        &as_owner,
    );
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    assert!(
        body.contains("You can't delete yourself. Ask another owner."),
        "{body}"
    );
    let (status, body) = call(
        a,
        "UserService/DeleteUser",
        &format!(r#"{{"id":"{bob_id}"}}"#),
        &as_admin,
    );
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(tables::User::query()
        .filter(tables::User::ID.eq(bob_id.clone()))
        .first(&db)
        .unwrap()
        .is_none());
    let (status, body) = call(
        a,
        "UserService/DeleteUser",
        &format!(r#"{{"id":"{bob_id}"}}"#),
        &as_admin,
    );
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert!(body.contains("No such user."), "{body}");

    // Both told to the webhook.
    let ds = tables::Delivery::query()
        .filter(tables::Delivery::WEBHOOK_ID.eq(hook.clone()))
        .order_by(tables::Delivery::ID.asc())
        .all(&db)
        .unwrap();
    let types: Vec<&str> = ds.iter().map(|d| d.event_type.as_str()).collect();
    assert_eq!(types, ["user.created", "user.deleted"]);
    let actor = format!("adm-{suffix}@example.com");
    for d in &ds {
        assert_eq!(d.status, 1);
        assert!(
            d.payload.ends_with(&format!(
                r#"","data":{{"actor":"{actor}","user":{{"email":"{bob}","id":"{bob_id}","name":"Bob"}}}}}}"#
            )),
            "{}",
            d.payload
        );
    }

    let actions: Vec<(String, String, String)> = tables::AuditEvent::query()
        .filter(tables::AuditEvent::TEAM_ID.eq(Some(home.id.clone())))
        .all(&db)
        .unwrap()
        .into_iter()
        .map(|e| (e.action, e.target, e.detail))
        .collect();
    for want in [
        ("user.create", bob.as_str(), "editor, 0 models"),
        ("user.delete", bob.as_str(), ""),
    ] {
        assert!(
            actions
                .iter()
                .any(|g| (g.0.as_str(), g.1.as_str(), g.2.as_str()) == want),
            "no {want:?} in {actions:?}"
        );
    }

    tables::Webhook::query()
        .filter(tables::Webhook::ID.eq(hook))
        .delete(&db)
        .unwrap();
    tables::User::query()
        .filter(tables::User::TEAM_ID.eq(Some(home.id.clone())))
        .delete(&db)
        .unwrap();
    tables::AuditEvent::query()
        .filter(tables::AuditEvent::TEAM_ID.eq(Some(home.id.clone())))
        .delete(&db)
        .unwrap();
    home.delete(&db).unwrap();
}

#[test]
fn templates() {
    let Ok(url) = std::env::var("MIMIR_TEST_DATABASE_URL") else {
        eprintln!("MIMIR_TEST_DATABASE_URL is not set; skipping");
        return;
    };
    let _one_at_a_time = serial();
    let db = PgDb::connect(&url).unwrap();
    let suffix = id();
    let mut home = tables::Team {
        id: id(),
        name: format!("Tpl {suffix}"),
        create_time: at("2026-01-01T00:00:00Z"),
    };
    home.insert(&db).unwrap();
    let admin = user(&db, &home.id, &format!("adm-{suffix}@example.com"), 3, "");
    let ed = user(&db, &home.id, &format!("ed-{suffix}@example.com"), 2, "");
    let ed2 = user(&db, &home.id, &format!("ed2-{suffix}@example.com"), 2, "");
    let (_, admin_cookie) = session(&db, &admin);
    let (_, ed_cookie) = session(&db, &ed);
    let (_, ed2_cookie) = session(&db, &ed2);
    let rust = server(url);
    let a = rust.addr;
    let as_admin = [("cookie", admin_cookie.as_str()), ("user-agent", CHROME)];
    let as_ed = [("cookie", ed_cookie.as_str()), ("user-agent", CHROME)];
    let as_ed2 = [("cookie", ed2_cookie.as_str()), ("user-agent", CHROME)];

    // The catalog.
    let (status, body) = call(a, "TemplateService/ListTemplates", "{}", &as_ed);
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(body.contains(r#""categories":[{"id":""#), "{body}");
    assert!(!body.contains(r#""team":true"#), "{body}");

    let good = r#"{"name":" Churn ","question":"Will they leave?","kind":"yes_no","columns":[{"name":"Months","kind":"number","examples":[" 3 ",""]},{"name":"Note","kind":"text","optional":true},{"name":"Left","kind":"whatever","meaning":"They left","optional":true}],"tips":[" ask "," "]"#;
    for (input, want) in [
        (r#"{}"#.to_owned(), "Fill in the template."),
        (
            r#"{"template":{"name":" "}}"#.to_owned(),
            "Write a name.",
        ),
        (
            r#"{"template":{"name":"x","question":"q","kind":"rank"}}"#.to_owned(),
            "Pick what the answer is: yes or no, a group, or a number.",
        ),
        (
            r#"{"template":{"name":"x","question":"q","kind":"number","columns":[{"name":"a"}]}}"#.to_owned(),
            "Add at least two columns: one the model reads and the answer.",
        ),
        (
            r#"{"template":{"name":"x","question":"q","kind":"number","columns":[{"name":"--","kind":"number"},{"name":"b"}]}}"#.to_owned(),
            r#"Column \"--\" needs a letter or digit in its name."#,
        ),
        (
            r#"{"template":{"name":"x","question":"q","kind":"number","columns":[{"name":"A b","kind":"number"},{"name":"ab"}]}}"#.to_owned(),
            r#"Two columns are called \"ab\". Give each column its own name."#,
        ),
        (
            r#"{"template":{"name":"x","question":"q","kind":"number","columns":[{"name":"a","kind":"photo"},{"name":"b"}]}}"#.to_owned(),
            r#"Pick the kind of value for column \"a\"."#,
        ),
        (
            r#"{"template":{"name":"x","question":"q","kind":"number","rowsMin":"5","columns":[{"name":"a","kind":"number"},{"name":"b"}]}}"#.to_owned(),
            "Rows to start should be between 10 and 10000000.",
        ),
    ] {
        let (status, body) = call(a, "TemplateService/CreateTemplate", &input, &as_ed);
        assert_eq!(status, StatusCode::BAD_REQUEST, "{input}: {body}");
        assert!(body.contains(want), "{input}: {body}");
    }

    // Made by an editor.
    let (status, body) = call(
        a,
        "TemplateService/CreateTemplate",
        &format!(r#"{{"template":{good}}}}}"#),
        &as_ed,
    );
    assert_eq!(status, StatusCode::OK, "{body}");
    for want in [
        r#""name":"Churn""#,
        r#""category":"team""#,
        r#""data":"text""#,
        r#""predicts":"They left""#,
        r#""rowsMin":"500""#,
        r#""rowsGood":"2500""#,
        r#""rowsGreat":"10000""#,
        r#""tips":["ask"]"#,
        r#"{"name":"Months","kind":"number","examples":["3"]}"#,
        r#"{"name":"Note","kind":"text","optional":true}"#,
        r#"{"name":"Left","kind":"yesno","meaning":"They left"}"#,
        r#""architecture":"text-mlp""#,
        r#""team":true"#,
        r#""mine":true"#,
        r#""canEdit":true"#,
    ] {
        assert!(body.contains(want), "no {want} in {body}");
    }
    let tid = field(&body, "id").to_owned();
    let (status, body) = call(
        a,
        "TemplateService/CreateTemplate",
        &format!(r#"{{"template":{good}}}}}"#),
        &as_admin,
    );
    assert_eq!(status, StatusCode::CONFLICT, "{body}");
    assert!(
        body.contains(r#"Your team already has a template called \"Churn\". Pick another name."#),
        "{body}"
    );

    // Another editor sees it and can't change it; an admin can.
    let (status, body) = call(a, "TemplateService/ListTemplates", "{}", &as_ed2);
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(body.contains(&format!(r#""id":"{tid}""#)), "{body}");
    assert!(
        body.contains(&format!(r#""madeBy":"ed-{suffix}""#)),
        "{body}"
    );
    let (status, body) = call(
        a,
        "TemplateService/DeleteTemplate",
        &format!(r#"{{"id":"{tid}"}}"#),
        &as_ed2,
    );
    assert_eq!(status, StatusCode::FORBIDDEN, "{body}");
    assert!(
        body.contains("Only the person who made this template, or an admin, can change it."),
        "{body}"
    );
    let private = good.replace(" Churn ", "Churn 2") + r#","private":true"#;
    let (status, body) = call(
        a,
        "TemplateService/UpdateTemplate",
        &format!(r#"{{"id":"{tid}","template":{private}}}}}"#),
        &as_admin,
    );
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(body.contains(r#""name":"Churn 2""#), "{body}");
    assert!(body.contains(r#""private":true"#), "{body}");
    assert!(!body.contains(r#""mine":true"#), "{body}");
    assert!(
        body.contains(&format!(r#""madeBy":"ed-{suffix}""#)),
        "{body}"
    );

    // Private now: only its maker sees it.
    let (_, body) = call(a, "TemplateService/ListTemplates", "{}", &as_ed2);
    assert!(!body.contains(&tid), "{body}");
    let (_, body) = call(a, "TemplateService/ListTemplates", "{}", &as_ed);
    assert!(body.contains(&tid), "{body}");

    // The catalog's own can't be changed.
    let (_, body) = call(a, "TemplateService/ListTemplates", "{}", &as_ed);
    // The last in the list is the catalog's.
    let last = body.rfind(r#"{"id":""#).unwrap();
    let builtin = field(&body[last..], "id").to_owned();
    let (status, body) = call(
        a,
        "TemplateService/DeleteTemplate",
        &format!(r#"{{"id":"{builtin}"}}"#),
        &as_admin,
    );
    assert_eq!(status, StatusCode::FORBIDDEN, "{body}");
    assert!(
        body.contains("Templates that come with mimir can't be changed. Make a copy instead."),
        "{body}"
    );

    let (status, body) = call(
        a,
        "TemplateService/DeleteTemplate",
        &format!(r#"{{"id":"{tid}"}}"#),
        &as_ed,
    );
    assert_eq!(status, StatusCode::OK, "{body}");
    let (status, body) = call(
        a,
        "TemplateService/DeleteTemplate",
        &format!(r#"{{"id":"{tid}"}}"#),
        &as_ed,
    );
    assert_eq!(status, StatusCode::NOT_FOUND, "{body}");
    assert!(body.contains("No such template."), "{body}");

    let got: Vec<(String, String)> = tables::AuditEvent::query()
        .filter(tables::AuditEvent::TEAM_ID.eq(Some(home.id.clone())))
        .all(&db)
        .unwrap()
        .into_iter()
        .map(|e| (e.action, e.target))
        .collect();
    for want in [
        ("template.create", "Churn"),
        ("template.update", "Churn 2"),
        ("template.delete", "Churn 2"),
    ] {
        assert!(
            got.iter().any(|g| (g.0.as_str(), g.1.as_str()) == want),
            "no {want:?} in {got:?}"
        );
    }

    tables::User::query()
        .filter(tables::User::TEAM_ID.eq(Some(home.id.clone())))
        .delete(&db)
        .unwrap();
    tables::AuditEvent::query()
        .filter(tables::AuditEvent::TEAM_ID.eq(Some(home.id.clone())))
        .delete(&db)
        .unwrap();
    home.delete(&db).unwrap();
}

#[test]
fn saved_connections() {
    let Ok(url) = std::env::var("MIMIR_TEST_DATABASE_URL") else {
        eprintln!("MIMIR_TEST_DATABASE_URL is not set; skipping");
        return;
    };
    let _one_at_a_time = serial();
    let db = PgDb::connect(&url).unwrap();
    let suffix = id();
    let mut home = tables::Team {
        id: id(),
        name: format!("Conn {suffix}"),
        create_time: at("2026-01-01T00:00:00Z"),
    };
    home.insert(&db).unwrap();
    let mut other = tables::Team {
        id: id(),
        name: format!("Conn other {suffix}"),
        create_time: at("2026-01-01T00:00:00Z"),
    };
    other.insert(&db).unwrap();
    let admin = user(&db, &home.id, &format!("adm-{suffix}@example.com"), 3, "");
    let stranger = user(&db, &other.id, &format!("str-{suffix}@example.com"), 4, "");
    let (_, admin_cookie) = session(&db, &admin);
    let (_, stranger_cookie) = session(&db, &stranger);
    let box_ = SecretBox::new(&KEY);
    let conn = |name: &str, kind: &str, settings: serde_json::Value, secret: &str| {
        let cid = id();
        let mut c = tables::Connection {
            id: cid.clone(),
            create_time: at("2026-01-02T00:00:00Z"),
            name: name.into(),
            team_id: Some(home.id.clone()),
            kind: kind.into(),
            settings,
            secret: box_
                .seal(secret, &format!("connections.secret:{cid}"))
                .unwrap(),
            check_time: None,
            check_ok: false,
            check_message: String::new(),
            created_by: "adm".into(),
        };
        c.insert(&db).unwrap();
        cid
    };
    let shop = conn(
        "Shop",
        "postgres",
        serde_json::json!({"host":"db.example.com","port":5432,"database":"shop","user":"reader","ssl":"prefer"}),
        "pw",
    );
    let bucket = conn(
        "Bucket",
        "r2",
        serde_json::json!({"bucket":"b1","account_id":"acc"}),
        "",
    );
    let mut sol = tables::Solution {
        id: id(),
        create_time: at("2026-01-03T00:00:00Z"),
        name: "Reorder".into(),
        team_id: Some(home.id.clone()),
        about: String::new(),
        dataset_id: String::new(),
        steps: serde_json::json!({}),
        created_by: String::new(),
        driver: String::new(),
        dsn: String::new(),
        connection_id: shop.clone(),
        source_query: String::new(),
    };
    sol.insert(&db).unwrap();

    let rust = server(url);
    let a = rust.addr;
    let as_admin = [("cookie", admin_cookie.as_str()), ("user-agent", CHROME)];
    let as_stranger = [("cookie", stranger_cookie.as_str()), ("user-agent", CHROME)];

    let (status, body) = call(a, "ConnectionService/ListConnections", "{}", &as_admin);
    assert_eq!(status, StatusCode::OK, "{body}");
    let b = body.find(r#""name":"Bucket""#).unwrap();
    let s = body.find(r#""name":"Shop""#).unwrap();
    assert!(b < s, "by name: {body}");
    for want in [
        r#""summary":"db.example.com:5432 / shop""#,
        r#""summary":"bucket b1""#,
        r#""hasSecret":true"#,
        r#""uses":1"#,
    ] {
        assert!(body.contains(want), "no {want} in {body}");
    }
    assert!(!body.contains("\"pw\""), "{body}");
    let (_, body) = call(a, "ConnectionService/ListConnections", "{}", &as_stranger);
    assert!(!body.contains(&shop), "{body}");

    let (status, body) = call(
        a,
        "ConnectionService/GetConnection",
        &format!(r#"{{"id":"{shop}"}}"#),
        &as_admin,
    );
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(
        body.contains(&format!(
            r#""uses":[{{"kind":"solution","id":"{}","name":"Reorder"}}]"#,
            sol.id
        )),
        "{body}"
    );
    let (status, body) = call(
        a,
        "ConnectionService/GetConnection",
        &format!(r#"{{"id":"{shop}"}}"#),
        &as_stranger,
    );
    assert_eq!(status, StatusCode::NOT_FOUND, "{body}");
    assert!(body.contains("No such connection."), "{body}");

    // In use: kept. Free: gone.
    let (status, body) = call(
        a,
        "ConnectionService/DeleteConnection",
        &format!(r#"{{"id":"{shop}"}}"#),
        &as_admin,
    );
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    assert!(
        body.contains("Something still reads through this connection."),
        "{body}"
    );
    let (status, body) = call(
        a,
        "ConnectionService/DeleteConnection",
        &format!(r#"{{"id":"{bucket}"}}"#),
        &as_admin,
    );
    assert_eq!(status, StatusCode::OK, "{body}");
    let (status, _) = call(
        a,
        "ConnectionService/DeleteConnection",
        &format!(r#"{{"id":"{bucket}"}}"#),
        &as_admin,
    );
    assert_eq!(status, StatusCode::NOT_FOUND);

    // Made: fields checked and filled in, the secret kept apart.
    let (status, body) = call(
        a,
        "ConnectionService/CreateConnection",
        r#"{"name":" Warehouse ","kind":"mysql","settings":{"host":" wh.example.com ","database":"stock","user":"ro"},"secret":"pw"}"#,
        &as_admin,
    );
    assert_eq!(status, StatusCode::OK, "{body}");
    for want in [
        r#""name":"Warehouse""#,
        r#""summary":"wh.example.com:3306 / stock""#,
        r#""ssl":"prefer""#,
        r#""hasSecret":true"#,
    ] {
        assert!(body.contains(want), "no {want} in {body}");
    }
    assert!(!body.contains("\"pw\""), "{body}");
    let (status, body) = call(
        a,
        "ConnectionService/CreateConnection",
        r#"{"name":"Warehouse","kind":"postgres","settings":{"host":"wh","database":"stock","user":"ro"}}"#,
        &as_admin,
    );
    assert_eq!(status, StatusCode::CONFLICT, "{body}");
    assert!(
        body.contains(r#"There's already a connection called \"Warehouse\". Pick another name."#),
        "{body}"
    );
    for (req, want) in [
        (
            r#"{"name":"X","kind":"postgres","settings":{"host":"db"}}"#,
            "Name the database.",
        ),
        (
            r#"{"name":"X","kind":"s3","settings":{"bucket":"b","region":"EU","accessKeyId":"k"},"secret":"s"}"#,
            r#"\"EU\" isn't an AWS region; it looks like us-east-1."#,
        ),
        (
            r#"{"name":"X","kind":"postgres","settings":{"host":"db","database":"d","user":"u","via":["no-such-worker"]}}"#,
            "One of the workers picked to read this database was deleted. Pick another.",
        ),
        (r#"{"name":"X","kind":"telnet"}"#, "Choose what to connect."),
        (
            r#"{"name":"X","kind":"sqlite","settings":{"path":"/srv/other.db"}}"#,
            "SQLite databases can't be read by this server. Copy the table to PostgreSQL, MySQL or MariaDB, or export it as CSV and upload that.",
        ),
    ] {
        let (status, body) = call(a, "ConnectionService/CreateConnection", req, &as_admin);
        assert_eq!(status, StatusCode::BAD_REQUEST, "{req}: {body}");
        assert!(body.contains(want), "{req}: no {want} in {body}");
    }
    // Never the server's own database.
    let own = connections::own::pg_target(&url_of_test()).unwrap();
    let (status, body) = call(
        a,
        "ConnectionService/CreateConnection",
        &format!(
            r#"{{"name":"Own","kind":"postgres","settings":{{"host":"{}","port":{},"database":"{}","user":"x"}}}}"#,
            own.0, own.1, own.2
        ),
        &as_admin,
    );
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    assert!(
        body.contains("That is this server's own database. Point at another database."),
        "{body}"
    );

    // Changed: what reads through it gets the new address.
    let (status, body) = call(
        a,
        "ConnectionService/UpdateConnection",
        &format!(
            r#"{{"id":"{shop}","name":"Shop 2","settings":{{"host":"db2.example.com","port":6000,"database":"shop","user":"reader","ssl":"require"}},"keepSecret":true}}"#
        ),
        &as_admin,
    );
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(
        body.contains(r#""summary":"db2.example.com:6000 / shop""#) && body.contains(r#""uses":1"#),
        "{body}"
    );
    let row = tables::Solution::query()
        .filter(tables::Solution::ID.eq(sol.id.clone()))
        .first(&db)
        .unwrap()
        .unwrap();
    assert_eq!(
        box_.open(&row.dsn, &format!("solutions.dsn:{}", sol.id))
            .unwrap(),
        "postgres://reader:pw@db2.example.com:6000/shop?sslmode=require"
    );
    let (status, body) = call(
        a,
        "ConnectionService/UpdateConnection",
        &format!(r#"{{"id":"{shop}","name":"Warehouse","settings":{{"host":"db"}}}}"#),
        &as_admin,
    );
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    assert!(body.contains("Name the database."), "{body}");
    let (status, body) = call(
        a,
        "ConnectionService/UpdateConnection",
        &format!(r#"{{"id":"{shop}","name":"x","settings":{{}}}}"#),
        &as_stranger,
    );
    assert_eq!(status, StatusCode::NOT_FOUND, "{body}");

    // A pasted string read into fields.
    let (status, body) = call(
        a,
        "ConnectionService/ParseConnectionString",
        r#"{"kind":"postgres","connectionString":" postgres://al%40ice:s3cret@db:5433/shop?sslmode=verify-full "}"#,
        &as_admin,
    );
    assert_eq!(status, StatusCode::OK, "{body}");
    for want in [
        r#""host":"db""#,
        r#""port":5433"#,
        r#""user":"al@ice""#,
        r#""ssl":"require""#,
        r#""secret":"s3cret""#,
    ] {
        assert!(body.contains(want), "no {want} in {body}");
    }
    let (status, body) = call(
        a,
        "ConnectionService/ParseConnectionString",
        r#"{"kind":"mysql","connectionString":"nonsense"}"#,
        &as_admin,
    );
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    assert!(
        body.contains("That isn't a MySQL connection string"),
        "{body}"
    );

    let events = tables::AuditEvent::query()
        .filter(tables::AuditEvent::TEAM_ID.eq(Some(home.id.clone())))
        .all(&db)
        .unwrap();
    assert!(
        events
            .iter()
            .any(|e| e.action == "connection.delete" && e.target == "Bucket"),
        "{events:?}"
    );
    for (action, target, detail) in [
        (
            "connection.create",
            "Warehouse",
            "wh.example.com:3306 / stock",
        ),
        ("connection.update", "Shop 2", "db2.example.com:6000 / shop"),
    ] {
        assert!(
            events
                .iter()
                .any(|e| e.action == action && e.target == target && e.detail == detail),
            "no {action} in {events:?}"
        );
    }

    sol.delete(&db).unwrap();
    for t in [&home.id, &other.id] {
        tables::Connection::query()
            .filter(tables::Connection::TEAM_ID.eq(Some(t.clone())))
            .delete(&db)
            .unwrap();
        tables::User::query()
            .filter(tables::User::TEAM_ID.eq(Some(t.clone())))
            .delete(&db)
            .unwrap();
        tables::AuditEvent::query()
            .filter(tables::AuditEvent::TEAM_ID.eq(Some(t.clone())))
            .delete(&db)
            .unwrap();
    }
    home.delete(&db).unwrap();
    other.delete(&db).unwrap();
}

#[test]
fn outside_databases_are_read() {
    let Ok(url) = std::env::var("MIMIR_TEST_DATABASE_URL") else {
        eprintln!("MIMIR_TEST_DATABASE_URL is not set; skipping");
        return;
    };
    let _one_at_a_time = serial();
    // A team's own database, beside the server's on the same server.
    let outside = with_database(&url, "mimir_rs_outside");
    let mut admin_conn = dbio_postgres::Conn::connect(&url).unwrap();
    let _ = admin_conn.batch_execute("CREATE DATABASE mimir_rs_outside");
    let mut theirs = dbio_postgres::Conn::connect(&outside).unwrap();
    theirs
        .batch_execute(
            "DROP SCHEMA IF EXISTS sales CASCADE;
             DROP TABLE IF EXISTS orders, customers CASCADE;
             CREATE TABLE customers(id bigserial PRIMARY KEY, name text NOT NULL, email varchar(200), notes jsonb);
             CREATE INDEX ON customers(email);
             CREATE TABLE orders(id int PRIMARY KEY, customer_id bigint REFERENCES customers(id), placed timestamptz);
             CREATE SCHEMA sales;
             CREATE TABLE sales.leads(id serial PRIMARY KEY, score real);
             INSERT INTO customers(name, email) SELECT 'c' || g, NULL FROM generate_series(1, 25) g;
             INSERT INTO orders VALUES (1, 1, '2024-02-29 10:11:12+00');",
        )
        .unwrap();

    let db = PgDb::connect(&url).unwrap();
    let suffix = id();
    let mut home = tables::Team {
        id: id(),
        name: format!("Outside {suffix}"),
        create_time: at("2026-01-01T00:00:00Z"),
    };
    home.insert(&db).unwrap();
    let admin = user(&db, &home.id, &format!("out-{suffix}@example.com"), 3, "");
    let (_, cookie) = session(&db, &admin);
    let rust = server(url.clone());
    let a = rust.addr;
    let as_admin = [("cookie", cookie.as_str()), ("user-agent", CHROME)];
    let create = |name: &str, kind: &str, settings: &str, secret: &str| {
        let (status, body) = call(
            a,
            "ConnectionService/CreateConnection",
            &format!(
                r#"{{"name":"{name}","kind":"{kind}","settings":{settings},"secret":{}}}"#,
                serde_json::Value::String(secret.into())
            ),
            &as_admin,
        );
        assert_eq!(status, StatusCode::OK, "{body}");
        let v: serde_json::Value = serde_json::from_str(&body).unwrap();
        v["connection"]["id"].as_str().unwrap().to_owned()
    };
    let shop = create("Shop", "postgres", r#"{"raw":true}"#, &outside);

    let (status, body) = call(
        a,
        "ConnectionService/ListTables",
        &format!(r#"{{"connectionId":"{shop}"}}"#),
        &as_admin,
    );
    assert_eq!(status, StatusCode::OK, "{body}");
    // Sorted by name, public tables bare, the rest schema-qualified; the
    // keys, indexes and references as the catalog has them.
    assert!(
        body.contains(
            r#"{"name":"customers","rows":"-1","columns":[{"name":"id","type":"bigint","kind":"number","key":true,"indexed":true},{"name":"name","type":"text","kind":"text"},{"name":"email","type":"character varying","kind":"text","nullable":true,"indexed":true},{"name":"notes","type":"jsonb","kind":"text","nullable":true,"large":true}]}"#
        ),
        "{body}"
    );
    assert!(
        body.contains(r#"{"name":"customer_id","type":"bigint","kind":"number","nullable":true,"refTable":"customers","refColumn":"id"}"#),
        "{body}"
    );
    let c = body.find(r#""name":"customers""#).unwrap();
    let o = body.find(r#""name":"orders""#).unwrap();
    let l = body.find(r#""name":"sales.leads""#).unwrap();
    assert!(c < o && o < l, "{body}");

    let (status, body) = call(
        a,
        "ConnectionService/TestConnection",
        &format!(r#"{{"id":"{shop}"}}"#),
        &as_admin,
    );
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(
        body,
        r#"{"ok":true,"message":"Connected. This user can read 3 tables.","tables":3}"#
    );
    let saved = tables::Connection::find(&db, shop.clone())
        .unwrap()
        .unwrap();
    assert!(saved.check_ok && saved.check_time.is_some());
    assert_eq!(
        saved.check_message,
        "Connected. This user can read 3 tables."
    );

    // Settings that aren't the saved ones are tried, not recorded.
    let wrong = with_database(&url, "mimir_rs_nowhere");
    let (status, body) = call(
        a,
        "ConnectionService/TestConnection",
        &format!(
            r#"{{"id":"{shop}","settings":{{"raw":true}},"secret":{}}}"#,
            serde_json::Value::String(wrong)
        ),
        &as_admin,
    );
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(
        body.starts_with(r#"{"message":"Couldn't connect: "#),
        "{body}"
    );
    assert!(body.contains("mimir_rs_nowhere"), "{body}");
    let saved = tables::Connection::find(&db, shop.clone())
        .unwrap()
        .unwrap();
    assert!(saved.check_ok, "the saved test stands");

    // Never the server's own database.
    let (status, body) = call(
        a,
        "ConnectionService/TestConnection",
        &format!(
            r#"{{"kind":"postgres","settings":{{"raw":true}},"secret":{}}}"#,
            serde_json::Value::String(url.clone())
        ),
        &as_admin,
    );
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    assert!(
        body.contains("That is this server's own database."),
        "{body}"
    );

    // SQLite files aren't read, and trying one says what to do instead.
    let (status, body) = call(
        a,
        "ConnectionService/TestConnection",
        r#"{"kind":"sqlite","settings":{"path":"/srv/shop.db"}}"#,
        &as_admin,
    );
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(
        body,
        r#"{"message":"SQLite databases can't be read by this server. Copy the table to PostgreSQL, MySQL or MariaDB, or export it as CSV and upload that."}"#
    );

    // libpq's own form, with settings for the session, and arrays, which
    // are written as Go writes a list.
    let at = connections::own::pg_target(&outside).unwrap();
    let who = outside
        .split_once("://")
        .unwrap()
        .1
        .split_once('@')
        .unwrap();
    let (user, password) = who.0.split_once(':').unwrap_or((who.0, ""));
    let words = |more: &str| {
        let (host, port, database) = &at;
        let login = format!("user={user} password='{password}'");
        format!("host={host} port={port} dbname={database} {login} {more}")
    };
    let settings = "sslmode=disable search_path='sales, public' application_name='mimir test' \
                    timezone=Asia/Jakarta connect_timeout=5 keepalives_idle=30";
    let written = create("Words", "postgres", r#"{"raw":true}"#, &words(settings));
    let query =
        "SELECT array_agg(relname ORDER BY relname) AS names, ARRAY[[1,NULL],[3,4]] AS grid, \
                 current_setting('TimeZone') AS zone, current_setting('application_name') AS app, \
                 current_setting('search_path') AS path \
                 FROM pg_class WHERE relname IN ('customers', 'orders')";
    let ask = serde_json::json!({ "connectionId": written, "query": query }).to_string();
    let (status, body) = call(a, "ConnectionService/PreviewQuery", &ask, &as_admin);
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(
        body.contains(
            r#""values":["[customers orders]","[[1 \u003cnil\u003e] [3 4]]","Asia/Jakarta","mimir test","sales, public"]"#
        ) || body.contains(
            r#""values":["[customers orders]","[[1 <nil>] [3 4]]","Asia/Jakarta","mimir test","sales, public"]"#
        ),
        "{body}"
    );
    // A setting nothing here follows is refused by name.
    let ask = serde_json::json!({
        "kind": "postgres",
        "settings": { "raw": true },
        "secret": words("require_auth=scram-sha-256"),
    });
    let (status, body) = call(
        a,
        "ConnectionService/TestConnection",
        &ask.to_string(),
        &as_admin,
    );
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(
        body.starts_with(
            r#"{"message":"The connection setting require_auth isn't supported here; "#
        ),
        "{body}"
    );
    let api = create(
        "Api",
        "webapi",
        r#"{"address":"https://api.example.com/v1"}"#,
        "",
    );
    let (status, body) = call(
        a,
        "ConnectionService/ListTables",
        &format!(r#"{{"connectionId":"{api}"}}"#),
        &as_admin,
    );
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    assert!(body.contains("Pick a database connection."), "{body}");
    let (status, _) = call(
        a,
        "ConnectionService/ListTables",
        r#"{"connectionId":"nope"}"#,
        &as_admin,
    );
    assert_eq!(status, StatusCode::NOT_FOUND);

    // Queries are.
    let (status, body) = call(
        a,
        "ConnectionService/BuildQuery",
        &format!(
            r#"{{"connectionId":"{shop}","spec":{{"table":"Orders","columns":["id","Total"],"filters":[{{"column":"x","op":"contains","value":"a%"}}],"limit":"5"}}}}"#
        ),
        &as_admin,
    );
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(
        body,
        r#"{"query":"SELECT id, \"Total\"\nFROM \"Orders\"\nWHERE x LIKE '%a\\%%' ESCAPE '\\'\nLIMIT 5"}"#
    );
    let (status, body) = call(
        a,
        "ConnectionService/BuildQuery",
        &format!(r#"{{"connectionId":"{api}","spec":{{"table":"x"}}}}"#),
        &as_admin,
    );
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    assert!(
        body.contains("Pick a database connection to build a query."),
        "{body}"
    );

    // Tried: the first rows, values, and how many in all.
    let preview = |q: &str| {
        call(
            a,
            "ConnectionService/PreviewQuery",
            &format!(
                r#"{{"connectionId":"{shop}","query":{}}}"#,
                serde_json::Value::String(q.into())
            ),
            &as_admin,
        )
    };
    let (status, body) = preview("select id, name, email from customers order by id;");
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(
        body.starts_with(r#"{"columns":[{"name":"id","kind":"number"},{"name":"name","kind":"text"},{"name":"email","kind":"empty"}],"sample":[{"values":["1","c1",""]}"#),
        "{body}"
    );
    assert!(body.ends_with(r#""rows":"25"}"#), "{body}");
    let (status, body) = preview("select id, placed from orders");
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(body.contains(r#"["1","2024-02-29T"#), "{body}");
    let (status, body) = preview("delete from customers");
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    assert!(body.contains("Only a SELECT can be tried"), "{body}");
    let (status, body) = preview("select * from nope");
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    assert!(body.contains("relation"), "{body}");

    // Checked: the database's own plan, and tips.
    let check = |q: &str, target: &str| {
        call(
            a,
            "ConnectionService/CheckQuery",
            &format!(
                r#"{{"connectionId":"{shop}","query":{},"target":"{target}"}}"#,
                serde_json::Value::String(q.into())
            ),
            &as_admin,
        )
    };
    let (status, body) = check(
        "select id, name, email from customers where name = 'c1'",
        "email",
    );
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(
        body.contains(r#"{"kind":"scan","table":"customers","rows":"#),
        "{body}"
    );
    assert!(body.contains(r#""columns":["name"]}"#), "{body}");
    assert!(
        body.contains(r#""title":"Your answer column can be empty","why":"Rows where email is empty can't teach anything. Leave them out.","query":"select id, name, email from customers where name = 'c1'\n  AND email IS NOT NULL"}"#),
        "{body}"
    );
    let (status, body) = check("select id from orders", "");
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(
        body.contains(r#""tips":[{"level":"ok","title":"Nothing slow found""#),
        "{body}"
    );
    let (status, body) = check("delete from customers", "");
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    assert!(body.contains("Only a SELECT can be checked."), "{body}");
}

#[test]
fn datasets_are_listed() {
    let Ok(url) = std::env::var("MIMIR_TEST_DATABASE_URL") else {
        eprintln!("MIMIR_TEST_DATABASE_URL is not set; skipping");
        return;
    };
    let _one_at_a_time = serial();
    let db = PgDb::connect(&url).unwrap();
    let suffix = id();
    let mut home = tables::Team {
        id: id(),
        name: format!("Datasets {suffix}"),
        create_time: at("2026-01-01T00:00:00Z"),
    };
    home.insert(&db).unwrap();
    let admin = user(&db, &home.id, &format!("ds-{suffix}@example.com"), 3, "");
    let (_, cookie) = session(&db, &admin);

    // An upload, a version of it a run learned from, rows from storage,
    // and the examples of a history.
    let mut churn = dataset(&home.id, "churn", 1, "2026-02-01T00:00:00Z");
    churn.insert(&db).unwrap();
    let mut kept = dataset(&home.id, "churn", 1, "2026-02-02T00:00:00Z");
    kept.version_of = churn.id.clone();
    kept.insert(&db).unwrap();
    let mut stored = dataset(&home.id, "stored", 1, "2026-02-03T00:00:00Z");
    stored.driver = "s3".into();
    stored.source_query = "exports/churn.csv".into();
    stored.dsn = SecretBox::new(&KEY)
        .seal(
            r#"{"provider":"r2","endpoint":"https://acct.r2.cloudflarestorage.com","region":"auto","bucket":"exports","access_key_id":"k","secret_access_key":"s"}"#,
            &format!("datasets.dsn:{}", stored.id),
        )
        .unwrap();
    stored.insert(&db).unwrap();
    let mut history = dataset(&home.id, "history", 1, "2026-02-04T00:00:00Z");
    history.forecast_id = id();
    history.insert(&db).unwrap();
    run_on(&home.id, &kept.id, 1).insert(&db).unwrap();
    let dir = test_data().join("datasets");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(
        dir.join(format!("{}.csv", churn.id)),
        "age, churned\n31, yes\n\n45,\"no\"\n",
    )
    .unwrap();

    let rust = server(url.clone());
    let a = rust.addr;
    let as_admin = [("cookie", cookie.as_str()), ("user-agent", CHROME)];
    let (status, body) = call(a, "DatasetService/ListDatasets", "{}", &as_admin);
    assert_eq!(status, StatusCode::OK, "{body}");
    let v: serde_json::Value = serde_json::from_str(&body).unwrap();
    let names: Vec<&str> = v["datasets"]
        .as_array()
        .unwrap()
        .iter()
        .map(|d| d["name"].as_str().unwrap())
        .collect();
    // Newest first; the version shows as the dataset it is a version of.
    assert_eq!(names, ["history", "stored", "churn"]);
    let d = &v["datasets"][2];
    assert_eq!(d["versions"], 1);
    assert_eq!(d["origin"], "upload");
    assert!(d["architectures"]
        .as_array()
        .unwrap()
        .contains(&serde_json::json!("table-forest")));
    assert_eq!(
        d["columns"],
        serde_json::json!([{"name":"age","kind":"number","fill":40.5,"max":60,"reads":"usual"}])
    );
    assert_eq!(v["datasets"][0]["origin"], "history");
    assert_eq!(
        v["datasets"][1]["storage"],
        serde_json::json!({"provider":"r2","endpoint":"https://acct.r2.cloudflarestorage.com","bucket":"exports","path":"exports/churn.csv"})
    );
    assert!(v["datasets"][1].get("query").is_none(), "{body}");
    assert_eq!(v["datasets"][1]["origin"], "storage");
    // The run on the version reads the dataset, and holds it.
    assert_eq!(
        v["uses"],
        serde_json::json!([{"datasetId": churn.id, "kind": "training_run", "id": v["uses"][0]["id"], "name": "nightly", "busy": true}])
    );

    let get = |id: &str| {
        call(
            a,
            "DatasetService/GetDataset",
            &format!(r#"{{"id":"{id}"}}"#),
            &as_admin,
        )
    };
    let (status, body) = get(&churn.id);
    assert_eq!(status, StatusCode::OK, "{body}");
    let v: serde_json::Value = serde_json::from_str(&body).unwrap();
    assert_eq!(
        v["sample"],
        serde_json::json!([{"values":["age","churned"]},{"values":["31","yes"]},{"values":["45","no"]}])
    );
    assert_eq!(v["versions"][0]["id"], kept.id.as_str());
    assert_eq!(v["versionUses"][0]["busy"], true);
    assert!(v.get("uses").is_none(), "{body}");
    assert_eq!(v["dataset"]["versions"], 1);
    // A history's examples are served too; this one's forecast is gone.
    let (status, body) = get(&history.id);
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(
        serde_json::from_str::<serde_json::Value>(&body).unwrap()["dataset"]["origin"],
        "history"
    );
    let (status, _) = get("nope");
    assert_eq!(status, StatusCode::NOT_FOUND);
}

#[test]
fn dataset_rows_are_paged_and_datasets_deleted() {
    let Ok(url) = std::env::var("MIMIR_TEST_DATABASE_URL") else {
        eprintln!("MIMIR_TEST_DATABASE_URL is not set; skipping");
        return;
    };
    let _one_at_a_time = serial();
    let db = PgDb::connect(&url).unwrap();
    let suffix = id();
    let mut home = tables::Team {
        id: id(),
        name: format!("Dataset rows {suffix}"),
        create_time: at("2026-01-01T00:00:00Z"),
    };
    home.insert(&db).unwrap();
    let admin = user(&db, &home.id, &format!("rows-{suffix}@example.com"), 3, "");
    let (_, cookie) = session(&db, &admin);
    let dir = test_data().join("datasets");
    std::fs::create_dir_all(&dir).unwrap();

    let mut table = dataset(&home.id, "table", 1, "2026-02-01T00:00:00Z");
    table.insert(&db).unwrap();
    let csv: String = std::iter::once("n, half\n".to_owned())
        .chain((1..=60).map(|i| format!("{i}, {}\n", i / 2)))
        .chain(std::iter::once("\"broken\n".to_owned()))
        .collect();
    std::fs::write(dir.join(format!("{}.csv", table.id)), csv).unwrap();
    let mut text = dataset(&home.id, "text", 5, "2026-02-02T00:00:00Z");
    text.insert(&db).unwrap();
    std::fs::write(dir.join(format!("{}.csv", text.id)), "Hello there.").unwrap();
    let mut photos = dataset(&home.id, "photos", 3, "2026-02-03T00:00:00Z");
    photos.insert(&db).unwrap();
    let mut lost = dataset(&home.id, "lost", 1, "2026-02-04T00:00:00Z");
    lost.insert(&db).unwrap();
    // One a waiting run holds, one a finished run learned from (and a
    // version of it), and one nothing reads.
    let mut held = dataset(&home.id, "held", 1, "2026-02-05T00:00:00Z");
    held.insert(&db).unwrap();
    run_on(&home.id, &held.id, 1).insert(&db).unwrap();
    let mut taught = dataset(&home.id, "taught", 1, "2026-02-06T00:00:00Z");
    taught.insert(&db).unwrap();
    let mut version = dataset(&home.id, "taught", 1, "2026-02-07T00:00:00Z");
    version.version_of = taught.id.clone();
    version.insert(&db).unwrap();
    let mut done = run_on(&home.id, &taught.id, 4);
    done.insert(&db).unwrap();
    std::fs::write(dir.join(format!("{}.csv", taught.id)), "a\n1\n").unwrap();
    let job_dir = test_data().join("training").join(&done.id);
    std::fs::create_dir_all(&job_dir).unwrap();

    let rust = server(url.clone());
    let a = rust.addr;
    let as_admin = [("cookie", cookie.as_str()), ("user-agent", CHROME)];
    let rows = |body: &str| call(a, "DatasetService/ListDatasetRows", body, &as_admin);

    let (status, body) = rows(&format!(r#"{{"id":"{}"}}"#, table.id));
    assert_eq!(status, StatusCode::OK, "{body}");
    let v: serde_json::Value = serde_json::from_str(&body).unwrap();
    assert_eq!(v["columns"], serde_json::json!(["n", "half"]));
    assert_eq!(v["total"], "60");
    assert_eq!(v["rows"].as_array().unwrap().len(), 50);
    assert_eq!(v["rows"][0], serde_json::json!({"values":["1","0"]}));
    let (_, body) = rows(&format!(r#"{{"id":"{}","offset":58,"limit":5}}"#, table.id));
    let v: serde_json::Value = serde_json::from_str(&body).unwrap();
    assert_eq!(
        v["rows"],
        serde_json::json!([{"values":["59","29"]},{"values":["60","30"]}])
    );
    let (_, body) = rows(&format!(r#"{{"id":"{}"}}"#, text.id));
    let v: serde_json::Value = serde_json::from_str(&body).unwrap();
    assert_eq!(
        v,
        serde_json::json!({
            "total": "1",
            "text": "Hello there.",
            "examples": [{"place": "1", "answer": "Hello there.", "times": "1"}],
        })
    );
    let (status, body) = rows(&format!(r#"{{"id":"{}"}}"#, photos.id));
    assert_eq!((status, body.as_str()), (StatusCode::OK, "{}"));
    let (status, body) = rows(&format!(r#"{{"id":"{}"}}"#, lost.id));
    assert_eq!(status, StatusCode::NOT_FOUND, "{body}");
    assert!(
        body.contains("The rows of lost are missing from the server."),
        "{body}"
    );
    // Rows a finding picks are served too (tests/datasets.rs).
    let (status, body) = rows(&format!(
        r#"{{"id":"{}","match":{{"finding":"blank","column":"n"}}}}"#,
        table.id
    ));
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    assert!(
        body.contains(r#"Mimir can't pick the rows for \"blank\"."#),
        "{body}"
    );

    let delete = |id: &str, runs: bool| {
        call(
            a,
            "DatasetService/DeleteDataset",
            &format!(r#"{{"id":"{id}","deleteRuns":{runs}}}"#),
            &as_admin,
        )
    };
    let (status, body) = delete(&taught.id, false);
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    assert!(
        body.contains("Training runs still use these examples. Delete those runs first."),
        "{body}"
    );
    let (status, body) = delete(&held.id, true);
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    assert!(body.contains("A training run is still learning"), "{body}");
    let (status, body) = delete(&taught.id, true);
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(!dir.join(format!("{}.csv", taught.id)).exists());
    assert!(!job_dir.exists());
    for gone in [&taught.id, &version.id] {
        assert!(tables::Dataset::query()
            .filter(tables::Dataset::ID.eq(gone.clone()))
            .first(&db)
            .unwrap()
            .is_none());
    }
    let (status, _) = delete(&taught.id, true);
    assert_eq!(status, StatusCode::NOT_FOUND);

    let (status, body) = call(
        a,
        "DatasetService/DeleteDatasets",
        &format!(
            r#"{{"ids":["{}","{}","{}","nope"]}}"#,
            photos.id, held.id, photos.id
        ),
        &as_admin,
    );
    assert_eq!(status, StatusCode::OK, "{body}");
    let v: serde_json::Value = serde_json::from_str(&body).unwrap();
    assert_eq!(v["deletedIds"], serde_json::json!([photos.id]));
    assert_eq!(
        v["failed"],
        serde_json::json!([
            {"id": held.id, "name": "held", "reason": "Training runs still use these examples. Delete those runs first."},
            {"id": "nope", "reason": "No such dataset."}
        ])
    );
    let (status, body) = call(a, "DatasetService/DeleteDatasets", "{}", &as_admin);
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    assert!(
        body.contains("Pick at least one dataset to delete."),
        "{body}"
    );

    let events = tables::AuditEvent::query()
        .filter(tables::AuditEvent::TEAM_ID.eq(Some(home.id.clone())))
        .all(&db)
        .unwrap();
    let mut seen: Vec<(String, String, String)> = events
        .into_iter()
        .map(|e| (e.action, e.target, e.detail))
        .collect();
    seen.sort();
    assert_eq!(
        seen,
        [
            (
                "dataset.delete".to_owned(),
                "photos".to_owned(),
                String::new()
            ),
            (
                "dataset.delete".to_owned(),
                "taught".to_owned(),
                "with 1 training runs".to_owned()
            ),
        ]
    );
}

/// What `bodies`, all sent to `method` at once, are answered.
fn at_once(
    addr: SocketAddr,
    method: &str,
    bodies: Vec<String>,
    headers: &[(&str, &str)],
) -> Vec<(StatusCode, String)> {
    let url = format!("http://{addr}/mimir.v1.{method}");
    kinetio::Runtime::new().unwrap().block_on(async {
        let mut calls = Vec::new();
        for body in bodies {
            let mut req = Client::new()
                .post(&url)
                .header("content-type", "application/json")
                .header("user-agent", CHROME)
                .body(body.into_bytes());
            for (name, value) in headers {
                req = req.header(name, value);
            }
            calls.push(kinetio::spawn(async move {
                let res = req.send().await.unwrap();
                (res.status(), res.text().unwrap_or_default().to_owned())
            }));
        }
        let mut answers = Vec::new();
        for call in calls {
            answers.push(call.await.unwrap());
        }
        answers
    })
}

/// `password` as it is stored, but checked in a tenth of the time.
fn quick_hash(password: &str) -> String {
    let (salt, mut key) = ([7; 16], [0; 32]);
    let params = argon2::Params::new(2048, 2, 1, Some(key.len())).unwrap();
    argon2::Argon2::new(argon2::Algorithm::Argon2id, argon2::Version::V0x13, params)
        .hash_password_into(password.as_bytes(), &salt, &mut key)
        .unwrap();
    let [salt, key] = [&salt[..], &key].map(|b| STANDARD_NO_PAD.encode(b));
    format!("$argon2id$v=19$m=2048,t=2,p=1${salt}${key}")
}

/// How many of `answers` are `status` with `why`.
fn told(answers: &[(StatusCode, String)], status: StatusCode, why: &str) -> usize {
    let same = |(s, body): &&(StatusCode, String)| *s == status && body.contains(why);
    answers.iter().filter(same).count()
}

/// Sent all at once, tries are held to the limits as if they came one after
/// the other: none is told whether it was right once ten were wrong. Right
/// ones never count, however many come from one address.
#[test]
fn a_burst_of_sign_ins_gets_no_more_tries() {
    let Ok(url) = std::env::var("MIMIR_TEST_DATABASE_URL") else {
        eprintln!("MIMIR_TEST_DATABASE_URL is not set; skipping");
        return;
    };
    let _one_at_a_time = serial();
    let db = PgDb::connect(&url).unwrap();
    let suffix = id();
    let mut team = tables::Team {
        id: id(),
        name: format!("Burst {suffix}"),
        create_time: at("2026-01-01T00:00:00Z"),
    };
    team.insert(&db).unwrap();
    let email = format!("ann-{suffix}@example.com");
    let mut ann = user(&db, &team.id, &email, 2, "");
    ann.password_hash = quick_hash("the right password");
    ann.update(&db).unwrap();
    // The limits go by address: these are nobody else's.
    let rust = server_with(url, |s| {
        s.proxies = mimir_server::proxies::Proxies::parse("127.0.0.1").unwrap();
    });
    let sign_in = |from: &str, passwords: Vec<String>| {
        let bodies = passwords
            .iter()
            .map(|p| format!(r#"{{"email":"{email}","password":"{p}"}}"#));
        let from = [("x-forwarded-for", from)];
        at_once(rust.addr, "AuthService/SignIn", bodies.collect(), &from)
    };
    let right = || "the right password".to_owned();

    // An office where everybody comes back at once.
    let answers = sign_in("192.0.2.1", vec![right(); 12]);
    assert_eq!(told(&answers, StatusCode::OK, "lastSignInTime"), 12);

    let guesses = (0..40).map(|i| format!("wrong password {i}")).collect();
    let answers = sign_in("192.0.2.2", guesses);
    let wrong = told(
        &answers,
        StatusCode::UNAUTHORIZED,
        "Wrong email or password.",
    );
    let wait = told(
        &answers,
        StatusCode::TOO_MANY_REQUESTS,
        "Too many attempts. Try again in ",
    );
    assert!((6..=10).contains(&wrong), "{wrong}: {answers:?}");
    assert_eq!(wrong + wait, 40, "{answers:?}");
    // Nor does the right one get in from there now. Elsewhere it does.
    let answers = sign_in("192.0.2.2", vec![right()]);
    assert_eq!(told(&answers, StatusCode::TOO_MANY_REQUESTS, "Too many"), 1);
    let answers = sign_in("192.0.2.3", vec![right()]);
    assert_eq!(told(&answers, StatusCode::OK, ""), 1);
}

/// The same for the recovery codes of someone whose password is known.
#[test]
fn a_burst_of_recovery_codes_gets_no_more_tries() {
    let Ok(url) = std::env::var("MIMIR_TEST_DATABASE_URL") else {
        eprintln!("MIMIR_TEST_DATABASE_URL is not set; skipping");
        return;
    };
    let _one_at_a_time = serial();
    let db = PgDb::connect(&url).unwrap();
    let suffix = id();
    let mut team = tables::Team {
        id: id(),
        name: format!("Codes {suffix}"),
        create_time: at("2026-01-01T00:00:00Z"),
    };
    team.insert(&db).unwrap();
    let ann = user(
        &db,
        &team.id,
        &format!("codes-{suffix}@example.com"),
        2,
        "on",
    );
    let mut code = tables::RecoveryCode {
        user_id: ann.id.clone(),
        code_hash: hash_token("k7f32m9qx4hp"),
    };
    code.insert(&db).unwrap();
    // Signed in but for the code.
    let (mut half, cookie) = session(&db, &ann);
    half.pending = true;
    half.update(&db).unwrap();
    let rust = server_with(url, |s| {
        s.proxies = mimir_server::proxies::Proxies::parse("127.0.0.1").unwrap();
    });
    let verify = |codes: Vec<String>| {
        let bodies = codes.iter().map(|c| format!(r#"{{"code":"{c}"}}"#));
        let headers = [("x-forwarded-for", "192.0.2.4"), ("cookie", &*cookie)];
        let method = "AuthService/VerifySecondFactor";
        at_once(rust.addr, method, bodies.collect(), &headers)
    };
    let guesses = (0..40).map(|i| format!("aaaa-bbbb-cc{i:02}")).collect();
    let answers = verify(guesses);
    let wrong = told(
        &answers,
        StatusCode::UNAUTHORIZED,
        "That recovery code isn't right",
    );
    let wait = told(&answers, StatusCode::TOO_MANY_REQUESTS, "Too many attempts");
    assert!((6..=10).contains(&wrong), "{wrong}: {answers:?}");
    assert_eq!(wrong + wait, 40, "{answers:?}");
}
