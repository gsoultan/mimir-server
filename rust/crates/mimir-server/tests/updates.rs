// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! The update calls and `GetAbout` on a console that serves on its own:
//! internal/server's updates_test.go and about_test.go. And the start that
//! switches to a version an update kept.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod process;

use std::os::unix::fs::PermissionsExt;
use std::time::{Duration, Instant};

use process::http::{serve, set_up, Client};
use process::{base, command, port, Folder, Fresh};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};

/// A signed-in caller of the console on a port.
struct Caller {
    client: Client,
    headers: String,
}

impl Caller {
    fn owner(port: u16) -> Caller {
        let client = Client::plain(port);
        let cookie = client.sign_in();
        Caller::with(client, &cookie)
    }

    fn with(client: Client, cookie: &str) -> Caller {
        let cookie = cookie.split(';').next().unwrap();
        let headers = format!("cookie: {cookie}\r\ncontent-type: application/json\r\n");
        Caller { client, headers }
    }

    fn call(&self, method: &str, body: Value) -> (u16, Value) {
        let path = format!("/mimir.v1.{method}");
        let answer = self
            .client
            .send("POST", &path, &self.headers, &body.to_string());
        let body = serde_json::from_slice(&answer.body).unwrap_or_default();
        (answer.status, body)
    }

    /// Makes an account that may only look, and signs it in.
    fn viewer(&self) -> Caller {
        let password = "another long password";
        let (status, made) = self.call(
            "UserService/CreateUser",
            json!({
                "email": "viewer@example.com", "name": "Vee", "password": password,
                "access": {"role": "ROLE_VIEWER"},
            }),
        );
        assert_eq!(status, 200, "{made}");
        let client = Client::plain(self.client.port);
        let body = json!({"email": "viewer@example.com", "password": password}).to_string();
        let answer = client.call("AuthService/SignIn", &body);
        assert_eq!(answer.status, 200, "{}", answer.text());
        let cookie = answer.header("set-cookie").to_owned();
        Caller::with(client, &cookie)
    }
}

/// GitHub can't be reached from these tests.
const NOWHERE: [(&str, &str); 2] = [
    ("HTTPS_PROXY", "http://127.0.0.1:1"),
    ("https_proxy", "http://127.0.0.1:1"),
];

/// Go's `TestUpdates`, on a development build.
#[test]
fn the_update_calls() {
    let Some(base) = base() else { return };
    let (db, data) = (Fresh::new(&base, "updates"), Folder::new("updates"));
    set_up(&db, &data);
    let at = port();
    let server = serve(&data, at, &[], &NOWHERE);
    let owner = Caller::owner(at);
    let (status, got) = owner.call("SettingsService/GetUpdates", json!({}));
    assert_eq!(status, 200, "{got}");
    assert_eq!(
        got,
        json!({"updates": {
            "currentVersion": "dev", "state": "UPDATE_STATE_IDLE",
            "blocked": "UPDATE_BLOCK_DEV_BUILD",
        }})
    );
    // A failed check says so in its answer.
    let (status, got) = owner.call("SettingsService/CheckForUpdates", json!({}));
    assert_eq!(status, 200, "{got}");
    let failed = "Couldn't reach GitHub to look for a new version.";
    assert_eq!(got["updates"]["checkError"], failed);
    assert!(got["updates"]["checked"].is_string(), "{got}");
    let (status, got) = owner.call("SettingsService/InstallUpdate", json!({}));
    assert_eq!(status, 400, "{got}");
    assert_eq!(got["code"], "failed_precondition");
    assert_eq!(got["message"], failed);

    let (_, got) = owner.call("SettingsService/GetUpdates", json!({}));
    let last = got["updates"]["checked"].clone();
    let on = json!({"auto": true});
    let (status, got) = owner.call("SettingsService/UpdateAutoUpdates", on);
    assert_eq!(status, 200, "{got}");
    assert_eq!(got["updates"]["auto"], true);
    // Turning them on has the loop look at once, which fails again.
    let looked = || {
        let (_, got) = owner.call("SettingsService/GetUpdates", json!({}));
        got["updates"]["checked"] != last
    };
    let end = Instant::now() + Duration::from_secs(20);
    while !looked() {
        assert!(Instant::now() < end, "nobody looked for a new version");
        std::thread::sleep(Duration::from_millis(50));
    }

    let (_, about) = owner.call("SettingsService/GetAbout", json!({}));
    assert_eq!(about["version"], "dev");
    assert_eq!(about["schemaVersion"], 54);
    assert!(about["started"].is_string() && about["parts"].as_array().unwrap().len() > 3);

    let viewer = owner.viewer();
    for call in ["GetUpdates", "InstallUpdate"] {
        let (status, got) = viewer.call(&format!("SettingsService/{call}"), json!({}));
        assert_eq!((status, &got["code"]), (403, &json!("permission_denied")));
    }
    assert_eq!(viewer.call("SettingsService/GetAbout", json!({})).0, 200);
    server.terminate();
    assert!(server.end().0.success());

    // The setting is kept, and says nothing with updates turned off.
    let at = port();
    let server = serve(&data, at, &[], &NOWHERE);
    let owner = Caller::owner(at);
    let (_, got) = owner.call("SettingsService/GetUpdates", json!({}));
    assert_eq!(got["updates"]["auto"], true);
    drop(server);
    let at = port();
    let _server = serve(&data, at, &["-updates=false"], &NOWHERE);
    let owner = Caller::owner(at);
    let (_, got) = owner.call("SettingsService/GetUpdates", json!({}));
    assert_eq!(got["updates"]["blocked"], "UPDATE_BLOCK_TURNED_OFF");
    assert_eq!(got["updates"].get("auto"), None);
    let (status, got) = owner.call("SettingsService/CheckForUpdates", json!({}));
    assert_eq!(status, 400);
    assert_eq!(
        got["message"],
        "Updates are turned off on this server (-updates=false)."
    );
}

