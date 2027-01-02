// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! The commands that work beside a console: `setup`, `backup`, `restore`
//! and `migrate`, run as a person runs them.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod common;
mod process;

use common::{model, tables, Crud, Model, PgDb};
use mimir_server::models::keep;
use mimir_server::secret::{self, SecretBox};
use mimir_server::settings::store as settings;
use mimir_server::workers::gpu;
use process::{base, command, Folder, Fresh};
use stormbreaker::driver::postgres::AsyncPgDb;

/// A command's exit, what it printed and what it logged.
fn run(args: &[&str], env: &[(&str, &str)]) -> (bool, String, String) {
    let out = command(args).envs(env.iter().copied()).output().unwrap();
    (
        out.status.success(),
        String::from_utf8(out.stdout).unwrap(),
        String::from_utf8(out.stderr).unwrap(),
    )
}

const PASSWORD: (&str, &str) = ("MIMIR_OWNER_PASSWORD", "a long enough password");

/// Sets a console up and returns its data folder.
fn set_up(db: &Fresh, log: Option<&Fresh>) -> Folder {
    let data = Folder::new("ops");
    let mut args = vec!["setup", "-data", &data.0, "-database-url", &db.url];
    args.extend(["-owner-email", "Owner@example.com", "-owner-name", "Owner"]);
    if let Some(log) = log {
        args.extend(["--log-database-url", &log.url]);
    }
    let (ok, _, said) = run(&args, &[PASSWORD]);
    assert!(ok, "{said}");
    assert!(said.contains("msg=\"setup: done\""), "{said}");
    assert!(
        said.contains("owner_created=true key_generated=true"),
        "{said}"
    );
    data
}

