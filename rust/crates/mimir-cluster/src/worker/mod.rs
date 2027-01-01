// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! The worker's side of a link. [`run`] connects to a server with a worker
//! token, keeps the link open, reconnecting with growing pauses, and hands
//! what the server asks to a [`Crew`]: something that answers with models,
//! something that teaches them, and something that reads databases.
//!
//! The link itself lives on one core. Answering and teaching are
//! computation, so they run on threads of their own; reading waits on a
//! database, so it stays on the core.

mod activity;
mod cache;
mod key;
mod read;
mod session;
mod stats;
mod stream;
mod teach;
mod work;

use mimir_log as log;
use std::cell::{Cell, RefCell};
use std::fmt;
use std::future::Future;
use std::path::PathBuf;
use std::pin::{pin, Pin};
use std::rc::Rc;
use std::sync::Arc;
use std::time::{Duration, Instant};

use kinetio::future::{select, Either};
use kinetio::time::timeout;
use kinetio_http::tls::ClientConfig;
use mimir_api::mimir::v1 as pb;
use mimir_os::cpus;

pub use key::{default_key_file, split_token, Key, KEY_ENV};
pub use read::RowsOut;
pub use stream::MAX_REPLY_BYTES;
pub use teach::{Group, Progress, Run};

use crate::event::{Stop, Why};
use crate::memguard::Guard;
use activity::Activity;
use stats::Sampler;

/// How many bytes of models a worker keeps unless it is told otherwise.
pub const DEFAULT_CACHE_BYTES: u64 = 4 << 30;

/// How many reads run at once unless told otherwise. A read waits on its
/// database, not the CPU, so it takes no place from the other work.
const DEFAULT_READS: usize = 4;

/// The shortest and longest pause before connecting again.
const PAUSE: Duration = Duration::from_secs(1);
const LONGEST_PAUSE: Duration = Duration::from_secs(30);

/// A link up for this long starts over with the shortest pause.
const WAS_UP: Duration = Duration::from_secs(60);

/// A model a server asked this worker to run, without its weights.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Model {
    pub id: String,
    pub architecture: String,
    pub input_shape: Vec<i64>,
    pub labels: Vec<String>,
    pub features: Vec<String>,
    /// The SHA-256 of its weights, in hex. It changes when the model is
    /// taught again under the same id.
    pub version: String,
    /// What the server calls this version, which its questions name; "" by
    /// one that doesn't say.
    pub server_version: String,
}

/// A model's answer: one raw output and one probability for each label.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Prediction {
    pub output: Vec<f32>,
    pub probabilities: Vec<f32>,
}

/// Why a model gave no answer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Unanswered {
    /// The model isn't loaded any more: the worker asks the server for
    /// its weights again.
    NeedWeights,
    /// What went wrong, for the person who asked.
    Failed(String),
}

/// Answers questions with models. Its methods run on threads of their
/// own, several at once, and may take as long as they need. A panic fails
/// that one call.
pub trait Answers: Send + Sync {
    /// The architectures it knows. For one whose models can be taught here
    /// but not asked, such as a language model, `answer` says so.
    fn architectures(&self) -> Vec<String>;
    /// Readies a model, in place of any it has under the same id, whose
    /// old version answers until this returns.
    fn load(&self, model: &Model, weights: Vec<u8>) -> Result<(), String>;
    /// Lets go of this version of a model: it was deleted, or others need
    /// the room. The worker bounds how many stay loaded, so an
    /// implementation needn't.
    fn unload(&self, model: &Model);
    /// Asks a loaded model. Another version of it, or none, being loaded
    /// is [`Unanswered::NeedWeights`].
    fn answer(&self, model: &Model, input: &[f32]) -> Result<Prediction, Unanswered>;
}

