// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! Signing people in with OpenID Connect, as internal/server's
//! signin_test.go does: a small provider that signs its tokens and checks
//! PKCE like a real one, and a browser that follows redirects and keeps
//! cookies. And internal/sso's `TestGitHub` with a stand-in for GitHub.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod process;

use std::collections::HashMap;
use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::{Arc, Mutex};
use std::time::{SystemTime, UNIX_EPOCH};

use aws_lc_rs::rand::SystemRandom;
use aws_lc_rs::rsa::{KeyPair as RsaKeyPair, KeySize};
use aws_lc_rs::signature::{KeyPair as _, RSA_PKCS1_SHA256};
use mimir_server::gourl;
use mimir_server::settings::{Provider, Rule, GITHUB};
use mimir_server::sso::client::Client as Sso;
use mimir_server::sso::token::encode;
use mimir_server::sso::Start;
use process::http::{console, Answer, Client};
use process::{base, port, Folder, Fresh};
use serde_json::{json, Value};

/// A request as the stand-ins read it.
struct Asked {
    path: String,
    query: HashMap<String, String>,
    form: HashMap<String, String>,
    authorization: String,
}

/// Serves `answer` on a port of its own until the test ends; the address.
fn stand_in(
    make: impl FnOnce(&str) -> Box<dyn Fn(Asked) -> (u16, String, String) + Send>,
) -> String {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    let answer = make(&url);
    std::thread::spawn(move || {
        for stream in listener.incoming().flatten() {
            serve(stream, &answer);
        }
    });
    url
}

/// One request and its answer: a status, a header line and a body.
fn serve(mut stream: TcpStream, answer: &dyn Fn(Asked) -> (u16, String, String)) {
    let (mut got, mut piece) = (Vec::new(), [0u8; 4096]);
    let (head, body) = loop {
        let n = stream.read(&mut piece).unwrap_or(0);
        if n == 0 {
            return;
        }
        got.extend_from_slice(&piece[..n]);
        let text = String::from_utf8_lossy(&got).into_owned();
        let Some((head, body)) = text.split_once("\r\n\r\n") else {
            continue;
        };
        let size = header(head, "content-length").parse().unwrap_or(0);
        if body.len() >= size {
            break (head.to_owned(), body.to_owned());
        }
    };
    let target = head.split(' ').nth(1).unwrap_or_default();
    let (path, query) = target.split_once('?').unwrap_or((target, ""));
    let (status, extra, body) = answer(Asked {
        path: path.to_owned(),
        query: gourl::parse_query(query).into_iter().collect(),
        form: gourl::parse_query(&body).into_iter().collect(),
        authorization: header(&head, "authorization").to_owned(),
    });
    let _ = stream.write_all(
        format!(
            "HTTP/1.1 {status} X\r\n{extra}\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
            body.len()
        )
        .as_bytes(),
    );
}

fn header<'a>(head: &'a str, name: &str) -> &'a str {
    head.lines()
        .filter_map(|l| l.split_once(':'))
        .find(|(k, _)| k.eq_ignore_ascii_case(name))
        .map_or("", |(_, v)| v.trim())
}

const JSON: &str = "content-type: application/json";

/// The claims the next sign-in gets.
type Next = Arc<Mutex<Value>>;

