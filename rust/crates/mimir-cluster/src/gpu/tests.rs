// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! Renting a GPU, with a provider and a console that are made up, and
//! compared with what Go made of the same settings.
#![allow(clippy::unwrap_used, clippy::panic, clippy::indexing_slicing)]

mod clouds;
mod lost;
mod modal;

use std::cell::RefCell;
use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime};

use serde_json::{json, Value};

use super::machine::{machine_name, old_name};
use super::{
    Clouds, Config, Console, Extras, Fleet, Found, Machine, Options, Rents, Slot, State, Status,
    DEFAULT_CONNECT_TIMEOUT, GONE_GRACE, PROVIDERS,
};
use crate::{Stop, Why};

const WORKER: &str = "0b9e6c3a-1111-4222-8333-944445555666";
/// Two that one save of the settings made, in the same second: such ids
/// start with the time.
const TOGETHER: [&str; 2] = [
    "019b2f3e-7c10-7a41-9d0e-5b6c7d8e9f01",
    "019b2f3e-7c1a-7f02-8c3b-a1b2c3d4e5f6",
];
const MINUTE: Duration = Duration::from_secs(60);
const HOUR: Duration = Duration::from_secs(3600);

/// The machine the answers in testdata/ were made for.
pub(super) fn machine() -> Machine {
    Machine {
        worker_id: WORKER.to_owned(),
        name: "mimir-worker-0b9e6c3a".to_owned(),
        gpus: 1,
        timeout: 6 * HOUR,
        setup: "curl -o /usr/local/bin/mimir-server https://example.com/m".to_owned(),
        run: "/usr/local/bin/mimir-server -role=worker".to_owned(),
        env: [("MIMIR_DEVICE".to_owned(), "gpu".to_owned())].into(),
        secrets: [("MIMIR_WORKER_SECRET".to_owned(), "mimirw_abc".to_owned())].into(),
        ..Machine::default()
    }
}

/// A provider that keeps count.
#[derive(Default)]
struct Fake {
    starts: usize,
    refuses: Option<&'static str>,
    exited: HashMap<String, Option<i32>>,
    stopped: Vec<String>,
    found: Option<&'static str>,
    /// The workers the machines were started for.
    workers: Vec<String>,
}

impl Rents for RefCell<Fake> {
    async fn start(&self, _: &Config, machine: &Machine) -> Result<String, String> {
        let mut fake = self.borrow_mut();
        if let Some(why) = fake.refuses {
            return Err(why.to_owned());
        }
        fake.starts += 1;
        fake.workers.push(machine.worker_id.clone());
        Ok(format!("sb-{}", "x".repeat(fake.starts)))
    }

    async fn exited(&self, _: &Config, id: &str) -> Result<Option<Option<i32>>, String> {
        Ok(self.borrow().exited.get(id).copied())
    }

    async fn stop(&self, _: &Config, id: &str) -> Result<(), String> {
        self.borrow_mut().stopped.push(id.to_owned());
        Ok(())
    }

    async fn find(&self, _: &Config, _: &str) -> Result<Vec<Found>, String> {
        Ok(self.borrow().found.map(Found::sure).into_iter().collect())
    }
}

/// A console where one worker matters.
#[derive(Default)]
struct Queue {
    /// How many machines are wanted.
    wants: usize,
    online: bool,
    /// The one worker that is online while the others aren't.
    only: Option<&'static str>,
    /// The workers that were let go, and after how many hours.
    left: Vec<(String, Option<Duration>)>,
}

impl Console for RefCell<Queue> {
    async fn wanted(&self, slot: usize, _: &str) -> Result<bool, String> {
        Ok(slot < self.borrow().wants)
    }

    fn online(&self, worker: &str) -> bool {
        self.borrow().online || self.borrow().only == Some(worker)
    }

    fn leaving(&self, worker_id: &str, hours: Option<Duration>) {
        self.borrow_mut().left.push((worker_id.to_owned(), hours));
    }
}

/// A fleet with its provider, console and clock.
struct Bench {
    fleet: Fleet,
    cloud: RefCell<Fake>,
    queue: RefCell<Queue>,
    now: Arc<Mutex<SystemTime>>,
}

fn serving() -> Extras {
    Extras {
        serves_program: true,
        ..Extras::default()
    }
}

/// The worker of one more machine.
fn slot(id: &str) -> Slot {
    Slot {
        worker_id: id.to_owned(),
        token: "mimirw_more".to_owned(),
        key: "k".to_owned(),
    }
}