/// Teaches models. `teach` runs on a thread of its own for as long as the
/// run takes; a panic fails that run alone.
pub trait Teaches: Send + Sync {
    /// The architectures it teaches.
    fn architectures(&self) -> Vec<String>;
    /// Those of them it can teach together with other workers.
    fn in_groups(&self) -> Vec<String>;
    /// Teaches what `task` asks: the rows are in `csv`, or for the other
    /// kinds of dataset in `archive` or `text`, and `history` holds the
    /// passes an earlier attempt of the same `job_id` finished. It says
    /// how it goes through `run`, and asks it at every step whether to
    /// stop; once told to, what it returns no longer matters. The result
    /// holds the weights, history, spec, report and devices, and whether
    /// it learned afresh; the worker fills in the rest.
    fn teach(&self, task: pb::TrainTask, run: &Run) -> Result<pb::TrainResult, String>;
    /// Lets go of what it keeps to carry on with a job, such as its
    /// checkpoint. It is called once the server has stored what `teach`
    /// made, or can't take it; until then the job may come again, as when
    /// the link or the server ended before that. A job that is given up, or
    /// goes on elsewhere, is never named here, so what is kept for those has
    /// to go after a while. Runs on a thread of its own.
    fn forget(&self, _job_id: &str) {}
}

/// What a finished read adds to its rows.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ReadDone {
    /// For "rows": how many the query found, as the server says it.
    pub found: String,
    /// For the other reads: the answer, as JSON.
    pub result: Vec<u8>,
}

/// Why a read failed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReadFailed {
    pub message: String,
    /// Whether the query or the connection is at fault, which a person
    /// can fix, rather than the worker.
    pub bad_query: bool,
}

/// A read under way.
pub type Reading<'a> = Pin<Box<dyn Future<Output = Result<ReadDone, ReadFailed>> + 'a>>;

/// Reads databases on this worker's network, on the worker's core.
pub trait ReadsData {
    /// Runs a read ("rows", "tables", "explain" or "preview"), read-only.
    /// "rows" hands its rows to `rows`; the others answer in
    /// [`ReadDone::result`]. It must bound its own waits. It is dropped
    /// when the server no longer wants it.
    fn read<'a>(&'a self, task: &'a pb::ReadTask, rows: &'a mut RowsOut) -> Reading<'a>;
}

/// Who does a worker's work. A worker without someone for a kind of work
/// tells the server so, and is never asked for it.
#[derive(Clone, Default)]
pub struct Crew {
    pub answers: Option<Arc<dyn Answers>>,
    pub teaches: Option<Arc<dyn Teaches>>,
    pub reads: Option<Rc<dyn ReadsData>>,
}

impl fmt::Debug for Crew {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Crew").finish_non_exhaustive()
    }
}

/// The kind of work a worker takes, so that machines that teach and
/// machines that answer can stay apart.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Tasks {
    /// Questions and training runs alike.
    #[default]
    All,
    /// Questions only.
    Serve,
    /// Training runs only.
    Train,
}

impl Tasks {
    /// Reads a value as typed on a command line; empty is [`Tasks::All`].
    pub fn parse(typed: &str) -> Result<Tasks, String> {
        match typed.trim().to_lowercase().as_str() {
            "" | "all" => Ok(Tasks::All),
            "serve" => Ok(Tasks::Serve),
            "train" => Ok(Tasks::Train),
            _ => Err(format!(
                "worker: unknown tasks {typed:?}: use all, serve or train"
            )),
        }
    }
}

impl fmt::Display for Tasks {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Tasks::All => "all",
            Tasks::Serve => "serve",
            Tasks::Train => "train",
        })
    }
}

/// Which server to join, and as whom.
#[derive(Debug)]
pub struct Config {
    /// The server's address, such as `https://mimir.example.com`.
    pub server: String,
    /// The worker token made under Settings → Workers.
    pub token: String,
    /// The hardware, such as "cpu"; empty is the system and processor.
    pub device: String,
    /// How many tasks to run at once; 0 is one for each CPU.
    pub capacity: usize,
    /// How many GPUs it trains one run on together.
    pub gpus: i32,
    pub tasks: Tasks,
    /// Shown on the worker's page.
    pub version: String,
    /// The folder whose disk the page shows, and where the key is kept.
    pub data: PathBuf,
    /// The key to prove itself with, in place of the one in `data`: a
    /// rented machine starts fresh each time and is given its key.
    pub key: Option<Key>,
    /// Allows an http:// server on another machine. Tokens and examples
    /// then cross the network unencrypted.
    pub insecure: bool,
    /// Link with a WebSocket from the start, rather than only once the
    /// console turns HTTP/2 down.
    pub websocket: bool,
    /// How many bytes of models to keep; 0 is no limit.
    pub cache_bytes: u64,
    /// The memory to keep within; [`run`] measures it.
    pub memory: Guard,
    /// How long memory may stay critical before the runs here are stopped
    /// and handed back.
    pub stop_training_after: Duration,
    /// Stops the worker once it has had nothing to do for this long, for a
    /// machine rented by the minute. What is still on its way to it or back
    /// is something to do.
    pub exit_when_idle: Option<Duration>,
    /// How many reads run at once; 0 is four.
    pub reads: usize,
}

