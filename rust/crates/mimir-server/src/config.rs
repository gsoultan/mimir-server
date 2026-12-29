// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! Settings, from flags first and environment variables second. What first-run setup wrote in the
//! configuration file comes after both; see [`crate::config_file`] and
//! [`Config::take_file`].

use std::fmt;
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::sync::OnceLock;
use std::time::Duration;

use crate::config_file::{self, File};
use crate::flags::{self, Flags};
use crate::{log, memguard, signing};

/// The program's name in its messages.
pub const PROGRAM: &str = "mimir-server";

// Defaults of what other parts of the server do.
const PREDICT_TIMEOUT: Duration = Duration::from_secs(60);
const PREDICT_BATCH: i64 = 32;
const WORKER_IDLE_TIMEOUT: Duration = Duration::from_secs(45);
const MODEL_CACHE_MB: i64 = 4 << 10;
const MAX_UPLOADS: i64 = 4;

/// The server's settings.
#[derive(Debug, Clone, PartialEq)]
pub struct Config {
    /// Where to listen, as a socket address (`:8080` becomes `[::]:8080`).
    pub addr: String,
    /// Where to listen as it was written, such as `:8080`.
    pub listen: String,
    /// Whether `-addr` or `$MIMIR_ADDR` said where to listen, so that the
    /// configuration file doesn't.
    pub addr_fixed: bool,
    /// The database for the server's records, if one is set.
    pub database_url: Option<String>,
    /// A second database for the audit log, if it is kept apart from the
    /// main one.
    pub log_database_url: Option<String>,
    /// The configuration file, when it isn't the data folder's.
    pub config_file: Option<String>,
    /// Where the built web app is.
    pub web_dir: String,
    /// The reverse proxies whose forwarding headers are believed, unparsed.
    pub trusted_proxies: String,
    /// The data folder.
    pub data: String,
    /// The file holding the key stored secrets are sealed with, if set.
    pub secret_key_file: Option<String>,
    /// Whether webhooks may point at local and private addresses.
    pub allow_private_webhooks: bool,
    /// "standalone", "console" or "worker".
    pub role: String,
    /// How many uploads are read at once.
    pub max_uploads: usize,
    /// The certificate and key TLS is served with, both or neither.
    pub tls_cert: String,
    pub tls_key: String,
    /// Whether TLS is served with a certificate made in the data folder.
    pub tls_auto: bool,
    /// Whether workers on other machines may connect without encryption.
    pub allow_plain_workers: bool,
    /// The largest model file an upload may be, in MB.
    pub max_model_mb: i64,
    /// The token `/metrics` asks for; "" serves it to anyone.
    pub metrics_token: String,
    /// The longest one prediction may take.
    pub predict_timeout: Duration,
    /// "auto", "on" or "off".
    pub helper_models: String,
    /// The most predictions to one model run together, at least 1.
    pub predict_batch: i64,
    /// How long a runner holds predictions for more to join them.
    pub predict_batch_wait: Duration,
    /// How long a worker may go silent before its link is dropped.
    pub worker_idle_timeout: Duration,
    /// How many MB of models to keep loaded; 0 for no limit.
    pub model_cache_mb: i64,
    /// How many training jobs run at once; 0 to work it out.
    pub training_jobs: i64,
    /// Whether a standalone server trains here until a setting says
    /// otherwise.
    pub train_here: bool,
    /// How many webhooks are sent to at once; 0 for the default.
    pub webhook_workers: i64,
    /// The memory budget in bytes: 0 finds one, -1 is off.
    pub memory_limit: i64,
    /// Whether admins may check for and install new versions.
    pub updates: bool,
    /// Asks for bfloat16 matrix products, which this version lacks.
    pub bf16: bool,
    /// The public keys whose signed models are trusted.
    pub trusted_model_keys: Vec<signing::PublicKey>,
    /// Whether only models signed by one of them may be uploaded.
    pub require_signed_models: bool,
    /// What a worker is started with.
    pub worker: Worker,
}

/// The settings of the worker role.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Worker {
    /// The console to join.
    pub server: String,
    pub token: String,
    /// A name for the logs.
    pub name: String,
    /// The work it takes: "" or "all", "serve" or "train".
    pub tasks: String,
    /// How many tasks run at once; 0 for the CPU count.
    pub capacity: i64,
    /// How many GPUs one training run uses; 0 for every one.
    pub gpus: i64,
    /// Whether an `http://` console on another machine is allowed.
    pub insecure: bool,
    /// Stop once nothing has run for this long; zero keeps running.
    pub exit_when_idle: Duration,
}