fn config() -> Config {
    Config {
        enabled: true,
        console_url: "https://mimir.example.com".to_owned(),
        worker_id: WORKER.to_owned(),
        token: "mimirw_abc".to_owned(),
        key: "k".to_owned(),
        ..Config::default()
    }
}

impl Bench {
    fn new() -> Bench {
        let now = Arc::new(Mutex::new(SystemTime::UNIX_EPOCH + 300_000 * HOUR));
        let clock = now.clone();
        let fleet = Fleet::new(Options {
            extras: serving(),
            clock: Arc::new(move || *clock.lock().unwrap()),
            ..Options::default()
        });
        fleet.configure(config());
        Bench {
            fleet,
            cloud: RefCell::default(),
            queue: RefCell::default(),
            now,
        }
    }

    fn wait(&self, time: Duration) {
        *self.now.lock().unwrap() += time;
    }

    async fn step(&self) -> Status {
        self.fleet.step(&self.cloud, &self.queue).await;
        self.fleet.status()
    }

    fn set(&self, wants: usize, online: bool) {
        self.queue.replace(Queue {
            wants,
            online,
            ..Queue::default()
        });
    }

    fn starts(&self) -> usize {
        self.cloud.borrow().starts
    }

    fn stops(&self) -> usize {
        self.cloud.borrow().stopped.len()
    }

    fn exit(&self, id: &str, code: Option<i32>) {
        self.cloud.borrow_mut().exited.insert(id.to_owned(), code);
    }
}

#[kinetio::test]
async fn a_machine_runs_while_work_waits() {
    let b = Bench::new();
    assert_eq!(b.step().await.state, State::Asleep);
    assert_eq!(b.starts(), 0, "nothing waits");
    b.set(1, false);
    b.step().await;
    let status = b.step().await;
    assert_eq!((b.starts(), status.state), (1, State::Starting));
    assert_eq!((status.machine.as_str(), status.machines), ("sb-x", 1));
    b.set(1, true);
    assert_eq!(b.step().await.state, State::Running);
    // It stops itself when idle; with a run waiting again, another starts.
    b.exit("sb-x", Some(0));
    b.set(1, false);
    let status = b.step().await;
    assert_eq!((status.state, status.machine.as_str()), (State::Asleep, ""));
    b.step().await;
    assert_eq!(b.starts(), 2);

    // One that never joins is stopped and counted as failed, and the next
    // try waits.
    b.wait(DEFAULT_CONNECT_TIMEOUT + MINUTE);
    let status = b.step().await;
    assert_eq!((status.state, b.stops()), (State::Failed, 1));
    assert_eq!(
        status.error,
        "the machine didn't join within 15m0s; check that it can reach https://mimir.example.com, and see its logs under Apps on modal.com"
    );
    b.step().await;
    assert_eq!(b.starts(), 2, "tried again at once");
    b.wait(2 * MINUTE);
    b.step().await;
    assert_eq!(b.starts(), 3);

    // One that dies before joining is a failure too.
    b.exit("sb-xxx", Some(1));
    let status = b.step().await;
    assert_eq!(status.state, State::Failed);
    assert!(status.error.contains("exit code 1"), "{}", status.error);

    // Being refused is a failure, with longer waits each time.
    b.cloud.borrow_mut().refuses = Some("no GPUs");
    b.wait(HOUR);
    let status = b.step().await;
    assert_eq!(status.error, "Modal didn't start the machine: no GPUs");
    b.cloud.borrow_mut().refuses = None;
    b.wait(4 * MINUTE - Duration::from_secs(1));
    assert_eq!(b.step().await.state, State::Failed);
    assert_eq!(b.starts(), 3);
    b.wait(Duration::from_secs(1));
    let id = b.step().await.machine;
    assert_eq!((b.starts(), id.as_str()), (4, "sb-xxxx"));

    // Turning it off stops a running machine.
    b.fleet.configure(Config {
        enabled: false,
        ..config()
    });
    assert_eq!(b.step().await.state, State::Off);
    assert_eq!(b.cloud.borrow().stopped.last(), Some(&id));
}

#[kinetio::test]
async fn a_machine_left_running_is_found() {
    let b = Bench::new();
    b.set(1, false);
    b.cloud.borrow_mut().found = Some("sb-old");
    let status = b.step().await;
    assert_eq!((b.starts(), status.machine.as_str()), (0, "sb-old"));
}