impl Default for Config {
    fn default() -> Config {
        Config {
            server: String::new(),
            token: String::new(),
            device: String::new(),
            capacity: 0,
            gpus: 0,
            tasks: Tasks::All,
            version: String::new(),
            data: PathBuf::from("."),
            key: None,
            insecure: false,
            websocket: false,
            cache_bytes: DEFAULT_CACHE_BYTES,
            memory: Guard::default(),
            stop_training_after: Duration::from_secs(60),
            exit_when_idle: None,
            reads: 0,
        }
    }
}

/// A worker that checked its settings: what every link of it shares.
struct Machine {
    server: String,
    /// The secret half of the token.
    secret: String,
    tls: Option<ClientConfig>,
    /// Link with a WebSocket: the console turned down HTTP/2, as it does
    /// behind a proxy that speaks HTTP/1.1 to it.
    over_socket: Cell<bool>,
    key: Key,
    hello: pb::Hello,
    tasks: Tasks,
    cache_bytes: u64,
    memory: Guard,
    stop_training_after: Duration,
    reads: usize,
    crew: Crew,
    /// The architectures it answers with, and those it teaches.
    answered: Vec<String>,
    taught: Vec<String>,
    sampler: RefCell<Sampler>,
    activity: Activity,
}

/// The host of an http(s) address.
fn host_of(address: &str) -> &str {
    let rest = address.split_once("://").map_or(address, |(_, r)| r);
    let authority = rest.split(['/', '?', '#']).next().unwrap_or(rest);
    let host = authority.rsplit_once('@').map_or(authority, |(_, h)| h);
    match host.rsplit_once(':') {
        Some((name, port)) if port.bytes().all(|b| b.is_ascii_digit()) => name,
        _ => host,
    }
}

impl Machine {
    /// Checks the settings, and readies the worker's key.
    fn new(config: Config, crew: Crew) -> Result<Machine, String> {
        if config.server.is_empty() || config.token.is_empty() {
            return Err("worker: Server and Token are required".to_owned());
        }
        if crew.answers.is_none() && crew.teaches.is_none() && crew.reads.is_none() {
            return Err("worker: no handlers, and no Reader".to_owned());
        }
        let (secret, pin) = split_token(&config.token);
        let tls = check_address(&config, pin)?;
        let key = match config.key {
            Some(key) => key,
            None => Key::load(&default_key_file(&config.data, &config.token))?,
        };
        let answered = crew.answers.as_ref().map(|a| a.architectures());
        let taught = crew.teaches.as_ref().map(|t| t.architectures());
        let hello = hello(&crew, config.tasks, config.capacity, config.gpus);
        let sampler = Sampler::new(config.data, config.memory.clone());
        Ok(Machine {
            sampler: RefCell::new(sampler),
            server: config.server.trim_end_matches('/').to_owned(),
            secret: secret.to_owned(),
            tls,
            over_socket: Cell::new(config.websocket),
            hello: pb::Hello {
                device: match config.device.as_str() {
                    "" => machine(),
                    device => device.to_owned(),
                },
                version: config.version,
                public_key: key.public(),
                ..hello
            },
            key,
            tasks: config.tasks,
            cache_bytes: config.cache_bytes,
            memory: config.memory,
            stop_training_after: config.stop_training_after,
            reads: match config.reads {
                0 => DEFAULT_READS,
                n => n,
            },
            crew,
            answered: answered.unwrap_or_default(),
            taught: taught.unwrap_or_default(),
            activity: Activity::default(),
        })
    }
}

/// This machine's system and processor, such as "linux/amd64", in the names
/// Go has for them, as its workers report them.
pub fn machine() -> String {
    let processor = match std::env::consts::ARCH {
        "x86_64" => "amd64",
        "aarch64" => "arm64",
        other => other,
    };
    format!("{}/{processor}", std::env::consts::OS)
}

