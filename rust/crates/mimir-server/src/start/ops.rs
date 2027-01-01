// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! The ways to run mimir-server other than serving: `setup`, `backup`,
//! `restore` and `migrate`.

use std::io::BufRead;
use std::path::Path;
use std::process::ExitCode;

use chrono::{SecondsFormat, Utc};
use mimir_store::{schema, Setting};
use stormbreaker::prelude::*;

use super::database::{self, Plan as OpenPlan};
use super::setup::{self, find_key, KeySource, Owner, Plan};
use crate::backup::{self, files, pgtools, Manifest};
use crate::config::{plain, PROGRAM};
use crate::config_file::{self, join, File};
use crate::dburl::{self, redact};
use crate::flags::{Error as FlagError, Flags};
use crate::secret::{self, SecretBox, KEY_SIZE};
use crate::settings::{store as settings, Retention, DEFAULT_RETENTION};
use crate::workers::gpu;
use crate::{accounts, log, stop, text};

/// Holds the first owner's password, for `setup`.
pub const PASSWORD_ENV: &str = "MIMIR_OWNER_PASSWORD";

type Result<T> = std::result::Result<T, String>;

/// Runs the command `args` starts with; `None` when they are for serving.
pub fn run(args: &[String]) -> Option<ExitCode> {
    let (name, rest) = args.split_first()?;
    let command: fn(&[String]) -> Result<()> = match name.as_str() {
        "setup" => run_setup,
        "backup" => run_backup,
        "restore" => run_restore,
        "migrate" => run_migrate,
        _ => return None,
    };
    log::use_text();
    let result = stop::interrupts()
        .map_err(|e| plain(&e))
        .and_then(|()| command(rest));
    Some(match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(why) => {
            eprintln!("{PROGRAM} {name}: {why}");
            ExitCode::FAILURE
        }
    })
}

fn env(name: &str) -> String {
    std::env::var(name).unwrap_or_default()
}

/// Reads a command's flags; false when `-h` was asked for and answered.
fn parse(flags: &mut Flags, args: &[String], usage: &str) -> Result<bool> {
    match flags.parse(args.iter().cloned()) {
        Ok(()) => {}
        Err(FlagError::Help) => {
            eprint!("{usage}{}", flags.defaults());
            return Ok(false);
        }
        Err(e) => {
            eprint!("{e}\n{usage}{}", flags.defaults());
            return Err(e.to_string());
        }
    }
    match flags.rest().first() {
        Some(extra) => Err(format!("unexpected argument {}", text::go_quote(extra))),
        None => Ok(true),
    }
}

/// The flags backup, restore and migrate share: where the console's
/// configuration, databases and key are, given as the console is started.
fn ops_flags() -> Flags {
    let mut f = Flags::new();
    f.string(
        "data",
        "./data",
        "the data folder, as the console is started with",
    );
    f.string(
        "config",
        env(config_file::ENV),
        "the configuration file ($MIMIR_CONFIG); default <data>/mimir.json",
    );
    f.secret(
        "database-url",
        env("MIMIR_DATABASE_URL"),
        "the main database, when it isn't the configuration file's ($MIMIR_DATABASE_URL)",
    );
    f.secret(
        "log-database-url",
        env("MIMIR_LOG_DATABASE_URL"),
        "the audit log database, when it isn't the configuration file's ($MIMIR_LOG_DATABASE_URL)",
    );
    f.string("secret-key-file", env(secret::FILE_ENV), "the secret key file, when it isn't the data folder's ($MIMIR_SECRET_KEY_FILE); $MIMIR_SECRET_KEY comes first");
    f
}

/// What the console would start with.
struct Target {
    data: String,
    file: File,
    config_path: String,
    /// `None` when there is no key yet.
    key: Option<[u8; KEY_SIZE]>,
    /// Where the key is kept; empty when it comes from the environment.
    key_file: String,
}

/// Go's `cmp.Or` for two texts.
fn or(a: String, b: String) -> String {
    if a.is_empty() {
        b
    } else {
        a
    }
}