/// Why the settings could not be read.
#[derive(Debug, PartialEq, Eq)]
pub enum Error {
    /// `-help` was asked for; holds the help.
    Help(String),
    /// The flags make no sense; holds why, and the help.
    Usage(String, String),
    /// A value the server can't start with, with the exit code Go gives.
    Bad(String, u8),
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Error::Help(_) => f.write_str("flag: help requested"),
            Error::Usage(why, _) | Error::Bad(why, _) => f.write_str(why),
        }
    }
}

impl Error {
    /// Says it on standard error, and gives the exit code.
    pub fn report(&self) -> u8 {
        match self {
            Error::Help(help) => {
                eprint!("{help}");
                0
            }
            Error::Usage(why, help) => {
                eprint!("{why}\n{help}");
                2
            }
            Error::Bad(why, code) => {
                eprintln!("{PROGRAM}: {why}");
                *code
            }
        }
    }
}

fn bad(why: impl Into<String>) -> Error {
    Error::Bad(why.into(), 1)
}

impl Config {
    /// Reads the flags in `args`, falling back on the environment.
    pub fn from_env_and_args(args: impl IntoIterator<Item = String>) -> Result<Config, Error> {
        Config::parse(args, |name| std::env::var(name).ok())
    }

    fn parse(
        args: impl IntoIterator<Item = String>,
        env: impl Fn(&str) -> Option<String>,
    ) -> Result<Config, Error> {
        let env = Env::new(env);
        let mut flags = declare(&env);
        let help = |flags: &Flags| format!("Usage of {PROGRAM}:\n{}", flags.defaults());
        match flags.parse(args) {
            Ok(()) => {}
            Err(flags::Error::Help) => return Err(Error::Help(help(&flags))),
            Err(err) => return Err(Error::Usage(err.to_string(), help(&flags))),
        }
        if let Some(why) = env.bad.take() {
            return Err(bad(why));
        }
        Config::read(&flags, !env.text("MIMIR_ADDR").is_empty())
    }

    fn read(f: &Flags, addr_in_env: bool) -> Result<Config, Error> {
        let require_signed_models = f.on("require-signed-models");
        let trusted_model_keys = model_keys(f.text("trusted-model-keys"))?;
        if require_signed_models && trusted_model_keys.is_empty() {
            return Err(bad("-require-signed-models: requiring signed models needs at least one trusted model key"));
        }
        if f.number("training-jobs") < 0 || f.number("webhook-workers") < 0 {
            return Err(bad("-training-jobs and -webhook-workers can't be negative"));
        }
        let memory_limit = memguard::parse(f.text("memory-limit"))
            .map_err(|e| bad(format!("-memory-limit: {e}")))?;
        if f.number("predict-batch") < 1 {
            return Err(Error::Bad(
                "-predict-batch must be at least 1 and -predict-batch-wait not negative".into(),
                2,
            ));
        }
        let helper_models = f.text("helper-models").to_owned();
        if !matches!(helper_models.as_str(), "auto" | "on" | "off") {
            return Err(Error::Bad(
                format!("-helper-models: helper models are auto, on or off, not {helper_models:?}"),
                2,
            ));
        }
        let role = role(f)?;
        let listen = f.text("addr").to_owned();
        Ok(Config {
            addr: socket_addr(&listen),
            listen,
            addr_fixed: addr_in_env || f.given("addr"),
            database_url: some(f.text("database-url")),
            log_database_url: some(f.text("log-database-url")),
            config_file: some(f.text("config")),
            web_dir: f.text("web-dir").to_owned(),
            trusted_proxies: f.text("trusted-proxies").to_owned(),
            data: f.text("data").to_owned(),
            secret_key_file: some(f.text("secret-key-file")),
            allow_private_webhooks: f.on("allow-private-webhooks"),
            role,
            // Zero or less is the default.
            max_uploads: usize::try_from(f.number("max-uploads"))
                .ok()
                .filter(|n| *n > 0)
                .unwrap_or(crate::uploads::DEFAULT_MAX_UPLOADS),
            tls_cert: f.text("tls-cert").to_owned(),
            tls_key: f.text("tls-key").to_owned(),
            tls_auto: f.on("tls-auto"),
            allow_plain_workers: f.on("allow-plain-workers"),
            max_model_mb: f.number("max-model-mb"),
            metrics_token: f.text("metrics-token").to_owned(),
            predict_timeout: f.time("predict-timeout"),
            helper_models,
            predict_batch: f.number("predict-batch"),
            predict_batch_wait: f.time("predict-batch-wait"),
            worker_idle_timeout: f.time("worker-idle-timeout"),
            model_cache_mb: f.number("model-cache-mb"),
            training_jobs: f.number("training-jobs"),
            train_here: f.on("train-here"),
            webhook_workers: f.number("webhook-workers"),
            memory_limit,
            updates: f.on("updates"),
            bf16: f.on("bf16"),
            trusted_model_keys,
            require_signed_models,
            worker: Worker {
                server: f.text("server").to_owned(),
                token: f.text("token").to_owned(),
                name: f.text("name").to_owned(),
                tasks: f.text("tasks").to_owned(),
                capacity: f.number("capacity"),
                gpus: f.number("gpus"),
                insecure: f.on("insecure"),
                exit_when_idle: f.time("exit-when-idle"),
            },
        })
    }