/// Whether the address may be used with this token; the TLS settings that
/// check the server by its fingerprint, when the token carries it.
fn check_address(config: &Config, pin: &str) -> Result<Option<ClientConfig>, String> {
    let server = &config.server;
    let plain = server.starts_with("http://");
    let host = host_of(server);
    if !(plain || server.starts_with("https://")) || host.is_empty() {
        return Err(format!(
            "worker: Server must be an http(s) address, got {server:?}"
        ));
    }
    if plain && !pin.is_empty() {
        return Err(
            "worker: this token is for an https console; use https:// in the server address"
                .to_owned(),
        );
    }
    if plain && !key::is_loopback(host) {
        if !config.insecure {
            return Err(format!("worker: {server} isn't encrypted; use https://, or allow it explicitly (-insecure) on a network you trust"));
        }
        log::warn(
            "worker: connecting without encryption",
            &[("server", server.into())],
        );
    }
    if pin.is_empty() {
        return Ok(None);
    }
    key::pinned(pin).map(Some)
}

/// What the worker can do, for its hello. The server takes a worker that
/// trains to train every architecture it lists.
fn hello(crew: &Crew, tasks: Tasks, capacity: usize, gpus: i32) -> pb::Hello {
    let mut architectures = crew
        .answers
        .as_ref()
        .map(|a| a.architectures())
        .unwrap_or_default();
    let taught = crew
        .teaches
        .as_ref()
        .map(|t| t.architectures())
        .unwrap_or_default();
    if architectures.is_empty() || tasks == Tasks::Train {
        architectures.clone_from(&taught);
    }
    architectures.sort_unstable();
    architectures.dedup();
    let trains = tasks != Tasks::Serve
        && !architectures.is_empty()
        && architectures.iter().all(|a| taught.contains(a));
    let mut in_groups = match &crew.teaches {
        Some(teaches) if trains => teaches.in_groups(),
        _ => Vec::new(),
    };
    in_groups.sort_unstable();
    let count = |n: usize| i32::try_from(n).unwrap_or(i32::MAX);
    pb::Hello {
        cpus: count(cpus::count()),
        memory_bytes: stats::machine_memory(),
        trains,
        training_only: tasks == Tasks::Train,
        architectures,
        group_architectures: in_groups,
        capacity: count(if capacity == 0 {
            cpus::count()
        } else {
            capacity
        }),
        gpus,
        reads_data: crew.reads.is_some(),
        checks_version: true,
        ..pb::Hello::default()
    }
}

/// Joins the server and does its work until told to stop, or until the
/// worker has been idle for as long as it may; which of the two. An error
/// is a mistake in the settings, found before connecting.
///
/// Must run on a kinetio core.
pub async fn run(config: Config, crew: Crew, stop: &Stop) -> Result<Why, String> {
    let exit_when_idle = config.exit_when_idle;
    let machine = Rc::new(Machine::new(config, crew)?);
    let end = Stop::new();
    let told = pin!(async {
        let idle = pin!(machine.activity.ends(exit_when_idle));
        let why = match select(pin!(stop.wait()), idle).await {
            Either::Left(why) => why,
            Either::Right(()) => {
                log::info("worker: idle, stopping", &[]);
                Why::Idle
            }
        };
        end.stop(why);
        std::future::pending::<()>().await; // the link's end ends `run`
    });
    let measuring = pin!(async {
        machine.memory.run(&end).await;
        std::future::pending::<()>().await;
    });
    let linking = pin!(stay_linked(&machine, &end));
    match select(linking, select(told, measuring)).await {
        Either::Left(why) => Ok(why),
        Either::Right(_) => Ok(Why::Asked),
    }
}