impl Target {
    /// Finds the databases and key the way the console does at start: flags
    /// and the environment first, then the configuration file. Unlike the
    /// console it never makes a key.
    fn find(flags: &Flags) -> Result<Target> {
        let data = flags.text("data").to_owned();
        let config_path = config_file::path(Some(flags.text("config")), &data);
        let mut file = File {
            database_url: flags.text("database-url").to_owned(),
            log_database_url: flags.text("log-database-url").to_owned(),
            secret_key_file: flags.text("secret-key-file").to_owned(),
            ..File::default()
        };
        if file.database_url.is_empty() {
            let kept = config_file::read(&config_path).map_err(|e| match e {
                config_file::Error::Missing => format!("no configuration at {config_path}: pass -data, -config or -database-url as the console is started with"),
                e => e.to_string(),
            })?;
            file.database_url = kept.database_url;
            file.log_database_url = or(file.log_database_url, kept.log_database_url);
            file.secret_key_file = or(file.secret_key_file, kept.secret_key_file);
        }
        let key = find_key(Some(&env(secret::ENV)), Some(&file.secret_key_file), &data)?;
        let secrets = key.value.as_ref().map(SecretBox::new);
        Ok(Target {
            data,
            file: file.open(secrets.as_ref())?,
            config_path,
            key: key.value,
            key_file: key.file,
        })
    }

    /// Whether the audit log has a database of its own.
    fn separate_log(&self) -> bool {
        !self.file.log_database_url.is_empty()
            && self.file.log_database_url != self.file.database_url
    }
}

const BACKUP: &str = "Usage: mimir-server backup -out FOLDER [flags]

Backs up the console's databases (with pg_dump, which must be on PATH) and its data folder into a new folder in FOLDER, named for the time, and prints its path. The secret key is left out: keep it apart from the backups. It can run while the console does.
";

/// `mimir-server backup`: the main database, the log database when it has
/// its own, and the data folder, into a new folder.
fn run_backup(args: &[String]) -> Result<()> {
    let mut f = ops_flags();
    f.string("out", "", "the folder to make the backup in");
    f.int(
        "keep",
        0,
        "then remove all but this many of the newest backups in -out; 0 keeps them all",
    );
    f.bool(
        "no-files",
        false,
        "leave the data folder out (back it up some other way)",
    );
    if !parse(&mut f, args, BACKUP)? {
        return Ok(());
    }
    let out = f.text("out");
    if out.is_empty() {
        return Err("pass -out, the folder to make the backup in".to_owned());
    }
    let keep = usize::try_from(f.number("keep")).map_err(|_| "-keep can't be negative")?;
    let target = Target::find(&f)?;
    let manifest = Manifest {
        created: Utc::now(),
        version: crate::VERSION.to_owned(),
        schema: schema::SCHEMA_VERSION.into(),
        key_id: target.key.as_ref().map(secret::key_id).unwrap_or_default(),
        log_database: target.separate_log(),
        files: !f.on("no-files"),
    };
    if target.key.is_none() {
        log::warn("no secret key found; the backup is made without its id, so a restore can't check the key", &[]);
    }
    let dir = backup::new_dir(out, manifest.created)?;
    if let Err(why) = fill(&dir, &manifest, &target, out) {
        // A folder without everything would look like a backup.
        let _ = std::fs::remove_dir_all(&dir);
        return Err(why);
    }
    let (removed, result) = backup::prune(out, keep);
    for path in removed {
        log::info("backup: removed an old backup", &[("path", path.into())]);
    }
    result?;
    println!("{dir}");
    Ok(())
}

/// Writes a backup into its new folder, the manifest last.
fn fill(dir: &str, manifest: &Manifest, target: &Target, out: &str) -> Result<()> {
    // The databases first, then the files: a model file written after the
    // dump is harmless, as each version has one of its own and the row says
    // which answers. One missing from the archive is not.
    let url = &target.file.database_url;
    pgtools::dump(url, &join(dir, backup::MAIN_DUMP), stop::interrupted)
        .map_err(|e| e.to_string())?;
    log::info("backup: main database", &[("database", redact(url).into())]);
    if manifest.log_database {
        let url = &target.file.log_database_url;
        pgtools::dump(url, &join(dir, backup::LOG_DUMP), stop::interrupted)
            .map_err(|e| format!("log database: {e}"))?;
        log::info("backup: log database", &[("database", redact(url).into())]);
    }
    if manifest.files {
        // Never the key, the configuration (it belongs to this machine) or
        // the backups themselves, should -out be in the data folder.
        let key = join(&target.data, secret::DEFAULT_FILE);
        let skip = [&key, &target.key_file, &target.config_path, out];
        let n = files::archive(&target.data, &join(dir, backup::FILES), &skip)?;
        log::info(
            "backup: data folder",
            &[("data", (&target.data).into()), ("files", n.into())],
        );
    }
    manifest.write(dir)
}

