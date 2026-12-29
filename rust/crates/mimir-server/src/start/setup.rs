// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! What first-run setup does for a console started with no database: it
//! takes the main database, an optional log database, the secret key, how
//! long history is kept and the first owner, applies them and writes the
//! configuration file. internal/setup/setup.go.
//!
//! Everything here waits on files, databases or the password's hash, so it
//! runs on a thread that may block.

use std::net::{IpAddr, TcpListener};
use std::path::Path;

use super::database::{self, Opened, Plan as OpenPlan, SCHEMA};
use crate::accounts::store::{self as accounts, NewEvent, UserWrite};
use crate::auth::{Access, OWNER};
use crate::config::{plain, split_host_port};
use crate::config_file::{self, File};
use crate::db::Database;
use crate::dburl;
use crate::secret::{self, SecretBox, KEY_SIZE};
use crate::settings::{self, Retention, KEY_RETENTION};
use crate::webhooks::store::DEFAULT_TEAM;

/// Where the secret key comes from.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum KeySource {
    /// There is none yet: setup makes or takes one and saves it in the data
    /// folder.
    None,
    /// `$MIMIR_SECRET_KEY` or `-secret-key-file`.
    Environment,
    /// The data folder's key file, already there.
    File,
}

/// The secret key as setup finds it before it runs.
#[derive(Clone)]
pub struct Key {
    pub source: KeySource,
    /// The key, unless there is none yet.
    pub value: Option<[u8; KEY_SIZE]>,
    /// Where a key that is made is saved, or where the one found is.
    pub file: String,
}

/// Looks for the key the way the server does at its start, without making
/// one: `env` is `$MIMIR_SECRET_KEY`, `file` `-secret-key-file`.
pub fn find_key(env: Option<&str>, file: Option<&str>, data: &str) -> Result<Key, String> {
    let file = file.filter(|f| !f.is_empty());
    let value = secret::load(env, file, data)?;
    let named = file.is_some() || env.is_some_and(|v| !v.trim().is_empty());
    let source = match value {
        _ if named => KeySource::Environment,
        Some(_) => KeySource::File,
        None => KeySource::None,
    };
    let file = match file {
        Some(f) => f.to_owned(),
        None if named => String::new(),
        None => config_file::join(data, secret::DEFAULT_FILE),
    };
    Ok(Key {
        source,
        value,
        file,
    })
}

/// The first owner to create.
#[derive(Clone)]
pub struct Owner {
    pub email: String,
    pub name: String,
    pub password_hash: String,
}

/// Everything setup applies.
#[derive(Clone)]
pub struct Plan {
    pub data: String,
    pub config_path: String,
    /// Needed; the log database may be empty. Either may be an `env:` or
    /// `file:` reference (see [`config_file::resolve`]).
    pub database_url: String,
    pub log_database_url: String,
    pub key: Key,
    /// The key to save when there is none yet: one the person gave, or
    /// `None` to make a new one.
    pub new_key: Option<[u8; KEY_SIZE]>,
    /// `None` keeps the defaults.
    pub retention: Option<Retention>,
    /// These go in the configuration file as they are; empty leaves them
    /// out.
    pub listen: String,
    pub trusted_proxies: String,
    /// Created when the database has no accounts yet.
    pub owner: Option<Owner>,
}

/// What [`apply`] did.
#[derive(Clone, Debug, Default)]
pub struct Applied {
    /// The file it wrote, with its URLs as given (not sealed).
    pub config: File,
    pub key_generated: bool,
    pub key_saved: bool,
    /// False when the database already had accounts.
    pub owner_created: bool,
    pub migration_steps: usize,
}

/// Why setup failed.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Failure {
    /// The database has secrets sealed with another key.
    WrongKey(String),
    /// A configuration file is there already.
    Exists(String),
    Other(String),
}

impl std::fmt::Display for Failure {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Failure::WrongKey(why) | Failure::Exists(why) | Failure::Other(why) => f.write_str(why),
        }
    }
}