/// Keeps a link open until `end`.
async fn stay_linked(machine: &Rc<Machine>, end: &Stop) -> Why {
    let mut pause = PAUSE;
    loop {
        let started = Instant::now();
        let ended = session::serve(machine, end).await;
        if let Some(why) = end.asked() {
            return why;
        }
        if started.elapsed() > WAS_UP {
            pause = PAUSE;
        }
        if ended.refused {
            log::error(
                "worker: the console refused this worker; check its token under Settings → Workers",
                &[("error", ended.why.to_string().into())],
            );
            pause = LONGEST_PAUSE;
        } else {
            log::warn(
                "worker: link ended, reconnecting",
                &[
                    ("error", ended.why.to_string().into()),
                    ("in", format!("{pause:?}").into()),
                ],
            );
        }
        if let Ok(why) = timeout(pause, end.wait()).await {
            return why;
        }
        pause = (pause * 2).min(LONGEST_PAUSE);
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    fn config(server: &str, token: &str) -> Config {
        Config {
            server: server.to_owned(),
            token: token.to_owned(),
            key: Some(Key::new().unwrap()),
            ..Config::default()
        }
    }

    struct Knows(&'static [&'static str]);

    impl Answers for Knows {
        fn architectures(&self) -> Vec<String> {
            self.0.iter().map(|a| (*a).to_owned()).collect()
        }
        fn load(&self, _: &Model, _: Vec<u8>) -> Result<(), String> {
            Ok(())
        }
        fn unload(&self, _: &Model) {}
        fn answer(&self, _: &Model, _: &[f32]) -> Result<Prediction, Unanswered> {
            Err(Unanswered::NeedWeights)
        }
    }

    impl Teaches for Knows {
        fn architectures(&self) -> Vec<String> {
            Answers::architectures(self)
        }
        fn in_groups(&self) -> Vec<String> {
            Vec::new()
        }
        fn teach(&self, _: pb::TrainTask, _: &Run) -> Result<pb::TrainResult, String> {
            Err("no".to_owned())
        }
    }

    fn crew(answers: &'static [&'static str], teaches: &'static [&'static str]) -> Crew {
        Crew {
            answers: Some(Arc::new(Knows(answers))),
            teaches: Some(Arc::new(Knows(teaches))),
            reads: None,
        }
    }

    #[test]
    fn settings_are_checked_before_connecting() {
        let refused = |config: Config| Machine::new(config, crew(&["a"], &["a"])).err();
        assert_eq!(
            refused(config("", "t")).unwrap(),
            "worker: Server and Token are required"
        );
        assert_eq!(
            refused(config("ftp://x", "t")).unwrap(),
            "worker: Server must be an http(s) address, got \"ftp://x\""
        );
        assert!(refused(config("http://10.0.0.1:80", "t"))
            .unwrap()
            .contains("isn't encrypted"));
        assert!(refused(config("http://localhost", "t.pin"))
            .unwrap()
            .contains("https console"));
        assert!(refused(config("https://x", "t.pin"))
            .unwrap()
            .contains("damaged"));
        assert!(refused(config("http://127.0.0.1:8080", "t")).is_none());
        let trusted = Config {
            insecure: true,
            ..config("http://10.0.0.1:80/", "t")
        };
        assert!(refused(trusted).is_none());
        let nobody = Machine::new(config("https://x", "t"), Crew::default());
        assert_eq!(nobody.err().unwrap(), "worker: no handlers, and no Reader");
    }

    #[test]
    fn a_hello_says_what_the_crew_can_do() {
        let both = hello(&crew(&["b", "a"], &["a", "b", "c"]), Tasks::All, 3, 2);
        assert_eq!(both.architectures, ["a", "b"]);
        assert!(both.trains && !both.training_only && !both.reads_data);
        assert_eq!((both.capacity, both.gpus), (3, 2));
        // One it answers with but doesn't teach: it teaches none.
        assert!(!hello(&crew(&["a", "b"], &["a"]), Tasks::All, 0, 0).trains);
        assert!(!hello(&crew(&["a"], &["a"]), Tasks::Serve, 0, 0).trains);
        let only = hello(&crew(&["a", "b"], &["a"]), Tasks::Train, 0, 0);
        assert!(only.trains && only.training_only && only.capacity > 0);
        assert_eq!(only.architectures, ["a"]);
    }

    #[test]
    fn hosts_and_tasks() {
        assert_eq!(host_of("https://a.example.com:8443/x"), "a.example.com");
        assert_eq!(host_of("http://[::1]:80"), "[::1]");
        assert_eq!(host_of("http://u@h"), "h");
        assert_eq!(Tasks::parse(" Train "), Ok(Tasks::Train));
        assert_eq!(
            Tasks::parse("cook").unwrap_err(),
            "worker: unknown tasks \"cook\": use all, serve or train"
        );
    }
}