const RESTORE: &str = "Usage: mimir-server restore -from BACKUP [flags]

Puts a backup from `mimir-server backup` back (with pg_restore, which must be on PATH) into the databases and data folder the console is configured with. Stop the console first. The databases must be empty unless -replace is given, and the secret key must be the one the backup was made with. The next start brings the schema up to date.
";

/// A database a backup goes back into.
struct Into<'a> {
    name: &'static str,
    url: &'a str,
    /// The dump in the backup.
    dump: String,
    log: bool,
}

/// `mimir-server restore`: a backup put back into the databases and data
/// folder the console is configured with.
fn run_restore(args: &[String]) -> Result<()> {
    let mut f = ops_flags();
    f.string(
        "from",
        "",
        "the backup folder, as `mimir-server backup` printed it",
    );
    f.bool("replace", false, "restore over what the databases and data folder hold, for a backup of this version; to roll back from a newer one, restore into empty databases");
    f.bool("no-files", false, "leave the data folder as it is");
    if !parse(&mut f, args, RESTORE)? {
        return Ok(());
    }
    let from = f.text("from");
    if from.is_empty() {
        return Err("pass -from, the backup folder".to_owned());
    }
    let replace = f.on("replace");
    let manifest = Manifest::read(from)?;
    let latest = i64::from(schema::SCHEMA_VERSION);
    if manifest.schema > latest {
        let (version, theirs) = (&manifest.version, manifest.schema);
        return Err(format!("the backup was made by mimir-server {version}, whose database is newer than this version knows (schema {theirs}, this one {latest}); restore it with {version} or later"));
    }
    let target = Target::find(&f)?;
    same_key(&manifest, &target)?;
    let into = databases(&manifest, &target, from)?;
    for db in &into {
        may_restore(db, replace)?;
    }
    for db in &into {
        pgtools::restore(db.url, &db.dump, replace, stop::interrupted).map_err(|e| {
            let hint = if replace { "\n(nothing was changed; if it holds a newer version's tables, drop and recreate it empty and restore into it without -replace)" } else { "" };
            format!("{}: {e}{hint}", db.name)
        })?;
        log::info(
            &format!("restore: {}", db.name),
            &[("database", redact(db.url).into())],
        );
    }
    let rented = rent_nothing(&target).unwrap_or_else(|e| {
        log::warn("restore: renting GPUs", &[("error", e.into())]);
        false
    });
    if manifest.files && !f.on("no-files") {
        let n = files::extract(&join(from, backup::FILES), &target.data, replace)
            .map_err(|e| format!("the databases are restored, but the data folder isn't: {e}"))?;
        log::info(
            "restore: data folder",
            &[("data", (&target.data).into()), ("files", n.into())],
        );
    }
    if replace {
        for db in &into {
            nothing_newer(db)?;
        }
    }
    eprintln!(
        "Restored the backup mimir-server {} made at {}. Start the console; it brings the schema up to date.",
        manifest.version,
        manifest.created.to_rfc3339_opts(SecondsFormat::Secs, true),
    );
    if rented {
        eprintln!("It rents no GPUs now: a machine may still be working for the console the backup is of, and would be taken from it. Once that console is gone, turn renting on again under Settings → Workers.");
    }
    Ok(())
}

/// Turns renting GPUs off in the main database that was restored, and says
/// whether it was on.
fn rent_nothing(target: &Target) -> Result<bool> {
    let secrets = target.key.as_ref().map(SecretBox::new);
    let said = |e: kakarot::Error| e.message;
    let db = database::connect(&target.file.database_url)?;
    let turn_off = || {
        let row = Setting::query().filter(Setting::KEY.eq(gpu::SETTING.to_owned()));
        let row = row.first(&db).map_err(|e| e.to_string())?;
        let Some(mut row) = row.filter(|row| !row.value.is_empty()) else {
            return Ok(false);
        };
        let raw = settings::open(secrets.as_ref(), gpu::SETTING, row.value).map_err(said)?;
        let (raw, rented) = gpu::copied(&raw).map_err(|e| e.to_string())?;
        row.value = settings::seal(secrets.as_ref(), gpu::SETTING, &raw).map_err(said)?;
        row.update(&db).map_err(|e| e.to_string())?;
        Ok(rented)
    };
    let rented = turn_off();
    db.close();
    rented
}