    /// Whether models run here rather than on workers only.
    pub fn standalone(&self) -> bool {
        self.role == "standalone"
    }

    /// Where the configuration file is.
    pub fn config_path(&self) -> String {
        config_file::path(self.config_file.as_deref(), &self.data)
    }

    /// Moves the server to listen at `listen`, such as `:8080`.
    pub fn listen_at(&mut self, listen: &str) {
        listen.clone_into(&mut self.listen);
        self.addr = socket_addr(listen);
    }

    /// Takes what `file` says and no flag or variable did: where to listen
    /// and more proxies always, the databases and key only when no
    /// database is set.
    pub fn take_file(&mut self, file: &File) {
        if !file.listen.is_empty() && !self.addr_fixed {
            self.listen_at(&file.listen);
        }
        self.trusted_proxies = join_list(&self.trusted_proxies, &file.trusted_proxies);
        if self.database_url.is_none() {
            self.database_url = some(&file.database_url);
            if self.log_database_url.is_none() {
                self.log_database_url = some(&file.log_database_url);
            }
            if self.secret_key_file.is_none() {
                self.secret_key_file = some(&file.secret_key_file);
            }
        }
    }

    /// Reads the configuration file, if there is one, and takes what it
    /// says. A file that can't be read stops the server only when it is
    /// needed: when no flag or variable names the database.
    pub fn load_file(&mut self) -> Result<(), String> {
        let path = self.config_path();
        match config_file::read(&path) {
            Ok(file) => {
                if self.database_url.is_none() {
                    log::info("configuration: loaded", &[("path", path.into())]);
                }
                self.take_file(&file);
                Ok(())
            }
            Err(config_file::Error::Missing) => Ok(()),
            Err(_) if self.database_url.is_some() => Ok(()),
            Err(err) => Err(err.to_string()),
        }
    }

    /// Whether only this machine can reach the address listened at, where
    /// an open `/metrics` reaches no one else.
    pub fn loopback_only(&self) -> bool {
        loopback_only(&self.listen)
    }
}

/// The environment, and the first value in it that isn't of its kind.
struct Env<F> {
    get: F,
    bad: std::cell::RefCell<Option<String>>,
}

impl<F: Fn(&str) -> Option<String>> Env<F> {
    fn new(get: F) -> Env<F> {
        Env {
            get,
            bad: std::cell::RefCell::new(None),
        }
    }

    /// A variable, "" when it isn't set.
    fn text(&self, name: &str) -> String {
        (self.get)(name).unwrap_or_default()
    }

    /// A variable, or `default` when it is empty.
    fn or(&self, name: &str, default: &str) -> String {
        match self.text(name) {
            v if v.is_empty() => default.to_owned(),
            v => v,
        }
    }

    fn read<T>(&self, name: &str, default: T, want: &str, read: impl Fn(&str) -> Option<T>) -> T {
        let v = self.text(name);
        if v.is_empty() {
            return default;
        }
        read(&v).unwrap_or_else(|| {
            self.bad
                .borrow_mut()
                .get_or_insert_with(|| format!("${name}={v:?}: want {want}"));
            default
        })
    }

    fn duration(&self, name: &str, default: Duration) -> Duration {
        self.read(name, default, "a duration such as 30s or 2m", |v| {
            flags::parse_duration(v).filter(|d| !d.is_zero())
        })
    }

    fn int(&self, name: &str, default: i64) -> i64 {
        self.read(name, default, "a whole number", |v| {
            v.parse::<i64>().ok().filter(|n| *n >= 0)
        })
    }

    fn bool(&self, name: &str, default: bool) -> bool {
        self.read(name, default, "true or false", flags::parse_bool)
    }
}