impl From<String> for Failure {
    fn from(why: String) -> Failure {
        Failure::Other(why)
    }
}

impl From<database::Error> for Failure {
    fn from(e: database::Error) -> Failure {
        match e {
            database::Error::WrongKey(why) => Failure::WrongKey(why),
            database::Error::Other(why) => Failure::Other(why),
        }
    }
}

impl From<config_file::Error> for Failure {
    fn from(e: config_file::Error) -> Failure {
        match e {
            config_file::Error::Exists => Failure::Exists(e.to_string()),
            _ => Failure::Other(e.to_string()),
        }
    }
}

/// Checks `addr` is a host:port this machine can listen on, such as
/// `:8080` or `10.0.0.5:8080`, by listening on it for a moment.
pub fn check_listen(addr: &str) -> Result<(), String> {
    let (host, port) = match split_host_port(addr) {
        Some((host, port)) if !port.is_empty() => (host, port),
        _ => {
            return Err("The listen address must be a port, such as :8080, or an address and a port, such as 10.0.0.5:8080.".to_owned())
        }
    };
    if !host.is_empty() && host != "localhost" && host.parse::<IpAddr>().is_err() {
        return Err(format!(
            "The listen address must be an IP address of this machine, not {}.",
            crate::text::go_quote(host)
        ));
    }
    let cant = |why: String| format!("Can't listen on {addr}: listen tcp {addr}: {why}");
    let port: u16 = port
        .parse()
        .map_err(|_| cant(format!("address {port}: invalid port")))?;
    let host = if host.is_empty() { "0.0.0.0" } else { host };
    TcpListener::bind((host, port))
        .map(drop)
        .map_err(|e| cant(format!("bind: {}", plain(&e))))
}

/// Runs setup: brings the databases' schema up (refusing a key that
/// doesn't open secrets already sealed there), saves the retention and
/// creates the owner, saves the key and finally writes the configuration
/// file, last so a failure part way leaves setup open to try again. It
/// never replaces a key file or a configuration file already there.
pub fn apply(p: &Plan) -> Result<Applied, Failure> {
    // The URLs may be references, kept as they are in the file and
    // followed to connect.
    let url = config_file::resolve(None, &p.database_url, "database_url")?;
    dburl::check(&url, "database URL")?;
    let log_url = config_file::resolve(None, &p.log_database_url, "log_database_url")?;
    if !log_url.is_empty() {
        dburl::check(&log_url, "log database URL")?;
    }
    if Path::new(&p.config_path).exists() {
        return Err(config_file::Error::Exists.into());
    }
    // The data folder will hold the key and the file; keep it to the owner
    // when it is new.
    config_file::private_dir(Path::new(&p.data)).map_err(|e| plain(&e))?;
    let mut done = Applied::default();
    let key = match (p.key.value, p.new_key) {
        (Some(key), _) => key,
        (None, Some(key)) => key,
        (None, None) => {
            done.key_generated = true;
            secret::generate()?
        }
    };
    let secrets = SecretBox::new(&key);
    let Opened { steps, differs, .. } = database::open(&OpenPlan {
        database_url: &url,
        log_database_url: &log_url,
        data: &p.data,
        secrets: &secrets,
        schema: SCHEMA,
    })?;
    if !differs.is_empty() {
        return Err(Failure::Other(
            "store: the database's schema is another version's; start the server it belongs to once to bring it up to date".to_owned(),
        ));
    }
    done.migration_steps = steps;
    done.owner_created = record(p, &url, &log_url)?;

    // The key is saved before the file that depends on it, and only once
    // the database took it.
    if p.key.source == KeySource::None {
        secret::save(&p.key.file, &key)?;
        done.key_saved = true;
    }
    done.config = File {
        database_url: p.database_url.clone(),
        log_database_url: p.log_database_url.clone(),
        listen: p.listen.clone(),
        trusted_proxies: p.trusted_proxies.clone(),
        secret_key_file: match p.key.source {
            KeySource::Environment => p.key.file.clone(),
            _ => String::new(),
        },
    };
    let sealed = done.config.clone().seal(&secrets)?;
    config_file::write(&p.config_path, &sealed)?;
    Ok(done)
}