/// A start with a newer version kept in the data folder becomes that
/// version, with the same arguments, whatever they are.
#[test]
fn starts_the_version_an_update_kept() {
    let data = Folder::new("kept");
    let dir = format!("{}/updates", data.0);
    std::fs::create_dir_all(&dir).unwrap();
    let program = format!("{dir}/mimir-server-9.9.9");
    std::fs::write(&program, "#!/bin/sh\necho \"kept $@\"\n").unwrap();
    std::fs::set_permissions(&program, std::fs::Permissions::from_mode(0o755)).unwrap();
    let sum: String = Sha256::digest(std::fs::read(&program).unwrap())
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect();
    let manifest = json!({"version": "9.9.9", "file": "mimir-server-9.9.9", "sha256": sum, "tries": 0, "ok": false});
    std::fs::write(format!("{dir}/current.json"), manifest.to_string()).unwrap();

    let run = |args: &[&str], env: &[(&str, &str)]| {
        let out = command(args).envs(env.iter().copied()).output().unwrap();
        (
            out.status.success(),
            String::from_utf8(out.stdout).unwrap(),
            String::from_utf8(out.stderr).unwrap(),
        )
    };
    let at = format!("-data={}", data.0);
    let (ok, said, _) = run(&["backup", &at, "--new-flag"], &[]);
    assert!(ok);
    assert_eq!(said, format!("kept backup {at} --new-flag\n"));
    // Not when a new version is only being tried, nor when the data folder
    // is the Go server's this one stands in front of.
    for (args, env) in [
        (vec!["-help", at.as_str()], vec![("MIMIR_UPDATE_TEST", "1")]),
        (
            vec!["-upstream", "http://127.0.0.1:1", &at, "-help"],
            vec![],
        ),
    ] {
        let (ok, said, usage) = run(&args, &env);
        assert!(ok && said.is_empty(), "{said}");
        assert!(usage.starts_with("Usage of mimir-server:"), "{usage}");
    }
    // It never said it started, so it is set aside after three starts.
    assert!(run(&[&at], &[]).0 && run(&[&at], &[]).0);
    let (ok, said, why) = run(&["migrate", &at, "-nonsense"], &[]);
    assert!(!ok && said.is_empty());
    assert!(
        why.starts_with(
            "mimir-server: version 9.9.9 didn't start after 3 tries; running version dev instead\n"
        ),
        "{why}"
    );
    assert!(!std::path::Path::new(&program).exists());
}
