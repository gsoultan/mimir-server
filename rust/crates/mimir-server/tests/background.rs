// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! What the server does on its own: sending webhooks, alerts and trimming
//! history, each run here against stand-ins and a database built by the Go
//! migrations.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod common;
mod stub;

use std::collections::HashMap;
use std::io::{BufRead, BufReader, Write};
use std::net::TcpListener;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Instant;

use common::*;
use mimir_server::alerts::{send_email, Notifier};
use mimir_server::background::{janitor, Kick, Stop};
use mimir_server::outbound::http::{self, Request, Settings as Reaching};
use mimir_server::outbound::Reach;
use mimir_server::settings::{store as kept, Email, Telegram, KEY_TELEGRAM};
use mimir_server::webhooks::dispatch::{sign, Dispatcher, MAX_ATTEMPTS};
use mimir_server::webhooks::store::{self as hooks, NewWebhook, DELIVERED, FAILED, PENDING};
use stub::{serve, Got, Say};

const TEAM: &str = hooks::DEFAULT_TEAM;

/// Runs `work` on a core with the test database, unless there is none.
fn with_db<F: std::future::Future<Output = ()>>(work: impl FnOnce(Database) -> F) {
    let url = url_of_test();
    if url.is_empty() {
        return;
    }
    let _one = serial();
    kinetio::Runtime::new()
        .unwrap()
        .block_on(work(Database::new(Some(url))));
}

fn secrets() -> Option<SecretBox> {
    Some(SecretBox::new(&KEY))
}

fn dispatcher(db: &Database, notifier: Option<Notifier>, kick: Kick) -> Dispatcher {
    Dispatcher::new(db.clone(), secrets(), true, 0, notifier, kick)
}

/// Clears what other tests queued, and makes a webhook for `url`.
async fn hook(db: &Database, name: &str, url: &str) -> hooks::Webhook {
    let pg = db.get().await.unwrap();
    let new = NewWebhook {
        name,
        url,
        events: &[],
        team: TEAM,
    };
    hooks::create(&pg, &SecretBox::new(&KEY), new, "s3cret")
        .await
        .unwrap()
}

async fn clear(db: &Database) {
    let pg = db.get().await.unwrap();
    for w in hooks::list(&pg, TEAM).await.unwrap() {
        hooks::delete(&pg, &w.id).await.unwrap();
    }
}

async fn queue(db: &Database, webhook: &str, event: &str, payload: &str) -> hooks::Delivery {
    let pg = db.get().await.unwrap();
    hooks::enqueue_for(&pg, webhook, event, "test", payload)
        .await
        .unwrap()
}

/// Pulls a delivery's next try forward to now.
async fn hurry(db: &Database, id: &str) {
    use stormbreaker::prelude::*;
    let pg = db.get().await.unwrap();
    tables::Delivery::query()
        .filter(tables::Delivery::ID.eq(id.to_owned()))
        .update_async(
            &pg,
            vec![
                tables::Delivery::NEXT_ATTEMPT.set(Some(Utc::now() - chrono::Duration::seconds(1)))
            ],
        )
        .await
        .unwrap();
}

#[test]
fn a_webhook_is_sent_signed_and_tried_again() {
    with_db(|db| async move {
        clear(&db).await;
        let got: Arc<Mutex<Vec<Got>>> = Arc::default();
        let seen = got.clone();
        let addr = serve(move |r| {
            let mut all = seen.lock().unwrap();
            all.push(r);
            if all.len() == 1 {
                Say::status("500 Internal Server Error", "not now")
            } else {
                Say::ok("")
            }
        });
        let w = hook(&db, "t", &format!("http://{addr}/hook?x=1")).await;
        let payload = r#"{"id":"evt1","type":"test","data":{"hello":"world"}}"#;
        let d = queue(&db, &w.id, "evt1", payload).await;
        let sender = dispatcher(&db, None, Kick::default());
        let stop = Stop::new();
        sender.tick(&stop).await;
        let pg = db.get().await.unwrap();
        let first = hooks::get_delivery(&pg, &d.id).await.unwrap().unwrap();
        assert_eq!(
            (first.status, first.attempts, first.response_code),
            (PENDING, 1, 500)
        );
        assert_eq!(first.error, "the endpoint answered 500");
        assert!(first.next_attempt.unwrap() > Utc::now() + chrono::Duration::seconds(5));
        // Not due yet, so nothing goes out.
        sender.tick(&stop).await;
        assert_eq!(got.lock().unwrap().len(), 1);
        hurry(&db, &d.id).await;
        sender.tick(&stop).await;
        let last = hooks::get_delivery(&pg, &d.id).await.unwrap().unwrap();
        assert_eq!(
            (last.status, last.attempts, last.response_code),
            (DELIVERED, 2, 200)
        );
        assert_eq!((last.error.as_str(), last.next_attempt), ("", None));
        let sent = got.lock().unwrap().pop().unwrap();
        assert_eq!(
            (sent.method.as_str(), sent.path.as_str()),
            ("POST", "/hook?x=1")
        );
        assert_eq!(sent.body, payload.as_bytes());
        for (name, value) in [
            ("content-type", "application/json"),
            ("user-agent", "mimir-server"),
            ("mimir-event", "test"),
            ("mimir-event-id", "evt1"),
            ("mimir-delivery-id", d.id.as_str()),
        ] {
            assert_eq!(sent.headers[name], value, "{name}");
        }
        let signature = &sent.headers["mimir-signature"];
        let at: i64 = signature[2..].split(',').next().unwrap().parse().unwrap();
        let at = DateTime::from_timestamp(at, 0).unwrap();
        assert_eq!(*signature, sign("s3cret", at, payload));
        assert!((Utc::now() - at).num_seconds().abs() < 60);
        clear(&db).await;
    });
}