/// Saves the retention and creates the owner in an opened database;
/// whether it created one.
fn record(p: &Plan, url: &str, log_url: &str) -> Result<bool, Failure> {
    let log_url = if log_url.is_empty() { url } else { log_url };
    kinetio::block_on(async {
        let db = Database::new(Some(url.to_owned())).get().await?;
        if let Some(retention) = p.retention {
            settings::store::set(&db, None, KEY_RETENTION, &retention.to_json())
                .await
                .map_err(told)?;
        }
        let accounts = settings::store::count_users(&db).await.map_err(told)?;
        let Some(owner) = p.owner.as_ref().filter(|_| accounts == 0) else {
            return Ok(false);
        };
        let log = Database::new(Some(log_url.to_owned())).get().await?;
        create_owner(&db, owner).await.map_err(told)?;
        let event = NewEvent {
            team: DEFAULT_TEAM,
            actor: &owner.email,
            action: "server.setup",
            target: &owner.email,
            detail: "",
        };
        if accounts::audit(&log, event).await.is_err() {
            crate::log::error("audit server.setup failed", &[]);
        }
        Ok(true)
    })
}

/// The first owner, who may do everything.
pub async fn create_owner(
    db: &stormbreaker::driver::postgres::AsyncPgDb,
    owner: &Owner,
) -> Result<Box<crate::auth::User>, kakarot::Error> {
    let access = Access {
        role: OWNER,
        all_models: true,
        model_ids: Vec::new(),
    };
    let made = accounts::create_user(
        db,
        &owner.email,
        &owner.name,
        &owner.password_hash,
        &access,
        DEFAULT_TEAM,
    )
    .await?;
    match made {
        UserWrite::Done(user) => Ok(user),
        UserWrite::EmailTaken => Err(crate::auth::internal("first owner", "address taken")),
    }
}

fn told(e: kakarot::Error) -> Failure {
    Failure::Other(e.to_string())
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
mod tests {
    use super::*;

    /// internal/setup/setup_test.go, `TestCheckListen`.
    #[test]
    fn listen_addresses() {
        assert_eq!(check_listen("127.0.0.1:0"), Ok(()));
        for bad in ["8080", "", "127.0.0.1", "127.0.0.1:"] {
            assert!(
                check_listen(bad)
                    .unwrap_err()
                    .starts_with("The listen address must be a port"),
                "{bad}"
            );
        }
        assert_eq!(
            check_listen("example.com:80").unwrap_err(),
            "The listen address must be an IP address of this machine, not \"example.com\"."
        );
        let taken = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = taken.local_addr().unwrap().to_string();
        assert_eq!(
            check_listen(&addr).unwrap_err(),
            format!("Can't listen on {addr}: listen tcp {addr}: bind: address already in use")
        );
    }

    #[test]
    fn finds_the_key_without_making_one() {
        let dir = std::env::temp_dir().join(format!("mimir-key-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let data = dir.to_str().unwrap();
        let none = find_key(None, None, data).unwrap();
        assert_eq!(none.source, KeySource::None);
        assert!(none.value.is_none() && none.file.ends_with("/secret.key"));
        secret::save(&none.file, &[7; KEY_SIZE]).unwrap();
        let file = find_key(Some(" "), Some(""), data).unwrap();
        assert_eq!(file.source, KeySource::File);
        assert_eq!(file.value, Some([7; KEY_SIZE]));
        let named = find_key(None, Some(&none.file), data).unwrap();
        assert_eq!(named.source, KeySource::Environment);
        assert_eq!(named.file, none.file);
        let env = find_key(Some(&"01".repeat(KEY_SIZE)), None, data).unwrap();
        assert_eq!(env.source, KeySource::Environment);
        assert_eq!((env.value, env.file.as_str()), (Some([1; KEY_SIZE]), ""));
        assert!(find_key(Some("short"), None, data).is_err());
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