/// Every flag, and the two only this server has.
#[rustfmt::skip] // one flag a line, to read against main.go
fn declare(env: &Env<impl Fn(&str) -> Option<String>>) -> Flags {
    let mut f = Flags::new();
    f.string("addr", env.or("MIMIR_ADDR", ":8080"), "address to listen on, such as :8080 for every interface or 127.0.0.1:8080 for this machine only ($MIMIR_ADDR)");
    f.string("data", "./data", "directory for model weights, datasets and training checkpoints");
    f.secret("database-url", env.text("MIMIR_DATABASE_URL"), "console: the PostgreSQL database for the server's own records, such as postgres://mimir:secret@localhost:5432/mimir ($MIMIR_DATABASE_URL); without it the configuration file's is used, and without that the console opens first-run setup");
    f.secret("log-database-url", env.text("MIMIR_LOG_DATABASE_URL"), "console: a second PostgreSQL database for the audit log; empty keeps it in the main one ($MIMIR_LOG_DATABASE_URL)");
    f.string("config", env.text(config_file::ENV), "console: the configuration file first-run setup writes and later starts read ($MIMIR_CONFIG); default <data>/mimir.json. Flags and environment variables come first");
    f.bool("allow-private-webhooks", false, "let webhooks point at local and private addresses (for development)");
    f.string("role", "standalone", "standalone (the console and a worker in one), console (the web app and API; workers run the models) or worker (runs models for a console)");
    f.string("tasks", env.text("MIMIR_WORKER_TASKS"), "worker: the work it takes: all (predictions and training, the default), serve (predictions only) or train (training runs only), so training machines and serving machines stay apart ($MIMIR_WORKER_TASKS)");
    f.string("tls-cert", "", "console: serve TLS with this certificate file");
    f.string("tls-key", "", "console: the key for -tls-cert");
    f.bool("tls-auto", false, "console: serve TLS with a certificate made in the data folder; workers check it by fingerprint");
    f.bool("allow-plain-workers", false, "console: let workers on other machines connect without encryption (a private network you trust)");
    f.string("server", "", "worker: the console to join, such as https://mimir.example.com");
    f.secret("token", env.text("MIMIR_WORKER_TOKEN"), "worker: the token made under Settings → Workers ($MIMIR_WORKER_TOKEN)");
    f.string("name", "", "worker: a name for the logs");
    f.int("capacity", 0, "worker: how many tasks to run at once (default: the CPU count)");
    f.int("gpus", 0, "below 0, models compute on the processor even where there is a GPU; otherwise on the first GPU. A run uses one, however many are asked for");
    f.int("max-model-mb", 256, "console: the largest model file an upload may be, in MB; a GGUF language model is often larger. The console streams uploads to disk, so their size takes disk rather than memory");
    f.string("trusted-proxies", env.text("MIMIR_TRUSTED_PROXIES"), "console: comma-separated addresses and CIDR ranges of reverse proxies whose X-Forwarded-For and X-Forwarded-Proto headers to believe, such as 10.0.0.0/8,127.0.0.1; by default no one's are ($MIMIR_TRUSTED_PROXIES)");
    f.string("secret-key-file", env.text("MIMIR_SECRET_KEY_FILE"), "console: file holding the key stored secrets are encrypted with, 32 bytes as base64 or hex ($MIMIR_SECRET_KEY_FILE); $MIMIR_SECRET_KEY, the key itself, comes first; with neither, the key is <data>/secret.key, made on first start");
    f.secret("metrics-token", env.text("MIMIR_METRICS_TOKEN"), "console: require this bearer token to read /metrics ($MIMIR_METRICS_TOKEN); empty serves it to anyone who can reach the port");
    f.bool("insecure", false, "worker: allow an http:// console on another machine (a private network you trust)");
    f.duration("exit-when-idle", env.duration("MIMIR_WORKER_EXIT_WHEN_IDLE", Duration::ZERO), "worker: stop once nothing has run for this long, such as 5m, for a machine rented by the minute; 0 keeps it running ($MIMIR_WORKER_EXIT_WHEN_IDLE). $MIMIR_WORKER_KEY, when set, is the worker's key, in place of the key file in -data");
    f.duration("predict-timeout", env.duration("MIMIR_PREDICT_TIMEOUT", PREDICT_TIMEOUT), "console: the longest one prediction may take, loading the model included, here or on a worker ($MIMIR_PREDICT_TIMEOUT)");
    f.string("helper-models", env.or("MIMIR_HELPER_MODELS", "auto"), "console: whether a language model answers with a much smaller one of its team that writes with the same tokens guessing ahead: auto (on a GPU, where it is faster), on or off ($MIMIR_HELPER_MODELS)");
    f.int("predict-batch", env.int("MIMIR_PREDICT_BATCH", PREDICT_BATCH), "console and worker: the most predictions to one model to run together as one batch when they queue up; 1 runs each alone ($MIMIR_PREDICT_BATCH)");
    f.duration("predict-batch-wait", env.duration("MIMIR_PREDICT_BATCH_WAIT", Duration::ZERO), "console and worker: how long a runner that found fewer than -predict-batch predictions waiting holds them for more before it runs; 0 runs at once ($MIMIR_PREDICT_BATCH_WAIT)");
    f.duration("worker-idle-timeout", env.duration("MIMIR_WORKER_IDLE_TIMEOUT", WORKER_IDLE_TIMEOUT), "console: how long a worker may go silent (it heartbeats every 15s) before its link is dropped and its tasks fail ($MIMIR_WORKER_IDLE_TIMEOUT)");
    f.int("model-cache-mb", env.int("MIMIR_MODEL_CACHE_MB", MODEL_CACHE_MB), "console and worker: how many MB of models to keep loaded, by file size; the least recently used are dropped first, and the last one loaded always stays; 0 for no limit ($MIMIR_MODEL_CACHE_MB)");
    f.int("max-uploads", env.int("MIMIR_MAX_UPLOADS", MAX_UPLOADS), "console: how many of the largest files, 256 MB of data or a model, to take at once. Each is held in memory, so more are refused until one is done. Smaller ones count by their size, and there is always room beside them for 64 MB of files of up to 16 MB, such as photos ($MIMIR_MAX_UPLOADS)");
    f.int("training-jobs", env.int("MIMIR_TRAINING_JOBS", 0), "console: how many training jobs run at once (default: one per training slot of the connected workers, plus one for a standalone server that trains here, at least 2) ($MIMIR_TRAINING_JOBS)");
    f.bool("train-here", env.bool("MIMIR_TRAIN_HERE", true), "standalone: train runs in this process when no worker takes them, until Settings → Workers says otherwise; false leaves every run to workers, so training never slows the API served here ($MIMIR_TRAIN_HERE)");
    f.int("webhook-workers", env.int("MIMIR_WEBHOOK_WORKERS", 0), "console: how many webhooks are sent to at once; each webhook still gets its events one at a time, in order (default 8) ($MIMIR_WEBHOOK_WORKERS)");
    f.string("memory-limit", env.text("MIMIR_MEMORY_LIMIT"), "console and worker: the most memory this process lets itself use, such as 6GiB or 75% (of the container's or machine's memory), or off; as it nears it, loaded models are let go, training here waits or stops and goes back in the queue, and new model loads and uploads are turned away, so the process slows down instead of running out. Default: $GOMEMLIMIT, else 85% of the container's memory limit, else of the machine's ($MIMIR_MEMORY_LIMIT)");
    f.bool("updates", env.bool("MIMIR_UPDATES", true), "console: let admins check for new versions and install them from the About page, by hand or automatically; the server asks GitHub only when someone checks or automatic updates are on. false turns both off, for a server whose upgrades come from a package manager or a new image only ($MIMIR_UPDATES)");
    f.bool("bf16", env.bool("MIMIR_BF16", false), "does nothing in this version, and is kept so that servers set up with it still start: it was for bfloat16 matrix products on CPUs with Intel AMX ($MIMIR_BF16)");
    f.string("trusted-model-keys", env.text("MIMIR_TRUSTED_MODEL_KEYS"), "console: file of the public keys whose signed .mim files uploads may be, as mim-sign -keygen writes them (PEM, or one base64 key per line); a signed file by any other key, or one changed since it was signed, is refused ($MIMIR_TRUSTED_MODEL_KEYS)");
    f.bool("require-signed-models", env.bool("MIMIR_REQUIRE_SIGNED_MODELS", false), "console: refuse every uploaded model that isn't a .mim file signed by one of -trusted-model-keys ($MIMIR_REQUIRE_SIGNED_MODELS)");
    f.bool("version", false, "say which version this is, and stop");
    f.string("web-dir", env.or("MIMIR_WEB_DIR", ""), "a folder with the built web app to serve instead of the one inside the server ($MIMIR_WEB_DIR)");
    f
}