#[test]
fn a_webhook_that_never_answers_fails_for_good_and_says_so() {
    with_db(|db| async move {
        clear(&db).await;
        let told: Arc<Mutex<Vec<String>>> = Arc::default();
        let heard = told.clone();
        let bot = serve(move |r| {
            assert_eq!(r.path, "/bot1:abc/sendMessage");
            heard
                .lock()
                .unwrap()
                .push(String::from_utf8(r.body).unwrap());
            Say::ok(r#"{"ok":true}"#)
        });
        let pg = db.get().await.unwrap();
        let chat = Telegram {
            enabled: true,
            bot_token: "1:abc".into(),
            chat_id: "-100".into(),
        };
        kept::set(&pg, secrets().as_ref(), KEY_TELEGRAM, &chat.to_json())
            .await
            .unwrap();
        let notifier = Notifier::new(db.clone(), secrets()).telegram_at(&format!("http://{bot}"));
        let w = hook(&db, "dead", "http://127.0.0.1:1/x").await;
        let d = queue(&db, &w.id, "evt2", "{}").await;
        let sender = dispatcher(&db, Some(notifier), Kick::default());
        for _ in 0..MAX_ATTEMPTS {
            hurry(&db, &d.id).await;
            sender.tick(&Stop::new()).await;
        }
        let last = hooks::get_delivery(&pg, &d.id).await.unwrap().unwrap();
        assert_eq!((last.status, last.attempts), (FAILED, 10));
        assert_eq!(last.error, "couldn't connect: connection refused");
        let told = told.lock().unwrap().clone();
        assert_eq!(
            told,
            [
                r#"{"chat_id":"-100","text":"Webhook dead is failing\n\nmimir gave up sending a test event to http://127.0.0.1:1/x after 10 tries.\nLast error: couldn't connect: connection refused\n\nCheck the endpoint, then use Send again under Connect your apps."}"#
            ]
        );
        kept::set(&pg, secrets().as_ref(), KEY_TELEGRAM, "")
            .await
            .unwrap();
        clear(&db).await;
    });
}

/// A slow endpoint holds up only its own webhook's deliveries, and stopping
/// leaves what it was sent waiting.
#[test]
fn a_slow_webhook_holds_up_only_itself() {
    with_db(|db| async move {
        clear(&db).await;
        let slow_calls = Arc::new(AtomicUsize::new(0));
        let calls = slow_calls.clone();
        let slow = serve(move |_| {
            calls.fetch_add(1, Ordering::SeqCst);
            std::thread::sleep(Duration::from_secs(20));
            Say::ok("")
        });
        let (tx, fast_got) = mpsc::channel();
        let tx = Mutex::new(tx);
        let fast = serve(move |r| {
            let id = r.headers["mimir-event-id"].clone();
            tx.lock().unwrap().send(id).unwrap();
            Say::ok("")
        });
        let slow = hook(&db, "slow", &format!("http://{slow}/")).await;
        let fast = hook(&db, "fast", &format!("http://{fast}/")).await;
        let held = queue(&db, &slow.id, "slow1", "{}").await;
        queue(&db, &fast.id, "fast1", "{}").await;
        let kick = Kick::default();
        let stop = Stop::new();
        let sender = dispatcher(&db, None, kick.clone());
        let running = kinetio::spawn(sender.run(stop.clone(), Duration::from_secs(3600)));
        let next = |wanted: &'static str| {
            let got = &fast_got;
            async move {
                let began = Instant::now();
                loop {
                    if let Ok(id) = got.try_recv() {
                        return assert_eq!(id, wanted);
                    }
                    assert!(began.elapsed() < Duration::from_secs(5), "{wanted} waited");
                    kinetio::time::sleep(Duration::from_millis(5)).await;
                }
            }
        };
        next("fast1").await;
        queue(&db, &fast.id, "fast2", "{}").await;
        // As a call on another core queues it.
        std::thread::spawn(move || kick.kick()).join().unwrap();
        next("fast2").await;
        assert_eq!(slow_calls.load(Ordering::SeqCst), 1);
        let began = Instant::now();
        stop.stop();
        running.await.unwrap();
        assert!(began.elapsed() < Duration::from_secs(2));
        let pg = db.get().await.unwrap();
        let left = hooks::get_delivery(&pg, &held.id).await.unwrap().unwrap();
        assert_eq!((left.status, left.attempts), (PENDING, 0));
        clear(&db).await;
    });
}