/// The provider.
fn provider(next: Next) -> String {
    stand_in(|url| {
        let url = url.to_owned();
        let key = RsaKeyPair::generate(KeySize::Rsa2048).unwrap();
        // The codes handed out, with their nonce and challenge.
        let codes = Mutex::new(HashMap::<String, (String, String)>::new());
        Box::new(move |asked| match asked.path.as_str() {
            "/.well-known/openid-configuration" => (
                200,
                JSON.into(),
                json!({
                    "issuer": url, "authorization_endpoint": format!("{url}/auth"),
                    "token_endpoint": format!("{url}/token"), "jwks_uri": format!("{url}/keys"),
                    "userinfo_endpoint": format!("{url}/me"),
                    "id_token_signing_alg_values_supported": ["RS256"],
                })
                .to_string(),
            ),
            "/keys" => {
                let public = key.public_key();
                // A 2048-bit RSAPublicKey in DER: two integers, the first
                // with a zero in front.
                let der = public.as_ref();
                let (n, e) = (encode(&der[9..265]), encode(&der[267..]));
                let one = json!({"kty": "RSA", "kid": "k1", "alg": "RS256", "use": "sig", "n": n, "e": e});
                (200, JSON.into(), json!({"keys": [one]}).to_string())
            }
            "/auth" => {
                let q = &asked.query;
                assert_eq!(q["client_id"], "mimir test");
                assert_eq!(q["code_challenge_method"], "S256");
                assert_eq!(q["scope"], "openid email profile");
                let mut codes = codes.lock().unwrap();
                let code = format!("code-{}", codes.len());
                codes.insert(
                    code.clone(),
                    (q["nonce"].clone(), q["code_challenge"].clone()),
                );
                let back = format!(
                    "location: {}?code={code}&state={}",
                    q["redirect_uri"], q["state"]
                );
                (302, back, String::new())
            }
            "/token" => {
                // This one wants the secret in the form.
                let f = &asked.form;
                if f.get("client_secret").map(String::as_str) != Some("s3cret") {
                    return (401, JSON.into(), r#"{"error":"invalid_client"}"#.into());
                }
                let (nonce, challenge) = codes.lock().unwrap()[&f["code"]].clone();
                let sum = aws_lc_rs::digest::digest(
                    &aws_lc_rs::digest::SHA256,
                    f["code_verifier"].as_bytes(),
                );
                assert_eq!(encode(sum.as_ref()), challenge);
                let mut claims = next.lock().unwrap().clone();
                let now = SystemTime::now()
                    .duration_since(UNIX_EPOCH)
                    .unwrap()
                    .as_secs();
                for (k, v) in [
                    ("iss", json!(url)),
                    ("aud", json!("mimir test")),
                    ("nonce", json!(nonce)),
                    ("exp", json!(now + 3600)),
                ] {
                    if claims.get(k).is_none() {
                        claims[k] = v;
                    }
                }
                let text = format!(
                    "{}.{}",
                    encode(br#"{"alg":"RS256","kid":"k1"}"#),
                    encode(claims.to_string().as_bytes())
                );
                let mut sig = vec![0; key.public_modulus_len()];
                key.sign(
                    &RSA_PKCS1_SHA256,
                    &SystemRandom::new(),
                    text.as_bytes(),
                    &mut sig,
                )
                .unwrap();
                let token = format!("{text}.{}", encode(&sig));
                (
                    200,
                    JSON.into(),
                    json!({"access_token": "at", "token_type": "Bearer", "id_token": token})
                        .to_string(),
                )
            }
            "/me" if asked.authorization == "Bearer at" => (
                200,
                JSON.into(),
                r#"{"sub":"u-5","email":"lee@acme.test","email_verified":"true"}"#.into(),
            ),
            _ => (404, JSON.into(), "{}".into()),
        })
    })
}

/// A browser: follows redirects and keeps cookies, by port.
#[derive(Default)]
struct Browser {
    cookies: HashMap<(u16, String), String>,
    /// Marks the way back from the provider as another site's, as a real
    /// one does.
    honest: bool,
}

impl Browser {
    fn cookie_line(&self, port: u16) -> String {
        let mine = self.cookies.iter().filter(|((p, _), _)| *p == port);
        let all: Vec<String> = mine.map(|((_, k), v)| format!("{k}={v}")).collect();
        if all.is_empty() {
            return String::new();
        }
        format!("cookie: {}\r\n", all.join("; "))
    }

    fn keep(&mut self, port: u16, answer: &Answer) {
        for line in answer.head.lines() {
            let Some((name, value)) = line.split_once(':') else {
                continue;
            };
            if !name.eq_ignore_ascii_case("set-cookie") {
                continue;
            }
            let (pair, rules) = value.trim().split_once(';').unwrap();
            let (k, v) = pair.split_once('=').unwrap();
            self.cookies.remove(&(port, k.to_owned()));
            if !rules.contains("Max-Age=0") {
                self.cookies.insert((port, k.to_owned()), v.to_owned());
            }
        }
    }

    /// Where the browser ends up, from a path on the console.
    fn go(&mut self, console: u16, path: &str) -> String {
        let (mut port, mut path) = (console, path.to_owned());
        for _ in 0..10 {
            let mut headers = self.cookie_line(port);
            if self.honest && path.contains("/callback") {
                headers.push_str("sec-fetch-site: cross-site\r\n");
            }
            let answer = Client::plain(port).get(&path, &headers);
            self.keep(port, &answer);
            if !(300..400).contains(&answer.status) {
                assert!(
                    answer.status == 200 || answer.status == 404,
                    "{}",
                    answer.head
                );
                return path;
            }
            let to = answer.header("location").to_owned();
            match to.strip_prefix("http://") {
                Some(rest) => {
                    let (host, rest) = rest.split_once('/').unwrap();
                    port = host.rsplit_once(':').unwrap().1.parse().unwrap();
                    path = format!("/{rest}");
                }
                None => path = to,
            }
        }
        panic!("too many redirects");
    }

    fn sign_in(&mut self, console: u16) -> String {
        self.go(console, "/auth/sso/acme/start?next=/models")
    }

    fn call(&self, console: u16, method: &str, body: &str) -> (u16, Value) {
        let headers = format!(
            "content-type: application/json\r\n{}",
            self.cookie_line(console)
        );
        let path = format!("/mimir.v1.{method}");
        let answer = Client::plain(console).send("POST", &path, &headers, body);
        (answer.status, serde_json::from_slice(&answer.body).unwrap())
    }

    /// The account signed in, if any.
    fn who(&self, console: u16) -> Option<Value> {
        let (status, v) = self.call(console, "AuthService/WhoAmI", "{}");
        (status == 200).then(|| v["user"].clone())
    }
}

#[test]
fn sign_in_with_a_provider() {
    let Some(base) = base() else { return };
    let (db, data) = (Fresh::new(&base, "sso"), Folder::new("sso"));
    let web = Folder::new("ssoweb");
    std::fs::write(format!("{}/index.html", web.0), "<!doctype html>").unwrap();
    let at = port();
    let mut server = console(&db, &data, at, &["--web-dir", &web.0]);
    let next: Next = Arc::default();
    let as_ = |claims: Value| *next.lock().unwrap() = claims;
    let idp = provider(next.clone());

    let mut owner = Browser::default();
    let signed = Client::plain(at).sign_in();
    let (name, value) = signed.split(';').next().unwrap().split_once('=').unwrap();
    owner.cookies.insert((at, name.into()), value.into());
    let (status, acme) = owner.call(at, "TeamService/CreateTeam", r#"{"name":"Acme"}"#);
    assert_eq!(status, 200, "{acme}");
    let acme = acme["team"]["id"].as_str().unwrap().to_owned();

    let save = |who: &Browser, change: Value| {
        let mut p = json!({"id": "acme", "kind": "SIGN_IN_KIND_OIDC", "name": "Acme staff", "enabled": true,
            "issuer": idp, "clientId": "mimir test", "clientSecret": "s3cret",
            "rules": [{"domain": "acme.test", "teamId": acme, "role": "ROLE_EDITOR"}, {"group": "partners", "teamId": acme, "role": "ROLE_VIEWER"}]});
        for (k, v) in change.as_object().unwrap() {
            p[k] = v.clone();
        }
        who.call(
            at,
            "SignInService/SaveSignInProvider",
            &json!({"provider": p}).to_string(),
        )
    };
    // One whose settings can't be read says so, and one turned off isn't
    // asked.
    let gone = format!("{idp}/nothing-here");
    let (status, v) = save(&owner, json!({"issuer": gone}));
    assert_eq!(status, 400, "{v}");
    let says = format!(
        "Couldn't reach Acme staff at {gone} to read its settings. Check the issuer address."
    );
    assert_eq!(v["message"], says);
    server.wait_for("sign-in provider unreachable");
    assert_eq!(
        save(&owner, json!({"issuer": gone, "enabled": false})).0,
        200
    );
    assert_eq!(
        Browser::default().sign_in(at),
        "/sign-in?error=That+way+to+sign+in+isn%27t+on+any+more."
    );
    let (status, v) = save(&owner, json!({}));
    assert_eq!(status, 200, "{v}");
    assert_eq!(v["provider"]["rules"][0]["teamName"], "Acme");

    // Someone new from acme.test gets an editor account in Acme, and lands
    // where they were going.
    as_(json!({"sub": "u-1", "email": "Pat@acme.test", "email_verified": true, "name": "Pat"}));
    let mut pat = Browser {
        honest: true,
        ..Browser::default()
    };
    assert_eq!(pat.sign_in(at), "/models");
    let who = pat.who(at).unwrap();
    assert_eq!(
        (&who["email"], &who["name"], &who["teamId"]),
        (&json!("pat@acme.test"), &json!("Pat"), &json!(acme))
    );
    assert_eq!(who["access"]["role"], "ROLE_EDITOR");
    assert!(!pat.cookies.contains_key(&(at, "mimir_sso".into())));
    // The next time the same subject is the same account, even with a new
    // address; a browser signed in already comes back from another site.
    as_(json!({"sub": "u-1", "email": "pat.smith@elsewhere.test", "email_verified": true}));
    assert_eq!(pat.sign_in(at), "/models");
    assert_eq!(pat.who(at).unwrap()["id"], who["id"]);
    // A password nobody knows: the form stays shut.
    let form = r#"{"email":"pat@acme.test","password":"a long enough password"}"#;
    assert_eq!(pat.call(at, "AuthService/SignIn", form).0, 401);
    // By group, with the address from the userinfo endpoint and no name.
    as_(json!({"sub": "u-5", "groups": ["partners"]}));
    let mut lee = Browser::default();
    assert_eq!(lee.sign_in(at), "/models");
    let who = lee.who(at).unwrap();
    assert_eq!(
        (&who["email"], &who["name"]),
        (&json!("lee@acme.test"), &json!("lee"))
    );

    let refused = |claims: Value, why: &str| {
        as_(claims);
        let mut b = Browser::default();
        let landed = b.sign_in(at);
        let said = landed
            .strip_prefix("/sign-in?error=")
            .unwrap_or_else(|| panic!("landed on {landed}"));
        assert_eq!(gourl::query_unescape(said).unwrap(), why);
        assert!(b.who(at).is_none());
    };
    refused(
        json!({"sub": "u-2", "email": "sam@other.test", "email_verified": true}),
        "There's no account for sam@other.test on this server. Ask an admin to add you.",
    );
    refused(json!({"sub": "u-3", "email": "owner@example.com"}), "Acme staff didn't share an email address it has checked, so there's no telling which account is yours.");
    let again = "Couldn't sign you in with Acme staff. Try again; if it keeps happening, an owner should check its settings.";
    refused(json!({"sub": "u-1", "nonce": "another"}), again);
    refused(json!({"sub": "u-1", "aud": "another"}), again);
    refused(json!({"sub": "u-1", "exp": 1}), again);

    // An existing account is found by its checked address and tied to the
    // identity from then on, but its second step still counts.
    as_(json!({"sub": "u-4", "email": "owner@example.com", "email_verified": true}));
    let mut ob = Browser::default();
    assert_eq!(ob.sign_in(at), "/models");
    assert_eq!(ob.who(at).unwrap()["email"], "owner@example.com");
    let (status, start) = ob.call(
        at,
        "AuthService/StartTwoFactor",
        r#"{"password":"a long enough password"}"#,
    );
    assert_eq!(status, 200, "{start}");
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_secs();
    let step = i64::try_from(now / 30).unwrap();
    let code = mimir_server::totp::code(start["secret"].as_str().unwrap(), step).unwrap();
    let (status, v) = ob.call(
        at,
        "AuthService/EnableTwoFactor",
        &json!({"code": code}).to_string(),
    );
    assert_eq!(status, 200, "{v}");
    let owner = ob; // that ended the owner's other sessions
    let mut ob = Browser::default();
    assert_eq!(ob.sign_in(at), "/sign-in?next=%2Fmodels&step=code");
    assert!(ob.who(at).is_none());

    // A callback that didn't start here, or with someone else's state, is
    // turned away.
    let late = "/sign-in?error=That+sign-in+took+too+long+or+started+somewhere+else.+Try+again.";
    assert_eq!(
        Browser::default().go(at, "/auth/sso/acme/callback?code=x&state=y"),
        late
    );

    // Only owners change the providers, and one taken away is gone.
    assert_eq!(save(&pat, json!({})).0, 403);
    let (status, _) = owner.call(at, "SignInService/DeleteSignInProvider", r#"{"id":"acme"}"#);
    assert_eq!(status, 200);
    assert!(Browser::default()
        .sign_in(at)
        .starts_with("/sign-in?error="));

    let (_, log) = owner.call(
        at,
        "AuditService/ListAuditEvents",
        r#"{"pageSize":100,"allTeams":true}"#,
    );
    let log = log.to_string();
    for want in [
        "with Acme staff, 127.0.0.1, ",
        "user.signin_linked",
        "sign-in with Acme staff",
        "user.signin_failed",
        "editor, all models",
    ] {
        assert!(log.contains(want), "{want} in {log}");
    }
}

/// internal/sso's `TestGitHub`: the primary checked address, the numeric id
/// as subject, and organizations only when a rule asks for them.
#[test]
fn github() {
    let url = stand_in(|_| {
        Box::new(|asked| {
            if asked.path == "/login/oauth/access_token" {
                let ok =
                    asked.form["code"] == "the-code" && !asked.form["code_verifier"].is_empty();
                assert!(ok && asked.authorization == "Basic aWQ6c2VjcmV0");
                return (
                    200,
                    JSON.into(),
                    r#"{"access_token":"gho_x","token_type":"bearer"}"#.into(),
                );
            }
            assert_eq!(asked.authorization, "Bearer gho_x");
            let body = match asked.path.as_str() {
                "/user" => json!({"id": 42, "login": "octo"}),
                "/user/emails" => {
                    json!([{"email": "old@x.test", "verified": true}, {"email": "Octo@Acme.test", "primary": true, "verified": true}])
                }
                "/user/orgs" => json!([{"login": "acme"}]),
                other => panic!("asked for {other}"),
            };
            (200, JSON.into(), body.to_string())
        })
    });
    let mut p = Provider {
        id: "github".into(),
        kind: GITHUB,
        name: "GitHub".into(),
        client_id: "id".into(),
        client_secret: "secret".into(),
        ..Provider::default()
    };
    p.rules.push(Rule {
        group: "acme".into(),
        team_id: "t1".into(),
        role: 2,
        ..Rule::default()
    });
    kinetio::Runtime::new().unwrap().block_on(async move {
        let mut sso = Sso::new();
        (sso.github_web, sso.github_api) = (url.clone(), url);
        let back = "https://mimir.test/auth/sso/github/callback";
        let start = Start::new().unwrap();
        let to = sso.auth_url(&p, back, &start).await.unwrap();
        assert!(
            to.contains("scope=read%3Auser+user%3Aemail+read%3Aorg&state=")
                && to.contains("code_challenge="),
            "{to}"
        );
        let claims = sso.finish(&p, back, "the-code", &start).await.unwrap();
        assert_eq!(
            (claims.issuer.as_str(), claims.subject.as_str()),
            ("https://github.com", "42")
        );
        assert_eq!(
            (
                claims.email.as_str(),
                claims.email_verified,
                claims.name.as_str()
            ),
            ("Octo@Acme.test", true, "octo")
        );
        assert_eq!(claims.groups, ["acme"]);
        p.rules.clear();
        assert!(!sso
            .auth_url(&p, back, &start)
            .await
            .unwrap()
            .contains("org"));
        assert!(sso
            .finish(&p, back, "the-code", &start)
            .await
            .unwrap()
            .groups
            .is_empty());
    });
}