/// The role, by its name today.
fn role(f: &Flags) -> Result<String, Error> {
    match f.text("role") {
        "worker" if f.text("server").is_empty() || f.text("token").is_empty() => Err(bad(
            "a worker needs -server and -token (or $MIMIR_WORKER_TOKEN)",
        )),
        "server" => Ok("console".to_owned()), // the old name
        role @ ("standalone" | "console" | "worker") => Ok(role.to_owned()),
        role => Err(bad(format!(
            "unknown -role {role:?}: use standalone, console or worker"
        ))),
    }
}

/// The keys in the file `-trusted-model-keys` names.
fn model_keys(path: &str) -> Result<Vec<signing::PublicKey>, Error> {
    if path.is_empty() {
        return Ok(Vec::new());
    }
    let fail = |why: String| bad(format!("-trusted-model-keys: {why}"));
    let text =
        std::fs::read_to_string(path).map_err(|e| fail(format!("open {path}: {}", plain(&e))))?;
    let keys = signing::parse_public_keys(&text).map_err(fail)?;
    if keys.is_empty() {
        return Err(fail(format!("{path} holds no keys")));
    }
    Ok(keys)
}

/// A system error in Go's words: "no such file or directory", without the
/// number.
pub fn plain(e: &std::io::Error) -> String {
    let s = e.to_string();
    let words = s.split(" (os error").next().unwrap_or(&s);
    if e.raw_os_error().is_some() {
        words.to_lowercase()
    } else {
        words.to_owned()
    }
}