#[test]
fn each_webhook_gets_its_events_in_order() {
    with_db(|db| async move {
        clear(&db).await;
        let got: Arc<Mutex<HashMap<String, Vec<String>>>> = Arc::default();
        let busy = Arc::new((AtomicUsize::new(0), AtomicUsize::new(0)));
        let (seen, load) = (got.clone(), busy.clone());
        let addr = serve(move |r| {
            let n = load.0.fetch_add(1, Ordering::SeqCst) + 1;
            load.1.fetch_max(n, Ordering::SeqCst);
            std::thread::sleep(Duration::from_millis(20));
            let id = r.headers["mimir-event-id"].clone();
            seen.lock().unwrap().entry(r.path).or_default().push(id);
            load.0.fetch_sub(1, Ordering::SeqCst);
            Say::ok("")
        });
        let want: Vec<String> = (0..5).map(|i| i.to_string()).collect();
        for path in ["/a", "/b", "/c"] {
            let w = hook(&db, path, &format!("http://{addr}{path}")).await;
            for id in &want {
                queue(&db, &w.id, id, "{}").await;
            }
        }
        dispatcher(&db, None, Kick::default())
            .tick(&Stop::new())
            .await;
        for path in ["/a", "/b", "/c"] {
            assert_eq!(got.lock().unwrap()[path], want, "{path}");
        }
        let peak = busy.1.load(Ordering::SeqCst);
        assert!((2..=3).contains(&peak), "{peak} at once");
        clear(&db).await;
    });
}

#[test]
fn the_janitor_trims_by_the_retention() {
    with_db(|db| async move {
        let pg = PgDb::connect(&url_of_test()).unwrap();
        let old = Utc::now() - chrono::Duration::days(45);
        let mut hook = tables::Webhook {
            id: id(),
            name: "old".into(),
            url: "https://example.com".into(),
            secret: "s".into(),
            events: vec![],
            enabled: false,
            create_time: old,
            team_id: Some(TEAM.into()),
        };
        hook.insert(&pg).unwrap();
        let add = |status: i32, at: DateTime<Utc>| {
            let mut d = tables::Delivery {
                id: id(),
                webhook_id: hook.id.clone(),
                event_id: "e".into(),
                event_type: "test".into(),
                payload: "{}".into(),
                status,
                attempts: 1,
                response_code: 200,
                error: String::new(),
                create_time: at,
                last_attempt: None,
                next_attempt: None,
            };
            d.insert(&pg).unwrap();
            d.id
        };
        let gone = add(DELIVERED, old);
        let waiting = add(PENDING, old);
        let fresh = add(DELIVERED, Utc::now());
        let rows = janitor::tidy(&db, &db).await.unwrap();
        assert!(rows >= 1);
        let db = db.get().await.unwrap();
        let there = |id: String| {
            let db = db.clone();
            async move { hooks::get_delivery(&db, &id).await.unwrap().is_some() }
        };
        assert!(!there(gone).await);
        assert!(there(waiting).await);
        assert!(there(fresh).await);
        let note = kept::get(&db, None, janitor::KEY_TRIM).await.unwrap();
        let note: serde_json::Value = serde_json::from_str(&note).unwrap();
        assert_eq!(note["rows"], rows);
        assert!(note["time"].as_str().unwrap().ends_with('Z'));
        hooks::delete(&db, &hook.id).await.unwrap();
    });
}