/// Refuses a key other than the one the backup was made with.
fn same_key(manifest: &Manifest, target: &Target) -> Result<()> {
    if manifest.key_id.is_empty() {
        return Ok(());
    }
    match &target.key {
        None => Err(format!("no secret key: put the key the backup was made with in {}, or set ${} or -secret-key-file; without it the secrets in the backup can't be read", join(&target.data, secret::DEFAULT_FILE), secret::ENV)),
        Some(key) if secret::key_id(key) != manifest.key_id => Err("the secret key is not the one the backup was made with, so the secrets in it couldn't be read; use that key".to_owned()),
        Some(_) => Ok(()),
    }
}

/// The databases the backup goes into.
fn databases<'a>(manifest: &Manifest, target: &'a Target, from: &str) -> Result<Vec<Into<'a>>> {
    let mut into = vec![Into {
        name: "main database",
        url: &target.file.database_url,
        dump: join(from, backup::MAIN_DUMP),
        log: false,
    }];
    match (manifest.log_database, target.separate_log()) {
        (true, false) => return Err("the backup has a separate audit log database: pass -log-database-url (or set it in the configuration) for an empty database to restore it into".to_owned()),
        (true, true) => into.push(Into {
            name: "log database",
            url: &target.file.log_database_url,
            dump: join(from, backup::LOG_DUMP),
            log: true,
        }),
        (false, true) => log::warn("the backup has no separate log database; its audit log is restored into the main one", &[]),
        (false, false) => {}
    }
    Ok(into)
}

/// The checks before the first write: the dump is there, and the database
/// is empty unless it may be replaced.
fn may_restore(db: &Into<'_>, replace: bool) -> Result<()> {
    std::fs::metadata(&db.dump)
        .map_err(|e| format!("the backup's {}: stat {}: {}", db.name, db.dump, plain(&e)))?;
    if replace {
        return Ok(());
    }
    let empty = with_database(db.url, "read the schema", schema::is_empty)
        .map_err(|e| format!("{}: {e}", db.name))?;
    if !empty {
        return Err(format!("the {} ({}) already has tables: restore into an empty database, or pass -replace to drop and replace what it holds", db.name, redact(db.url)));
    }
    Ok(())
}

/// Restoring over a newer version's database leaves what only it had,
/// which this version would refuse to drop at start.
fn nothing_newer(db: &Into<'_>) -> Result<()> {
    let refused = steps(db)?.into_iter().find_map(|s| s.refused);
    match refused {
        Some(why) => Err(format!("the {} still holds what this version doesn't know ({why}), most likely from a newer version, and the console won't start on it: drop and recreate the database empty (dropdb, createdb), then restore into it", db.name)),
        None => Ok(()),
    }
}

fn steps(db: &Into<'_>) -> Result<Vec<schema::Step>> {
    with_database(db.url, "plan the upgrade", |c| schema::steps(c, db.log))
        .map_err(|e| format!("{}: {e}", db.name))
}

/// Asks the database at `url` something.
fn with_database<T>(
    url: &str,
    what: &str,
    ask: impl FnOnce(&stormbreaker::driver::postgres::PgDb) -> stormbreaker::Result<T>,
) -> Result<T> {
    let db = database::connect(url)?;
    let answer = ask(&db);
    db.close();
    answer.map_err(|e| format!("store: {what}: {e}"))
}

const MIGRATE: &str = "Usage: mimir-server migrate [-check] [flags]

Brings the databases up to this version's schema, as the console does when it starts. With -check it only prints the changes it would make, and fails when the console would refuse one because it could lose data.
";