fn some(v: &str) -> Option<String> {
    (!v.is_empty()).then(|| v.to_owned())
}

/// `:8080` means every interface: a socket address needs the host.
fn socket_addr(addr: &str) -> String {
    match addr.strip_prefix(':') {
        Some(port) => format!("{}:{port}", every_interface()),
        None => addr.to_owned(),
    }
}

/// The address that takes connections over IPv6 and IPv4 where one socket
/// can, else over IPv4.
fn every_interface() -> &'static str {
    static EVERY: OnceLock<&str> = OnceLock::new();
    EVERY.get_or_init(|| {
        // A socket of Windows takes one of the two unless told otherwise.
        let both = !cfg!(windows)
            && TcpListener::bind("[::]:0").is_ok_and(|l| {
                let port = l.local_addr().map_or(0, |at| at.port());
                let v4 = SocketAddr::from(([127, 0, 0, 1], port));
                TcpStream::connect_timeout(&v4, Duration::from_secs(1)).is_ok()
            });
        if both {
            "[::]"
        } else {
            "0.0.0.0"
        }
    })
}

/// Joins two comma-separated lists, either of which may be empty.
pub fn join_list(a: &str, b: &str) -> String {
    match (a.trim(), b.trim()) {
        (a, "") => a.to_owned(),
        ("", b) => b.to_owned(),
        (a, b) => format!("{a},{b}"),
    }
}

/// Whether `addr` listens only on this machine's loopback.
fn loopback_only(addr: &str) -> bool {
    let Some((host, _)) = split_host_port(addr) else {
        return false;
    };
    host == "localhost"
        || host
            .parse::<std::net::IpAddr>()
            .is_ok_and(|ip| ip.to_canonical().is_loopback())
}