/// A mail server that notes what it is told.
fn mail_server(offers: &'static str) -> (std::net::SocketAddr, Arc<Mutex<Vec<String>>>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    let said: Arc<Mutex<Vec<String>>> = Arc::default();
    let heard = said.clone();
    std::thread::spawn(move || {
        let (conn, _) = listener.accept().unwrap();
        let mut to = &conn;
        let mut say = |s: &str| to.write_all(format!("{s}\r\n").as_bytes()).unwrap();
        say("220 mail.example.com ESMTP");
        let mut data = false;
        for line in BufReader::new(&conn).lines() {
            let line = line.unwrap();
            heard.lock().unwrap().push(line.clone());
            match line.split(' ').next().unwrap() {
                "." if data => {
                    data = false;
                    say("250 queued");
                }
                _ if data => {}
                "EHLO" => say(offers),
                "AUTH" => say("235 welcome"),
                "RCPT" if line.contains("nobody@") => say("550 5.1.1 No such user"),
                "MAIL" | "RCPT" => say("250 OK"),
                "DATA" => {
                    data = true;
                    say("354 go on");
                }
                "QUIT" => return say("221 bye"),
                _ => say("500 what?"),
            }
        }
    });
    (addr, said)
}

fn email(addr: std::net::SocketAddr, to: &str) -> Email {
    Email {
        enabled: true,
        host: addr.ip().to_string(),
        port: i64::from(addr.port()),
        username: "me".into(),
        password: "pw".into(),
        from: "mimir@example.com".into(),
        to: Some(vec!["a@example.com".into(), to.into()]),
    }
}

#[test]
fn an_email_goes_out_as_go_sends_it() {
    let (addr, said) = mail_server("250-hello\r\n250-8BITMIME\r\n250 AUTH LOGIN PLAIN");
    kinetio::Runtime::new().unwrap().block_on(async {
        send_email(&email(addr, "b@example.com"), "Two\nlines", "Hi\n.dot")
            .await
            .unwrap();
        let (addr, _) = mail_server("250 AUTH PLAIN");
        // Offers follow the greeting's first line, so this one has none.
        assert_eq!(
            send_email(&email(addr, "b@example.com"), "s", "b").await,
            Err("smtp: server doesn't support AUTH".into())
        );
        let (addr, _) = mail_server("250-hello\r\n250 AUTH PLAIN");
        assert_eq!(
            send_email(&email(addr, "nobody@example.com"), "s", "b").await,
            Err("550 5.1.1 No such user".into())
        );
        let nowhere = Email::default();
        assert_eq!(
            send_email(&nowhere, "s", "b").await,
            Err("email alerts need a server, a from address and at least one to address".into())
        );
    });
    let mut said = said.lock().unwrap().clone();
    let date = said.remove(9);
    assert!(date.starts_with("Date: ") && date.len() == 37, "{date}");
    assert_eq!(
        said,
        [
            "EHLO localhost",
            "AUTH PLAIN AG1lAHB3",
            "MAIL FROM:<mimir@example.com> BODY=8BITMIME",
            "RCPT TO:<a@example.com>",
            "RCPT TO:<b@example.com>",
            "DATA",
            "From: mimir@example.com",
            "To: a@example.com, b@example.com",
            "Subject: Two lines",
            "MIME-Version: 1.0",
            "Content-Type: text/plain; charset=utf-8",
            "",
            "Hi",
            "..dot",
            ".",
            "QUIT",
        ]
    );
}

/// A server with the test certificate that answers one line over TLS, after
/// `first` in the clear.
fn tls_server(first: &'static [(&'static str, &'static str)]) -> std::net::SocketAddr {
    use kinetio_http_tls::{Connection, ServerConfig};
    use std::io::Read;
    let config = ServerConfig::from_pem(
        include_str!("../testdata/tls/cert.pem"),
        include_str!("../testdata/tls/key.pem"),
    )
    .unwrap();
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    std::thread::spawn(move || {
        for mut conn in listener.incoming().flatten() {
            for (say, _) in first {
                conn.write_all(say.as_bytes()).unwrap();
                let mut line = [0; 512];
                let _ = conn.read(&mut line).unwrap();
            }
            if !first.is_empty() {
                conn.write_all(b"220 go\r\n").unwrap();
            }
            let mut tls = Connection::server(&config).unwrap();
            let mut buf = [0; 4096];
            while let Ok(n @ 1..) = conn.read(&mut buf) {
                if tls.read_tls(&buf[..n]).is_err() {
                    break;
                }
                let said = String::from_utf8(std::mem::take(tls.plaintext())).unwrap();
                if said.starts_with("GET") {
                    tls.write(b"HTTP/1.1 200 OK\r\ncontent-length: 6\r\n\r\nsealed");
                } else if said.starts_with("EHLO") {
                    tls.write(b"250-hello\r\n250 AUTH PLAIN\r\n");
                } else if said.starts_with("AUTH") {
                    tls.write(b"535 no\r\n");
                }
                if conn.write_all(tls.outgoing()).is_err() {
                    break;
                }
                tls.outgoing().clear();
            }
        }
    });
    addr
}