/// `mimir-server migrate`: bring the databases up to this version's schema
/// without starting, or with -check only say what that would change.
fn run_migrate(args: &[String]) -> Result<()> {
    let mut f = ops_flags();
    f.bool("check", false, "print the changes without making them");
    if !parse(&mut f, args, MIGRATE)? {
        return Ok(());
    }
    let target = Target::find(&f)?;
    if f.on("check") {
        return check(&target);
    }
    let Some(key) = &target.key else {
        return Err(format!(
            "no secret key: put it in {}, or set ${} or -secret-key-file",
            join(&target.data, secret::DEFAULT_FILE),
            secret::ENV
        ));
    };
    let opened = database::open(&OpenPlan {
        database_url: &target.file.database_url,
        log_database_url: &target.file.log_database_url,
        data: &target.data,
        secrets: &SecretBox::new(key),
    })
    .map_err(|e| e.to_string())?;
    log::info(
        "migrate: done",
        &[
            ("migration_steps", opened.steps.into()),
            ("secrets_encrypted", opened.sealed.into()),
        ],
    );
    Ok(())
}

/// Prints what an upgrade would change.
fn check(target: &Target) -> Result<()> {
    let mut all = vec![Into {
        name: "main database",
        url: &target.file.database_url,
        dump: String::new(),
        log: false,
    }];
    if target.separate_log() {
        all.push(Into {
            name: "log database",
            url: &target.file.log_database_url,
            dump: String::new(),
            log: true,
        });
    }
    let mut refused = 0;
    for db in &all {
        let steps = steps(db)?;
        let name = format!("-- {} ({})", db.name, redact(db.url));
        if steps.is_empty() {
            println!("{name}: up to date");
            continue;
        }
        println!("{name}: {} change(s)", steps.len());
        for step in steps {
            if let Some(why) = step.refused {
                refused += 1;
                println!("-- REFUSED, could lose data: {why}");
            }
            println!("{}", step.sql.trim());
        }
    }
    if refused > 0 {
        return Err(format!("the console would refuse {refused} change(s) that could lose data and not start; is this database from a newer version?"));
    }
    Ok(())
}

const SETUP: &str = "Usage: mimir-server setup -database-url URL -owner-email EMAIL -owner-name NAME [flags]

Writes the configuration file and makes the first owner, as the setup screen does. The owner's password comes from $MIMIR_OWNER_PASSWORD or -owner-password-file (- for standard input), never a flag.
";

fn setup_flags() -> Flags {
    let mut f = Flags::new();
    f.string(
        "data",
        "./data",
        "the data folder, as the server is started with",
    );
    f.string(
        "config",
        env(config_file::ENV),
        "the configuration file to write ($MIMIR_CONFIG); default <data>/mimir.json",
    );
    f.secret("database-url", env("MIMIR_DATABASE_URL"), "the PostgreSQL database for the server's records ($MIMIR_DATABASE_URL); env:NAME or file:PATH keeps it out of the file");
    f.secret("log-database-url", env("MIMIR_LOG_DATABASE_URL"), "a second PostgreSQL database for the audit log ($MIMIR_LOG_DATABASE_URL); empty keeps it in the main one");
    f.string("secret-key-file", env(secret::FILE_ENV), "the server's secret key file, when it isn't the data folder's ($MIMIR_SECRET_KEY_FILE); $MIMIR_SECRET_KEY comes first");
    f.string("import-key-file", "", "with no key yet, a file holding the key to keep (such as one backed up with the database) instead of making a new one");
    f.int(
        "audit-days",
        DEFAULT_RETENTION.audit_days,
        "days to keep audit events; 0 keeps them forever",
    );
    f.int(
        "delivery-days",
        DEFAULT_RETENTION.delivery_days,
        "days to keep webhook delivery history",
    );
    f.string(
        "owner-email",
        "",
        "the first owner's email; not needed when the database already has accounts",
    );
    f.string("owner-name", "", "the first owner's name");
    f.string("owner-password-file", "", "a file holding the first owner's password, or - to read it from standard input ($MIMIR_OWNER_PASSWORD comes first)");
    f
}