/// The host without its brackets, and the port.
pub fn split_host_port(addr: &str) -> Option<(&str, &str)> {
    if let Some(rest) = addr.strip_prefix('[') {
        let (host, port) = rest.split_once(']')?;
        let port = port.strip_prefix(':')?;
        return (!host.contains('[') && !port.contains([':', '[', ']'])).then_some((host, port));
    }
    let (host, port) = addr.rsplit_once(':')?;
    (!host.contains([':', '[', ']']) && !port.contains(['[', ']'])).then_some((host, port))
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    fn args(list: &[&str]) -> Vec<String> {
        list.iter().map(|s| (*s).to_owned()).collect()
    }

    fn none(_: &str) -> Option<String> {
        None
    }

    fn read(list: &[&str]) -> Config {
        Config::parse(args(list), none).unwrap()
    }

    fn fails(list: &[&str], env: &[(&str, &str)]) -> String {
        let get = |name: &str| {
            env.iter()
                .find(|(n, _)| *n == name)
                .map(|(_, v)| (*v).to_owned())
        };
        Config::parse(args(list), get).unwrap_err().to_string()
    }

    #[test]
    fn defaults() {
        let cfg = read(&[]);
        assert_eq!(
            cfg,
            Config {
                addr: format!("{}:8080", every_interface()),
                listen: ":8080".into(),
                addr_fixed: false,
                database_url: None,
                log_database_url: None,
                config_file: None,
                web_dir: String::new(),
                trusted_proxies: String::new(),
                data: "./data".into(),
                secret_key_file: None,
                allow_private_webhooks: false,
                role: "standalone".into(),
                max_uploads: 4,
                tls_cert: String::new(),
                tls_key: String::new(),
                tls_auto: false,
                allow_plain_workers: false,
                max_model_mb: 256,
                metrics_token: String::new(),
                predict_timeout: Duration::from_secs(60),
                helper_models: "auto".into(),
                predict_batch: 32,
                predict_batch_wait: Duration::ZERO,
                worker_idle_timeout: Duration::from_secs(45),
                model_cache_mb: 4096,
                training_jobs: 0,
                train_here: true,
                webhook_workers: 0,
                memory_limit: 0,
                updates: true,
                bf16: false,
                trusted_model_keys: Vec::new(),
                require_signed_models: false,
                worker: Worker::default(),
            }
        );
        assert!(cfg.standalone());
        assert_eq!(cfg.config_path(), "data/mimir.json");
    }

    #[test]
    fn flags_come_before_the_environment() {
        let env = |name: &str| match name {
            "MIMIR_ADDR" => Some("127.0.0.1:9000".to_owned()),
            "MIMIR_DATABASE_URL" => Some("postgres://env/db".to_owned()),
            "MIMIR_LOG_DATABASE_URL" => Some("postgres://env/log".to_owned()),
            "MIMIR_WEB_DIR" => Some("/srv/web".to_owned()),
            "MIMIR_TRUSTED_PROXIES" => Some("10.0.0.0/8".to_owned()),
            "MIMIR_SECRET_KEY_FILE" => Some("/etc/mimir/key".to_owned()),
            "MIMIR_PREDICT_TIMEOUT" => Some("2m".to_owned()),
            "MIMIR_UPDATES" => Some("0".to_owned()),
            "MIMIR_MAX_UPLOADS" => Some("7".to_owned()),
            _ => None,
        };
        let expected = Config {
            database_url: Some("postgres://env/db".into()),
            log_database_url: Some("postgres://env/log".into()),
            web_dir: "/srv/web".into(),
            trusted_proxies: "10.0.0.0/8".into(),
            secret_key_file: Some("/etc/mimir/key".into()),
            predict_timeout: Duration::from_secs(120),
            updates: false,
            max_uploads: 7,
            addr_fixed: true,
            ..read(&[])
        };
        let mut want = expected.clone();
        want.listen_at(":7000");
        assert_eq!(Config::parse(args(&["-addr", ":7000"]), env), Ok(want));
        let mut want = expected;
        want.listen_at("127.0.0.1:9000");
        want.database_url = Some("postgres://flag/db".into());
        want.updates = true;
        assert_eq!(
            Config::parse(
                args(&["--database-url=postgres://flag/db", "-updates"]),
                env
            ),
            Ok(want)
        );
    }

    /// Everything a server may have been started with is taken.
    #[test]
    fn every_flag() {
        let cfg = read(&[
            "-addr",
            ":1",
            "-data=/d",
            "-database-url",
            "postgres://a/b",
            "-log-database-url=postgres://a/c",
            "-config",
            "/c.json",
            "-allow-private-webhooks",
            "-role",
            "server",
            "-tasks",
            "train",
            "-tls-cert",
            "c",
            "-tls-key",
            "k",
            "-tls-auto",
            "-allow-plain-workers",
            "-server",
            "https://x",
            "-token",
            "t",
            "-name",
            "n",
            "-capacity",
            "2",
            "-gpus",
            "1",
            "-max-model-mb",
            "9",
            "-trusted-proxies",
            "10.0.0.1",
            "-secret-key-file",
            "/k",
            "-metrics-token",
            "m",
            "-insecure",
            "-exit-when-idle",
            "5m",
            "-predict-timeout",
            "3s",
            "-helper-models",
            "off",
            "-predict-batch",
            "1",
            "-predict-batch-wait",
            "2ms",
            "-worker-idle-timeout",
            "1m",
            "-model-cache-mb",
            "0",
            "-max-uploads",
            "0",
            "-training-jobs",
            "3",
            "-train-here=false",
            "-webhook-workers",
            "4",
            "-memory-limit",
            "1GiB",
            "-updates=false",
            "-bf16",
            "-trusted-model-keys=",
            "-require-signed-models=false",
        ]);
        assert_eq!(cfg.role, "console");
        assert_eq!(cfg.memory_limit, 1 << 30);
        assert_eq!(cfg.max_uploads, 4);
        assert_eq!(cfg.worker.exit_when_idle, Duration::from_secs(300));
        assert_eq!(cfg.predict_batch_wait, Duration::from_millis(2));
        assert!(cfg.tls_auto && cfg.bf16 && !cfg.updates && !cfg.train_here && cfg.addr_fixed);
    }

    /// Installed servers are started with these, so none may go away.
    #[test]
    fn every_flag_ever_released_is_declared() {
        let help = declare(&Env::new(none)).defaults();
        for name in [
            "addr",
            "allow-plain-workers",
            "allow-private-webhooks",
            "bf16",
            "capacity",
            "config",
            "data",
            "database-url",
            "exit-when-idle",
            "gpus",
            "helper-models",
            "insecure",
            "log-database-url",
            "max-model-mb",
            "max-uploads",
            "memory-limit",
            "metrics-token",
            "model-cache-mb",
            "name",
            "predict-batch",
            "predict-batch-wait",
            "predict-timeout",
            "require-signed-models",
            "role",
            "secret-key-file",
            "server",
            "tasks",
            "tls-auto",
            "tls-cert",
            "tls-key",
            "token",
            "train-here",
            "training-jobs",
            "trusted-model-keys",
            "trusted-proxies",
            "updates",
            "webhook-workers",
            "worker-idle-timeout",
        ] {
            let line = format!("  -{name}");
            let known = help.lines().any(|l| {
                l.strip_prefix(line.as_str())
                    .is_some_and(|rest| rest.is_empty() || rest.starts_with([' ', '\t']))
            });
            assert!(known, "-{name}");
        }
    }

    #[test]
    fn what_is_refused() {
        for (list, env, want) in [
            (&["--nope"][..], &[][..], "flag provided but not defined: -nope"),
            (&["--addr"], &[], "flag needs an argument: -addr"),
            (&["-help"], &[], "flag: help requested"),
            (&["-allow-private-webhooks=maybe"], &[], "invalid boolean value \"maybe\" for -allow-private-webhooks: parse error"),
            (&["-max-uploads=x"], &[], "invalid value \"x\" for flag -max-uploads: parse error"),
            (&[], &[("MIMIR_MAX_UPLOADS", "-1")], "$MIMIR_MAX_UPLOADS=\"-1\": want a whole number"),
            (&["-max-uploads", "2"], &[("MIMIR_MAX_UPLOADS", "x")], "$MIMIR_MAX_UPLOADS=\"x\": want a whole number"),
            (&[], &[("MIMIR_UPDATES", "perhaps")], "$MIMIR_UPDATES=\"perhaps\": want true or false"),
            (&[], &[("MIMIR_PREDICT_TIMEOUT", "0s")], "$MIMIR_PREDICT_TIMEOUT=\"0s\": want a duration such as 30s or 2m"),
            (&["-role", "boss"], &[], "unknown -role \"boss\": use standalone, console or worker"),
            (&["-role", "worker"], &[], "a worker needs -server and -token (or $MIMIR_WORKER_TOKEN)"),
            (&["-training-jobs=-1"], &[], "-training-jobs and -webhook-workers can't be negative"),
            (&["-memory-limit", "1MiB"], &[], "-memory-limit: memory limit 1.0 MiB is under 64 MiB, too little to run in"),
            (&["-predict-batch=0"], &[], "-predict-batch must be at least 1 and -predict-batch-wait not negative"),
            (&["-helper-models=x"], &[], "-helper-models: helper models are auto, on or off, not \"x\""),
            (&["-require-signed-models"], &[], "-require-signed-models: requiring signed models needs at least one trusted model key"),
            (&["-trusted-model-keys=/nonexistent"], &[], "-trusted-model-keys: open /nonexistent: no such file or directory"),
        ] {
            assert_eq!(fails(list, env), want, "{list:?}");
        }
    }

    /// Go stops at the first argument that isn't a flag and starts anyway.
    #[test]
    fn stray_arguments_end_the_flags() {
        let cfg = read(&["-role", "console", "stray", "-addr", ":1"]);
        assert_eq!(
            (cfg.role.as_str(), cfg.listen.as_str()),
            ("console", ":8080")
        );
    }

    /// A password in the environment isn't printed with the help.
    #[test]
    fn help_keeps_secrets() {
        let env =
            |name: &str| (name == "MIMIR_DATABASE_URL").then(|| "postgres://u:hunter2@h/d".into());
        let Err(Error::Help(help)) = Config::parse(args(&["-h"]), env) else {
            unreachable!()
        };
        assert!(help.starts_with("Usage of mimir-server:\n  -addr string\n"));
        assert!(!help.contains("hunter2"));
    }

    #[test]
    fn the_file_comes_last() {
        let file = File {
            database_url: "postgres://file/db".into(),
            log_database_url: "postgres://file/log".into(),
            secret_key_file: "/file/key".into(),
            listen: "127.0.0.1:9".into(),
            trusted_proxies: "10.0.0.2".into(),
        };
        let mut cfg = read(&["-trusted-proxies", "10.0.0.1"]);
        cfg.take_file(&file);
        assert_eq!(cfg.database_url.as_deref(), Some("postgres://file/db"));
        assert_eq!(cfg.log_database_url.as_deref(), Some("postgres://file/log"));
        assert_eq!(cfg.secret_key_file.as_deref(), Some("/file/key"));
        assert_eq!(cfg.addr, "127.0.0.1:9");
        assert_eq!(cfg.trusted_proxies, "10.0.0.1,10.0.0.2");
        // A database by flag leaves the file's log database and key alone.
        let mut cfg = read(&["-database-url", "postgres://flag/db", "-addr", ":5"]);
        cfg.take_file(&file);
        assert_eq!(cfg.database_url.as_deref(), Some("postgres://flag/db"));
        assert_eq!((cfg.log_database_url, cfg.secret_key_file), (None, None));
        assert_eq!(cfg.addr, format!("{}:5", every_interface()));
    }

    #[test]
    fn loopback() {
        for (addr, want) in [
            ("127.0.0.1:8080", true),
            ("[::1]:8080", true),
            ("localhost:8080", true),
            (":8080", false),
            ("0.0.0.0:8080", false),
            ("10.0.0.5:8080", false),
            ("example.com:80", false),
            ("bad", false),
        ] {
            assert_eq!(loopback_only(addr), want, "{addr}");
        }
    }
}