#[test]
fn tls_is_checked_and_spoken() {
    use kinetio_http_tls::ClientConfig;
    use mimir_server::alerts::smtp;
    let trust = ClientConfig::with_roots_pem(include_str!("../testdata/tls/cert.pem")).unwrap();
    kinetio::Runtime::new().unwrap().block_on(async {
        let addr = tls_server(&[]);
        let get = |trust: Option<ClientConfig>, host: &str| {
            let mut how = Reaching::new(Reach::Anywhere, Duration::from_secs(5));
            how.trust = trust;
            let url = format!("https://{host}:{}/", addr.port());
            async move {
                let req = Request {
                    method: "GET",
                    url: &url,
                    headers: &[],
                    body: b"",
                };
                http::Client::new(how).send(req, 100).await
            }
        };
        let answer = get(Some(trust.clone()), "127.0.0.1").await.unwrap();
        assert_eq!(answer.body, b"sealed");
        let other = ClientConfig::with_roots_pem(OTHER_ROOT).unwrap();
        assert_eq!(
            get(Some(other), "127.0.0.1").await.unwrap_err().to_string(),
            "tls: failed to verify certificate: x509: certificate signed by unknown authority"
        );
        let mail = |addr: std::net::SocketAddr| smtp::Mail {
            host: "127.0.0.1",
            port: addr.port(),
            login: Some(smtp::Login {
                user: "me",
                password: "pw",
            }),
            from: "a@b.c",
            to: &[],
            message: "",
        };
        // The password goes only after the handshake, so the answer to it
        // came over TLS.
        let addr = tls_server(&[("220 hi\r\n", "EHLO"), ("250-x\r\n250 STARTTLS\r\n", "")]);
        assert_eq!(
            smtp::send(&mail(addr), Some(trust)).await,
            Err("535 no".into())
        );
    });
}

/// A root that signed nothing here.
const OTHER_ROOT: &str = include_str!("../testdata/tls/other.pem");

#[test]
fn requests_out_keep_to_their_bounds() {
    let addr = serve(|r| match r.path.as_str() {
        "/big" => Say::ok(vec![b'x'; 100_000]),
        "/slow" => {
            std::thread::sleep(Duration::from_secs(3));
            Say::ok("late")
        }
        "/round" => Say::status("302 Found", "").header("location", "/big"),
        "/loop" => Say::status("302 Found", "").header("location", "/loop"),
        "/away" => Say::status("302 Found", "gone").header("location", "http://127.0.0.2:1/"),
        _ => Say::status("404 Not Here", ""),
    });
    kinetio::Runtime::new().unwrap().block_on(async move {
        let mut how = Reaching::new(Reach::Anywhere, Duration::from_millis(500));
        how.redirects = 5;
        let client = http::Client::new(how);
        let get = |path: &str, max: usize| {
            let (client, url) = (client.clone(), format!("http://{addr}{path}"));
            async move {
                let req = Request {
                    method: "GET",
                    url: &url,
                    headers: &[],
                    body: b"",
                };
                client.send(req, max).await
            }
        };
        let whole = get("/big", 1 << 20).await.unwrap();
        assert_eq!((whole.body.len(), whole.more), (100_000, false));
        let cut = get("/big", 1000).await.unwrap();
        assert_eq!((cut.body.len(), cut.more), (1000, true));
        assert_eq!(get("/round", 1 << 20).await.unwrap().body.len(), 100_000);
        assert_eq!(
            get("/loop", 10).await.unwrap_err().to_string(),
            "too many redirects"
        );
        let away = get("/away", 10).await.unwrap();
        assert_eq!((away.status, away.body.as_slice()), (302, &b"gone"[..]));
        assert_eq!(get("/x", 10).await.unwrap().status_line, "404 Not Here");
        let began = Instant::now();
        let late = get("/slow", 10).await.unwrap_err();
        assert!(began.elapsed() < Duration::from_secs(2));
        assert_eq!(
            late.to_string(),
            "context deadline exceeded (Client.Timeout exceeded while awaiting headers)"
        );
    });
}