#[test]
fn setup_says_what_is_missing() {
    let Some(base) = base() else { return };
    let db = Fresh::new(&base, "missing");
    let data = Folder::new("missing");
    let fails = |args: &[&str], env: &[(&str, &str)], want: &str| {
        let all = [&["setup", "-data", &data.0], args].concat();
        let (ok, _, said) = run(&all, env);
        assert!(!ok);
        assert!(
            said.ends_with(&format!("mimir-server setup: {want}\n")),
            "{said}"
        );
    };
    let url = ["-database-url", db.url.as_str()];
    let owner = ["-owner-email", "o@example.com", "-owner-name", "O"];
    let with = |more: &[&'static str]| [&url[..], more].concat();
    fails(&[], &[], "pass -database-url or set $MIMIR_DATABASE_URL");
    fails(&with(&["extra"]), &[], "unexpected argument \"extra\"");
    fails(
        &with(&["-audit-days", "-1"]),
        &[],
        "keep audit events for 0 (forever) to 3650 days, and deliveries for 1 to 3650 days",
    );
    fails(
        &url,
        &[],
        "the database has no accounts yet: pass -owner-email and -owner-name for the first owner",
    );
    fails(
        &with(&owner),
        &[],
        "give the first owner's password in $MIMIR_OWNER_PASSWORD or with -owner-password-file",
    );
    fails(
        &with(&owner),
        &[("MIMIR_OWNER_PASSWORD", "short")],
        "invalid_argument: Passwords need at least 10 characters.",
    );
    fails(&["-database-url", "mysql://x"], &[], "The database URL must be a PostgreSQL URL, such as postgres://mimir:secret@localhost:5432/mimir.");
    assert!(std::fs::read_dir(&data.0).unwrap().next().is_none());
    let (ok, _, help) = run(
        &["setup", "-h"],
        &[("MIMIR_DATABASE_URL", "postgres://u:pw@h/d")],
    );
    assert!(
        ok && help.starts_with("Usage: mimir-server setup -database-url URL"),
        "{help}"
    );
    assert!(
        help.contains("  -audit-days int\n") && !help.contains("pw@h"),
        "{help}"
    );

    // Another server's key can be kept, from a file, with the password from
    // one too.
    let (key, password) = (format!("{}/key", data.0), format!("{}/password", data.0));
    std::fs::write(&key, format!("{}\n", "ab".repeat(32))).unwrap();
    std::fs::write(&password, "a password in a file\r\nand more").unwrap();
    let more = [
        "-import-key-file",
        key.as_str(),
        "-owner-password-file",
        &password,
    ];
    let args = [&["setup", "-data", &data.0][..], &url, &owner, &more].concat();
    let (ok, _, said) = run(&args, &[]);
    assert!(ok && said.contains("key_generated=false"), "{said}");
    let (ok, _, said) = run(&args, &[]);
    let config = format!(
        "{}/mimir.json is already there: this server is set up",
        data.0
    );
    assert!(!ok && said.contains(&config), "{said}");
}

/// The round trip of docs/deploy: a console backed up, and put back on
/// another machine that has only the key.
#[test]
fn backup_and_restore() {
    let Some(base) = base() else { return };
    let (db, log) = (Fresh::new(&base, "from"), Fresh::new(&base, "fromlog"));
    let data = set_up(&db, Some(&log));
    std::fs::write(format!("{}/models/a.mim", data.0), "weights").unwrap();
    let key = secret::load(None, None, &data.0).unwrap();
    let secrets = SecretBox::new(&key.unwrap());
    let rents = r#"{"enabled":true,"provider":"vast","worker_id":"w"}"#;
    tables::Setting {
        key: gpu::SETTING.to_owned(),
        value: settings::seal(Some(&secrets), gpu::SETTING, rents).unwrap(),
    }
    .insert(&PgDb::connect(&db.url).unwrap())
    .unwrap();
    let out = format!("{}/backups", data.0);
    let (ok, dir, said) = run(&["backup", "-data", &data.0, "-out", &out], &[]);
    assert!(ok, "{said}");
    for want in ["backup: main database", "backup: log database", "files=1"] {
        assert!(said.contains(want), "{want} in {said}");
    }
    assert!(!said.contains(":pg@"), "{said}");
    let dir = dir.trim_end().to_owned();
    assert!(dir.starts_with(&format!("{out}/mimir-20")), "{dir}");
    let manifest = std::fs::read_to_string(format!("{dir}/manifest.json")).unwrap();
    assert!(
        manifest.contains("\"schema_version\": 58") && manifest.contains("\"log_database\": true")
    );

    let to = Folder::new("to");
    let (main, audit) = (Fresh::new(&base, "to"), Fresh::new(&base, "tolog"));
    let restore = |more: &[&str], env: &[(&str, &str)]| {
        let args = [
            "restore",
            "-data",
            &to.0,
            "-from",
            &dir,
            "-database-url",
            &main.url,
        ];
        run(&[&args[..], more].concat(), env)
    };
    let into_log = ["-log-database-url", audit.url.as_str()];
    let (ok, _, said) = restore(&into_log, &[]);
    assert!(
        !ok && said.contains("no secret key: put the key the backup was made with in "),
        "{said}"
    );
    let wrong = "cd".repeat(32);
    let (ok, _, said) = restore(&into_log, &[("MIMIR_SECRET_KEY", &wrong)]);
    assert!(
        !ok && said.contains("the secret key is not the one the backup was made with"),
        "{said}"
    );
    std::fs::copy(
        format!("{}/secret.key", data.0),
        format!("{}/secret.key", to.0),
    )
    .unwrap();
    let (ok, _, said) = restore(&[], &[]);
    assert!(
        !ok && said
            .contains("the backup has a separate audit log database: pass -log-database-url"),
        "{said}"
    );
    let (ok, _, said) = restore(&into_log, &[]);
    assert!(ok, "{said}");
    assert!(
        said.contains("Restored the backup mimir-server dev made at 20"),
        "{said}"
    );
    let there = PgDb::connect(&main.url).unwrap();
    let users = tables::User::query().all(&there).unwrap();
    assert_eq!(users.len(), 1);
    assert_eq!(users[0].email, "owner@example.com");
    let events = PgDb::connect(&audit.url).unwrap();
    assert_eq!(
        mimir_store::schema::LogAuditEvent::query()
            .count(&events)
            .unwrap(),
        1
    );
    let model = format!("{}/models/a.mim", to.0);
    assert_eq!(std::fs::read_to_string(&model).unwrap(), "weights");
    // It leaves the machines that the other console rents alone.
    assert!(said.contains("It rents no GPUs now: "), "{said}");
    let setting = tables::Setting::query();
    let setting = setting.filter(tables::Setting::KEY.eq(gpu::SETTING.to_owned()));
    let value = setting.first(&there).unwrap().unwrap().value;
    let raw = settings::open(Some(&secrets), gpu::SETTING, value).unwrap();
    for want in [
        r#""enabled":false"#,
        r#""worker_id":"w""#,
        r#""copied":true"#,
    ] {
        assert!(raw.contains(want), "{want} in {raw}");
    }

    // Again only with -replace, which brings back what was there.
    let (ok, _, said) = restore(&into_log, &[]);
    assert!(
        !ok && said
            .contains("already has tables: restore into an empty database, or pass -replace"),
        "{said}"
    );
    tables::User::query().delete_all(&there).unwrap();
    std::fs::write(&model, "changed").unwrap();
    let (ok, _, said) = restore(&[&into_log[..], &["-replace"]].concat(), &[]);
    assert!(ok, "{said}");
    assert_eq!(tables::User::query().count(&there).unwrap(), 1);
    assert_eq!(std::fs::read_to_string(&model).unwrap(), "weights");

    // Without the files, and only the newest kept.
    std::thread::sleep(std::time::Duration::from_millis(1100));
    let args = [
        "backup",
        "-data",
        &data.0,
        "-out",
        &out,
        "-keep",
        "1",
        "-no-files",
    ];
    let (ok, second, said) = run(&args, &[]);
    assert!(
        ok && said.contains("backup: removed an old backup"),
        "{said}"
    );
    assert!(!std::path::Path::new(&dir).exists());
    assert!(!std::path::Path::new(&format!("{}/files.tar.gz", second.trim_end())).exists());
}

/// The database is read before the files, so a model whose version changes in
/// between is in a backup with a row older than its files. Put back, it answers
/// with the version its row names.
#[test]
fn a_restored_model_answers_with_the_version_its_row_names() {
    let Some(base) = base() else { return };
    let db = Fresh::new(&base, "versions");
    let data = set_up(&db, None);
    let there = PgDb::connect(&db.url).unwrap();
    let team = tables::Team::query().first(&there).unwrap().unwrap();
    let mut m = model(&team.id, "Switched", "", "first");
    let version = |number: i32, id: &str| tables::ModelVersion {
        piece: 0,
        shown: 0,
        id: id.to_owned(),
        create_time: m.create_time,
        model_id: m.id.clone(),
        number,
        source: 2,
        size_bytes: 6,
        sha256: m.sha256.clone(),
        input_shape: vec![],
        labels: vec![],
        features: vec![],
        columns: m.columns.clone(),
        job_id: String::new(),
        accuracy: 0.0,
        note: String::new(),
    };
    let versions = [version(1, "first"), version(2, "second")];
    m.insert(&there).unwrap();
    std::fs::create_dir_all(format!("{}/models/versions", data.0)).unwrap();
    for mut v in versions.clone() {
        v.insert(&there).unwrap();
        std::fs::write(format!("{}/models/versions/{}.mim", data.0, v.id), &v.id).unwrap();
    }
    let put_live = |v: &tables::ModelVersion| {
        kinetio::Runtime::new().unwrap().block_on(async {
            let db = AsyncPgDb::connect(&db.url).await.unwrap();
            keep::use_version(&db, &data.0, v).await.unwrap().unwrap()
        })
    };
    let backup = |name: &str| {
        let out = format!("{}/{name}", data.0);
        let (ok, dir, said) = run(&["backup", "-data", &data.0, "-out", &out], &[]);
        assert!(ok, "{said}");
        dir.trim_end().to_owned()
    };
    assert_eq!(put_live(&versions[0]).version_id, "first");
    let dir = backup("before");
    assert_eq!(put_live(&versions[1]).version_id, "second");
    // The files as they are once it has changed, beside the rows from before.
    let files = "files.tar.gz";
    std::fs::rename(
        format!("{}/{files}", backup("after")),
        format!("{dir}/{files}"),
    )
    .unwrap();

    let (to, into) = (Folder::new("to"), Fresh::new(&base, "to"));
    let key = "secret.key";
    std::fs::copy(format!("{}/{key}", data.0), format!("{}/{key}", to.0)).unwrap();
    let args = [
        "restore",
        "-data",
        &to.0,
        "-from",
        &dir,
        "-database-url",
        &into.url,
    ];
    let (ok, _, said) = run(&args, &[]);
    assert!(ok, "{said}");
    let restored = PgDb::connect(&into.url).unwrap();
    let m = tables::MlModel::query().first(&restored).unwrap().unwrap();
    assert_eq!(m.version_id, "first");
    let runtime = kinetio::Runtime::new().unwrap();
    let weights = runtime.block_on(keep::live_weights(&to.0, &m));
    assert_eq!(std::fs::read_to_string(weights).unwrap(), "first");
    let own = format!("{}/models/{}.mim", to.0, m.id);
    assert_eq!(std::fs::read_to_string(own).unwrap(), "second");
}

#[test]
fn backup_says_what_is_missing() {
    let data = Folder::new("none");
    let fails = |args: &[&str], want: String| {
        let (ok, _, said) = run(args, &[("PATH", "/nowhere")]);
        assert!(!ok && said.ends_with(&format!("{want}\n")), "{said}");
    };
    fails(
        &["backup"],
        "mimir-server backup: pass -out, the folder to make the backup in".into(),
    );
    fails(
        &["backup", "-out", &data.0, "-keep", "-1"],
        "mimir-server backup: -keep can't be negative".into(),
    );
    fails(&["backup", "-out", &data.0, "-data", &data.0], format!("mimir-server backup: no configuration at {}/mimir.json: pass -data, -config or -database-url as the console is started with", data.0));
    fails(
        &["restore", "-from", &data.0],
        format!(
            "mimir-server restore: backup: {} has no manifest.json; it isn't a whole backup",
            data.0
        ),
    );
    let url = "postgres://mimir:s3cr3t@127.0.0.1:1/x";
    let args = [
        "backup",
        "-out",
        &data.0,
        "-data",
        &data.0,
        "-database-url",
        url,
    ];
    fails(&args, "mimir-server backup: store: pg_dump is not installed on this server; back up the database with pg_dump --format=custom".into());
    // Nothing half made stays behind.
    assert!(std::fs::read_dir(&data.0).unwrap().next().is_none());
    let (ok, _, said) = run(&args, &[]);
    assert!(
        !ok && said.contains("mimir-server backup: store: pg_dump: exit status 1: "),
        "{said}"
    );
    assert!(!said.contains("s3cr3t"), "{said}");
}

#[test]
fn migrate_checks_and_brings_up() {
    let Some(base) = base() else { return };
    let db = Fresh::new(&base, "migrate");
    let data = Folder::new("migrate");
    let args = ["migrate", "-data", &data.0, "-database-url", &db.url];
    let check = [&args[..], &["-check"]].concat();
    let (ok, plan, said) = run(&check, &[]);
    assert!(ok, "{said}");
    assert!(
        plan.starts_with("-- main database (postgres://")
            && plan.contains("CREATE TABLE \"users\""),
        "{plan}"
    );
    let (ok, _, said) = run(&args, &[]);
    assert!(!ok && said.contains("no secret key: put it in "), "{said}");
    let key = "ab".repeat(32);
    // An update brought this version, which has yet to serve for a minute.
    let updates = format!("{}/updates", data.0);
    std::fs::create_dir_all(&updates).unwrap();
    let kept = format!("{updates}/current.json");
    let brought = serde_json::json!({
        "version": mimir_server::VERSION, "file": "mimir-server-new", "sha256": "",
        "from": "0.7.1", "tries": 1, "ok": false,
    });
    std::fs::write(&kept, brought.to_string()).unwrap();
    std::fs::write(format!("{updates}/mimir-server-new"), "").unwrap();
    let (ok, _, said) = run(&args, &[("MIMIR_SECRET_KEY", &key)]);
    assert!(ok && said.contains("migrate: done"), "{said}");
    // The version before can't start with what is in the database now.
    let now: serde_json::Value = serde_json::from_slice(&std::fs::read(&kept).unwrap()).unwrap();
    assert_eq!((&now["ok"], &now["tries"]), (&true.into(), &1.into()));
    let (ok, plan, _) = run(&check, &[]);
    assert!(ok && plan.trim_end().ends_with(": up to date"), "{plan}");
}