/// A console put back from a backup of another leaves that one's machines
/// alone, until a person has it rent.
#[kinetio::test]
async fn a_copy_leaves_the_machines_of_the_console_it_is_of() {
    let b = Bench::new();
    b.cloud.borrow_mut().found = Some("sb-old");
    b.set(1, false);
    let copied = Config {
        enabled: false,
        copied: true,
        ..config()
    };
    // Not even looked for; turned off as usual, it is removed.
    let b = Bench {
        fleet: Fleet::new(Options::default()),
        ..b
    };
    b.fleet.configure(copied.clone());
    assert_eq!(b.step().await.state, State::Off);
    b.fleet.stop(&b.cloud).await.unwrap();
    b.step().await;
    assert_eq!((b.starts(), b.stops()), (0, 0));
    b.fleet.configure(Config {
        enabled: true,
        copied: false,
        ..copied.clone()
    });
    assert_eq!(b.step().await.machine, "sb-old");
    b.fleet.configure(Config {
        copied: false,
        ..copied
    });
    b.step().await;
    assert_eq!((b.starts(), b.stops()), (0, 1));
}

/// A machine that stays when its worker stops, as on RunPod, is removed
/// once the worker has been gone a while, or when it runs too long.
#[kinetio::test]
async fn a_machine_that_stays_is_removed() {
    let on = |provider: &str, gpu: &str| Config {
        provider: provider.to_owned(),
        gpu: gpu.to_owned(),
        ..config()
    };
    let b = Bench::new();
    b.fleet.configure(on("runpod", "NVIDIA L4"));
    b.set(1, false);
    b.step().await;
    b.set(1, true);
    assert_eq!(b.step().await.state, State::Running);
    assert_eq!(b.starts(), 1);
    b.set(0, false);
    b.step().await;
    b.wait(GONE_GRACE / 2);
    b.step().await;
    assert_eq!(b.stops(), 0, "removed before the grace ran out");
    b.wait(GONE_GRACE);
    let status = b.step().await;
    assert_eq!((status.state, status.machine.as_str()), (State::Asleep, ""));
    assert_eq!(b.stops(), 1);

    // Its time runs out while it trains.
    b.set(1, false);
    b.step().await;
    b.set(1, true);
    b.step().await;
    b.wait(7 * HOUR);
    assert_eq!(b.step().await.machine, "");
    assert_eq!(b.stops(), 2);

    // Moving to another provider stops the machine on the old one.
    b.set(1, false);
    b.step().await;
    b.fleet.configure(on("modal", "L4"));
    b.step().await;
    assert_eq!(b.stops(), 3);

    // A provider that stopped the machine has it removed too.
    let b = Bench::new();
    b.set(1, false);
    b.fleet.configure(on("runpod", "NVIDIA L4"));
    b.step().await;
    b.exit("sb-x", None);
    let status = b.step().await;
    assert_eq!((status.state, b.stops()), (State::Failed, 1));
    assert!(status
        .error
        .starts_with("the machine stopped before it joined; "));
}

/// Runs placed on several machines start each of them, up to the most a
/// person allowed.
#[kinetio::test]
async fn several_machines_join_as_workers_of_their_own() {
    let b = Bench::new();
    let three = Config {
        machines: 3,
        more: vec![slot("second-worker"), slot("third-worker")],
        ..config()
    };
    b.fleet.configure(three.clone());
    b.set(2, false);
    let status = b.step().await;
    assert_eq!((b.starts(), status.machines), (2, 2));
    b.set(9, false);
    assert_eq!(b.step().await.machines, 3);
    let workers = [WORKER, "second-worker", "third-worker"];
    assert_eq!(b.cloud.borrow().workers, workers);
    // Fewer are allowed: those past the count stop.
    b.fleet.configure(Config {
        machines: 1,
        ..three
    });
    assert_eq!(b.step().await.machines, 1);
    assert_eq!(b.cloud.borrow().stopped, ["sb-xx", "sb-xxx"]);
    // Stopped by hand, it doesn't start again at once.
    b.fleet.stop(&b.cloud).await.unwrap();
    assert_eq!((b.step().await.machines, b.starts()), (0, 3));
    b.wait(2 * MINUTE);
    assert_eq!((b.step().await.machines, b.starts()), (1, 4));
}