/// `mimir-server setup`: first-run setup without the web screen, for
/// installs scripted or done over SSH.
fn run_setup(args: &[String]) -> Result<()> {
    let mut f = setup_flags();
    if !parse(&mut f, args, SETUP)? {
        return Ok(());
    }
    let database_url = f.text("database-url");
    if database_url.is_empty() {
        return Err("pass -database-url or set $MIMIR_DATABASE_URL".to_owned());
    }
    let data = f.text("data");
    let config_path = config_file::path(Some(f.text("config")), data);
    if Path::new(&config_path).exists() {
        return Err(format!(
            "{config_path} is already there: this server is set up"
        ));
    }
    let key = find_key(
        Some(&env(secret::ENV)),
        Some(f.text("secret-key-file")),
        data,
    )?;
    let new_key = imported(f.text("import-key-file"), key.source)?;
    let retention =
        Retention::check(f.number("audit-days"), f.number("delivery-days")).map_err(|_| {
            "keep audit events for 0 (forever) to 3650 days, and deliveries for 1 to 3650 days"
        })?;

    let url = config_file::resolve(None, database_url, "database_url")?;
    dburl::check(&url, "database URL")?;
    let scrubbed = |why: String| dburl::scrub(&why, &url);
    let found = database::check(&url).map_err(scrubbed)?;
    log::info(
        "database answers",
        &[
            ("database", redact(&url).into()),
            ("version", found.version.into()),
            ("has_accounts", found.has_accounts.into()),
        ],
    );
    let owner = if found.has_accounts {
        None
    } else {
        Some(owner(&f)?)
    };
    let done = setup::apply(&Plan {
        data: data.to_owned(),
        config_path: config_path.clone(),
        database_url: database_url.to_owned(),
        log_database_url: f.text("log-database-url").to_owned(),
        key: key.clone(),
        new_key,
        retention: Some(retention),
        listen: String::new(),
        trusted_proxies: String::new(),
        owner,
    })
    .map_err(|e| scrubbed(e.to_string()))?;
    log::info(
        "setup: done",
        &[
            ("config", config_path.into()),
            ("owner_created", done.owner_created.into()),
            ("key_generated", done.key_generated.into()),
            ("migration_steps", done.migration_steps.into()),
        ],
    );
    if done.key_saved {
        log::warn(
            "secret key: saved; back it up with the database, which cannot be read without it",
            &[("path", key.file.into())],
        );
    }
    eprintln!("Set up. Start the server with -data {data} and sign in.");
    Ok(())
}

/// The key in the file to import, if one was named.
fn imported(file: &str, source: KeySource) -> Result<Option<[u8; KEY_SIZE]>> {
    if file.is_empty() {
        return Ok(None);
    }
    if source != KeySource::None {
        return Err(
            "-import-key-file: the server already has a key; leave the flag out".to_owned(),
        );
    }
    let text = std::fs::read_to_string(file).map_err(|e| format!("open {file}: {}", plain(&e)))?;
    match secret::parse_key(&text) {
        Some(key) => Ok(Some(key)),
        None => Err(format!("-import-key-file: {}", secret::bad_key())),
    }
}

/// The first owner, from the flags.
fn owner(f: &Flags) -> Result<Owner> {
    let (email, name) = (f.text("owner-email"), f.text("owner-name"));
    if email.is_empty() || name.is_empty() {
        return Err("the database has no accounts yet: pass -owner-email and -owner-name for the first owner".to_owned());
    }
    let password = read_password(f.text("owner-password-file"))?;
    let (password_hash, email, name) =
        kinetio::block_on(accounts::service::new_owner(email, name, password))
            .map_err(|e| format!("invalid_argument: {}", e.message))?;
    Ok(Owner {
        email,
        name,
        password_hash,
    })
}

/// The owner's password from the environment, or a file, or standard input
/// for "-". Only its first line counts.
fn read_password(file: &str) -> Result<String> {
    let given = env(PASSWORD_ENV);
    if !given.is_empty() {
        return Ok(given);
    }
    let mut line = String::new();
    let read = match file {
        "" => return Err(
            "give the first owner's password in $MIMIR_OWNER_PASSWORD or with -owner-password-file"
                .to_owned(),
        ),
        "-" => std::io::stdin().lock().read_line(&mut line),
        _ => std::fs::File::open(file)
            .map_err(|e| format!("open {file}: {}", plain(&e)))
            .map(std::io::BufReader::new)?
            .read_line(&mut line),
    };
    read.map_err(|e| plain(&e))?;
    Ok(line.trim_end_matches(['\r', '\n']).to_owned())
}