/// No two launchers look after one machine, whatever a provider says of whose
/// it is.
#[kinetio::test]
async fn a_machine_has_one_launcher() {
    let b = Bench::new();
    let three = Config {
        machines: 3,
        more: TOGETHER.map(slot).to_vec(),
        ..config()
    };
    b.cloud.borrow_mut().found = Some("sb-old");
    b.fleet.configure(three.clone());
    let status = b.step().await;
    assert_eq!((status.machines, status.machine.as_str()), (1, "sb-old"));
    // Nor does one that is turned off remove it.
    b.fleet.configure(Config {
        machines: 1,
        ..three
    });
    assert_eq!((b.step().await.machines, b.stops()), (1, 0));
    // It is found again once it is gone and made anew.
    b.fleet.stop(&b.cloud).await.unwrap();
    assert_eq!(b.stops(), 1);
    assert_eq!(b.step().await.machine, "sb-old");
}

/// Every provider takes the names, and no two workers' machines have the
/// same one.
#[test]
fn machines_are_named_apart() {
    let [one, two] = TOGETHER.map(machine_name);
    assert_eq!(one, "mimir-worker-019b2f3e-7c10-7a41-9d0e-5b6c7d8e9f01");
    assert_ne!(one, two);
    assert_eq!(old_name(TOGETHER[0]), old_name(TOGETHER[1]));
    // Google Cloud's rule is the strictest.
    let fits = |c: char| c == '-' || c.is_ascii_lowercase() || c.is_ascii_digit();
    let upper = machine_name(&TOGETHER[1].to_uppercase());
    assert!(two.len() <= 63 && two.chars().all(fits) && upper == two);
}

/// The loop starts a machine when it is kicked, and ends when told to.
#[kinetio::test]
async fn the_loop_wakes_and_stops() {
    struct Shared(Arc<Mutex<usize>>);
    impl Rents for Shared {
        async fn start(&self, _: &Config, _: &Machine) -> Result<String, String> {
            *self.0.lock().unwrap() += 1;
            Ok("m".to_owned())
        }
        async fn exited(&self, _: &Config, _: &str) -> Result<Option<Option<i32>>, String> {
            Ok(None)
        }
        async fn stop(&self, _: &Config, _: &str) -> Result<(), String> {
            Ok(())
        }
        async fn find(&self, _: &Config, _: &str) -> Result<Vec<Found>, String> {
            Ok(Vec::new())
        }
    }
    let fleet = Fleet::new(Options {
        extras: serving(),
        ..Options::default()
    });
    let (starts, stop) = (Arc::new(Mutex::new(0)), Stop::new());
    let (looped, cloud, told) = (fleet.clone(), Shared(starts.clone()), stop.clone());
    let done = kinetio::spawn(async move {
        let queue = RefCell::new(Queue {
            wants: 1,
            ..Queue::default()
        });
        looped.run(cloud, queue, &told).await;
    });
    kinetio::time::sleep(Duration::from_millis(20)).await;
    assert_eq!(*starts.lock().unwrap(), 0, "it isn't set up yet");
    // From another core.
    let other = fleet.clone();
    std::thread::spawn(move || other.configure(config()))
        .join()
        .unwrap();
    kinetio::time::timeout(Duration::from_secs(10), async {
        while fleet.status().state != State::Starting || fleet.status().machine.is_empty() {
            kinetio::time::sleep(Duration::from_millis(2)).await;
        }
    })
    .await
    .unwrap();
    stop.stop(Why::Asked);
    kinetio::time::timeout(Duration::from_secs(10), done)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(*starts.lock().unwrap(), 1);
}

#[test]
fn providers_are_gos() {
    let go = include_str!("../../testdata/gpu-providers.json");
    let go: Vec<Value> = serde_json::from_str(go).unwrap();
    let ours: Vec<Value> = PROVIDERS
        .iter()
        .map(|p| {
            let gpu = |g: &super::Gpu| json!({"ID": g.id, "Label": g.label, "Count": g.count});
            let gpus: Vec<Value> = p.gpus.iter().map(gpu).collect();
            json!({
                "ID": p.id, "Name": p.name, "GPUs": gpus, "DefaultGPU": p.default_gpu,
                "Regions": p.regions, "DefaultRegion": p.default_region,
                "Logs": p.logs, "OwnTimeout": p.own_timeout,
            })
        })
        .collect();
    assert_eq!(ours.len(), go.len());
    for (ours, mut go) in ours.into_iter().zip(go) {
        if go["Regions"].is_null() {
            go["Regions"] = json!([]);
        }
        assert_eq!(ours, go);
    }
}

/// What a config is stored as, what is wrong with it and the machine it
/// starts are Go's.
#[test]
fn configs_are_read() {
    let cases = include_str!("../../testdata/gpu-configs.json");
    let cases: Vec<Value> = serde_json::from_str(cases).unwrap();
    assert_eq!(cases.len(), 55);
    for case in cases {
        let stored = case["config"].as_str().unwrap();
        let given: Config = serde_json::from_str(stored).unwrap();
        assert_eq!(serde_json::to_string(&given).unwrap(), stored);
        let config = given.with_defaults();
        assert_eq!(
            serde_json::to_string(&config).unwrap(),
            case["with_defaults"]
        );
        assert_eq!(
            config.check().err().unwrap_or_default(),
            case["check"],
            "{stored}"
        );
        for (i, name) in [(1, "slot1"), (2, "slot2")] {
            let slot = serde_json::to_value(config.slot(i)).unwrap();
            assert_eq!(slot, case[name], "{stored}");
        }
        let made = Machine::new(&config, &serving());
        let expected = &case["serving"];
        match &made {
            Err(why) => assert_eq!(expected["error"], *why, "{stored}"),
            Ok(m) => {
                assert_eq!(expected["machine"], shown(m), "{stored}");
                assert_eq!(m.name, machine_name(&m.worker_id));
                // Go's gave up at the first failure, for the provider to
                // start it again, ran the worker for as long as it liked,
                // and then only waited.
                let container = m.container_script("leave");
                let (ready, rest) = container.split_once("\n)\nfor try in ").unwrap();
                let (_, worker) = rest.split_once('\n').unwrap();
                let ends = format!("[ $failed = 0 ] && timeout -k 60 {} ", m.timeout.as_secs());
                let worker = worker.strip_prefix(&ends).unwrap();
                let container = format!(
                    "{}\nset +e\n{}",
                    ready.strip_prefix("ready() (\n").unwrap(),
                    worker.replacen("\nleave\n", "\n", 1)
                );
                for (name, script) in [
                    ("script", m.script()),
                    ("container", container),
                    ("vm", m.vm_script()),
                ] {
                    if let Some(go) = expected[name].as_str() {
                        assert_eq!(script, go);
                    }
                }
            }
        }
        // Where the console can't hand out its own program.
        let not_serving = Machine::new(&config, &Extras::default());
        match case.get("not_serving") {
            Some(why) => assert_eq!(not_serving.unwrap_err(), why.as_str().unwrap()),
            None => assert_eq!(not_serving, made),
        }
    }
}

/// A machine as Go's test wrote it down, under the name it had there.
fn shown(m: &Machine) -> Value {
    json!({
        "worker_id": m.worker_id, "name": old_name(&m.worker_id), "gpu": m.gpu, "gpus": m.gpus,
        "region": m.region, "cpu": m.cpu, "memory": m.memory_mib,
        "timeout": m.timeout.as_secs(), "env": m.env, "secrets": m.secrets,
    })
}

/// A machine that sends traces says which service it is, and one whose
/// token names the console's key checks it.
#[test]
fn a_machine_gets_what_the_console_adds() {
    let mut extras = serving();
    extras.env.insert(
        "OTEL_EXPORTER_OTLP_ENDPOINT".to_owned(),
        "https://t".to_owned(),
    );
    extras
        .secrets
        .insert("OTEL_EXPORTER_OTLP_HEADERS".to_owned(), "k=v".to_owned());
    let mut config = config().with_defaults();
    config.token = "mimirw_abc.AAECAwQFBgcICQoLDA0ODxAREhMUFRYXGBkaGxwdHh8".to_owned();
    let m = Machine::new(&config, &extras).unwrap();
    assert_eq!(m.env["OTEL_SERVICE_NAME"], "mimir-rented-gpu");
    assert_eq!(m.secrets["OTEL_EXPORTER_OTLP_HEADERS"], "k=v");
    assert_eq!(m.secrets["MIMIR_WORKER_SECRET"], "mimirw_abc");
    assert!(m.setup.contains(" -k --pinnedpubkey sha256//AAECAwQFBgcICQoLDA0ODxAREhMUFRYXGBkaGxwdHh8= 'https://mimir.example.com/api/workers/program'"));
    config.token = "mimirw_abc.***".to_owned();
    assert_eq!(
        Machine::new(&config, &extras).unwrap_err(),
        "the GPU's worker token is damaged; turn renting a GPU off and on again"
    );
}

#[kinetio::test]
async fn an_unknown_provider_is_refused() {
    let clouds = Clouds::new().unwrap();
    let config = Config {
        provider: "azure".to_owned(),
        ..Config::default()
    };
    let said = clouds.find(&config, WORKER).await.unwrap_err();
    assert_eq!(said, "this console can't rent from \"azure\"");
}
