// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! No machine is lost, or paid for beside another, at a provider that fails
//! halfway, keeps what it was asked to remove or can't be reached.

use super::super::machine::names;
use super::*;

/// One machine at the provider.
struct Machine {
    id: String,
    provider: String,
    worker: String,
    name: String,
}

/// A provider whose machines run until they are removed.
#[derive(Default)]
struct Yard {
    runs: Vec<Machine>,
    made: usize,
    /// It knows machines by their names alone.
    by_name: bool,
    /// The next question for this worker's machine fails.
    misses: Option<&'static str>,
    /// A machine is made, but the call for it fails with this.
    fails: Option<&'static str>,
    /// It removes nothing, and says this.
    keeps: Option<&'static str>,
    /// Questions about machines fail with this.
    silent: Option<&'static str>,
    /// The only key it removes machines for, if it minds.
    key: Option<&'static str>,
    /// How often it was asked for a machine, and to remove one.
    finds: usize,
    stops: usize,
    /// Someone stops this fleet while a machine is being made.
    halted: Option<Fleet>,
}

impl Rents for RefCell<Yard> {
    async fn start(&self, config: &Config, m: &super::Machine) -> Result<String, String> {
        let halted = self.borrow().halted.clone();
        if let Some(fleet) = halted {
            fleet.stop(self).await.unwrap();
        }
        let mut yard = self.borrow_mut();
        yard.made += 1;
        let id = format!("m{}", yard.made);
        yard.runs.push(Machine {
            id: id.clone(),
            provider: config.provider.clone(),
            worker: m.worker_id.clone(),
            name: m.name.clone(),
        });
        yard.fails.map_or(Ok(id), |why| Err(why.to_owned()))
    }

    async fn exited(&self, _: &Config, id: &str) -> Result<Option<Option<i32>>, String> {
        let yard = self.borrow();
        let runs = yard.runs.iter().any(|m| m.id == id);
        yard.silent
            .map_or(Ok((!runs).then_some(None)), |why| Err(why.to_owned()))
    }

    async fn stop(&self, config: &Config, id: &str) -> Result<(), String> {
        let mut yard = self.borrow_mut();
        yard.stops += 1;
        if yard.key.is_some_and(|key| key != config.token_secret) {
            return Err("wrong key".to_owned());
        }
        if let Some(why) = yard.keeps {
            return Err(why.to_owned());
        }
        yard.runs.retain(|m| m.id != id);
        Ok(())
    }

    async fn find(&self, config: &Config, worker: &str) -> Result<Vec<Found>, String> {
        let mut yard = self.borrow_mut();
        yard.finds += 1;
        if yard.misses.take_if(|missed| *missed == worker).is_some() {
            return Err("ask again".to_owned());
        }
        if let Some(why) = yard.silent {
            return Err(why.to_owned());
        }
        let here = yard.runs.iter().filter(|m| m.provider == config.provider);
        if !yard.by_name {
            let ours = here.filter(|m| m.worker == worker);
            return Ok(ours.map(|m| Found::sure(&*m.id)).collect());
        }
        let here: Vec<&Machine> = here.collect();
        let named = names(worker).into_iter().flat_map(|(name, shared)| {
            let ours = here.iter().filter(move |m| m.name == name);
            ours.map(move |m| Found {
                id: m.id.clone(),
                shared,
            })
        });
        Ok(named.collect())
    }
}

/// A fleet that rents there.
struct Site {
    fleet: Fleet,
    yard: RefCell<Yard>,
    queue: RefCell<Queue>,
    now: Arc<Mutex<SystemTime>>,
}

impl Site {
    /// One whose machines run already, each for a worker, from before the
    /// server restarted.
    fn with(config: Config, before: &[(&str, &str)]) -> Site {
        let Bench { fleet, now, .. } = Bench::new();
        fleet.configure(config);
        let runs = before.iter().map(|(id, worker)| Machine {
            id: (*id).to_owned(),
            provider: "modal".to_owned(),
            worker: (*worker).to_owned(),
            name: machine_name(worker),
        });
        let yard = Yard {
            runs: runs.collect(),
            ..Yard::default()
        };
        Site {
            fleet,
            yard: RefCell::new(yard),
            queue: RefCell::default(),
            now,
        }
    }

    fn new() -> Site {
        Site::with(config(), &[])
    }

    /// The next look, `later`.
    async fn step(&self, later: Duration) -> Status {
        *self.now.lock().unwrap() += later;
        self.fleet.step(&self.yard, &self.queue).await;
        self.fleet.status()
    }

    fn set(&self, wants: usize, online: bool) {
        let mut queue = self.queue.borrow_mut();
        (queue.wants, queue.online, queue.only) = (wants, online, None);
    }

    /// Has only this worker online.
    fn only(&self, wants: usize, worker: &'static str) {
        self.set(wants, false);
        self.queue.borrow_mut().only = Some(worker);
    }

    /// The machines that are paid for.
    fn runs(&self) -> Vec<String> {
        self.yard
            .borrow()
            .runs
            .iter()
            .map(|m| m.id.clone())
            .collect()
    }
}

const NOW: Duration = Duration::ZERO;

fn off() -> Config {
    Config {
        enabled: false,
        ..config()
    }
}

/// A start may fail although the machine was made, such as when the answer
/// never came.
#[kinetio::test]
async fn a_start_that_seemed_to_fail_is_looked_for() {
    let s = Site::new();
    s.set(1, false);
    s.yard.borrow_mut().fails = Some("no answer");
    let status = s.step(NOW).await;
    assert_eq!(status.error, "Modal didn't start the machine: no answer");
    // None is started while the provider can't say whether one runs.
    s.yard.borrow_mut().silent = Some("it is down");
    let status = s.step(MINUTE).await;
    assert_eq!(status.error, "couldn't reach Modal: it is down");
    assert_eq!(status.stuck, "", "it was asked once");
    let status = s.step(HOUR).await;
    assert_eq!(
        status.stuck,
        "mimir-worker-0b9e6c3a-1111-4222-8333-944445555666 on Modal, if it started: couldn't reach Modal: it is down"
    );
    assert_eq!(s.yard.borrow().made, 1, "another was started beside it");
    // Nobody is told that it is stopped.
    let said = s.fleet.stop(&s.yard).await.unwrap_err();
    assert_eq!(said, "couldn't reach Modal: it is down");
    // It is followed once it is found.
    *s.yard.borrow_mut() = Yard {
        fails: None,
        silent: None,
        ..s.yard.take()
    };
    let status = s.step(HOUR).await;
    assert_eq!((status.state, &*status.machine), (State::Starting, "m1"));
    assert_eq!((status.stuck.as_str(), s.yard.borrow().made), ("", 1));

    // Nor is it lost when machines are rented elsewhere from then on.
    let s = Site::new();
    s.set(1, false);
    s.yard.borrow_mut().fails = Some("no answer");
    s.step(NOW).await;
    s.yard.borrow_mut().fails = None;
    s.fleet.configure(Config {
        provider: "runpod".to_owned(),
        gpu: "NVIDIA L4".to_owned(),
        ..config()
    });
    // Its provider has the time to list it.
    s.step(NOW).await;
    assert_eq!(s.runs(), ["m1", "m2"]);
    s.step(MINUTE).await;
    assert_eq!(s.runs(), ["m2"]);
}

#[kinetio::test]
async fn a_machine_that_cant_be_removed_is_tried_again() {
    let s = Site::new();
    s.set(1, false);
    s.step(NOW).await;
    s.yard.borrow_mut().keeps = Some("try later");
    let status = s.step(DEFAULT_CONNECT_TIMEOUT + MINUTE).await;
    assert!(status.error.starts_with("the machine didn't join"));
    assert_eq!((status.stuck.as_str(), s.yard.borrow().stops), ("", 1));
    // It waits longer each time, and nothing is rented beside it.
    for (later, stops) in [(1, 2), (1, 2), (1, 3), (3, 3), (1, 4), (7, 4), (1, 5)] {
        let status = s.step(later * MINUTE).await;
        assert_eq!(status.stuck, "m1 on Modal: try later");
        assert_eq!(s.yard.borrow().stops, stops);
    }
    // Nor does one stopped by hand get lost.
    let said = s.fleet.stop(&s.yard).await.unwrap_err();
    assert_eq!((said.as_str(), s.yard.borrow().stops), ("try later", 6));
    assert_eq!((s.runs().len(), s.yard.borrow().made), (1, 1));
    s.yard.borrow_mut().keeps = None;
    assert_eq!(s.step(HOUR).await.stuck, "");
    assert_eq!(s.runs(), [""; 0]);
    s.step(NOW).await;
    assert_eq!(s.runs(), ["m2"], "it goes on renting");

    // A key that was replaced removes what the one before it started.
    let secret = |key: &str, enabled| Config {
        token_id: "ak".to_owned(),
        token_secret: key.to_owned(),
        enabled,
        ..config()
    };
    let s = Site::with(secret("old", true), &[]);
    s.set(1, false);
    s.step(NOW).await;
    s.yard.borrow_mut().key = Some("new");
    s.fleet.configure(secret("new", false));
    s.step(NOW).await;
    assert_eq!(s.runs(), [""; 0]);
}

/// Without its worker nobody would know a machine again.
#[kinetio::test]
async fn a_machine_goes_when_its_worker_does() {
    let two = |more| Config {
        machines: 2,
        more: vec![more],
        ..config()
    };
    let s = Site::with(two(slot("second-worker")), &[]);
    s.set(2, false);
    s.step(NOW).await;
    assert_eq!(s.runs(), ["m1", "m2"]);
    s.fleet.configure(two(Slot::default()));
    s.step(NOW).await;
    assert_eq!(s.runs(), ["m1"]);
    s.fleet.configure(Config {
        worker_id: String::new(),
        token: String::new(),
        key: String::new(),
        ..off()
    });
    assert_eq!(s.step(NOW).await.state, State::Off);
    assert_eq!(s.runs(), [""; 0]);
    let told = [
        ("second-worker".to_owned(), None),
        (WORKER.to_owned(), None),
    ];
    assert_eq!(s.queue.borrow().left, told);
}

/// The server may have restarted with other settings than it had.
#[kinetio::test]
async fn a_machine_from_before_is_found_though_it_isnt_wanted() {
    let s = Site::with(off(), &[("old", WORKER)]);
    s.yard.borrow_mut().silent = Some("it is down");
    assert_eq!(s.step(NOW).await.state, State::Off);
    assert_eq!(s.step(MINUTE / 2).await.state, State::Off);
    assert_eq!(s.yard.borrow().finds, 1, "asked again at once");
    s.yard.borrow_mut().silent = None;
    assert_eq!(s.step(MINUTE).await.state, State::Off);
    assert_eq!(s.runs(), [""; 0]);

    // Fewer are rented now.
    let more = ["second-worker", "third-worker"].map(|id| Slot {
        worker_id: id.to_owned(),
        ..Slot::default()
    });
    let one = Config {
        more: more.to_vec(),
        ..config()
    };
    let s = Site::with(one, &[("old", "third-worker")]);
    s.step(NOW).await;
    assert_eq!(s.runs(), [""; 0]);

    // A key that no longer works isn't tried for ever.
    let s = Site::with(off(), &[]);
    s.yard.borrow_mut().silent = Some("no such key");
    for _ in 0..50 {
        s.step(HOUR).await;
    }
    assert!((2..10).contains(&s.yard.borrow().finds));
}

/// A machine ends at its hours by itself, so its runs end before that, and
/// it goes even if the provider can't say how it is.
#[kinetio::test]
async fn a_machine_goes_before_its_hours_are_up() {
    let s = Site::new();
    s.set(1, false);
    s.step(NOW).await;
    s.set(1, true);
    s.yard.borrow_mut().silent = Some("it is down");
    assert_eq!(s.step(6 * HOUR - 6 * MINUTE).await.state, State::Running);
    assert_eq!((s.runs().len(), s.queue.borrow().left.len()), (1, 0));
    assert_eq!(s.step(2 * MINUTE).await.state, State::Asleep);
    assert_eq!(s.runs(), [""; 0]);
    let told = [(WORKER.to_owned(), Some(6 * HOUR))];
    assert_eq!(s.queue.borrow().left, told);
}

/// Someone may stop a machine that is still being made.
#[kinetio::test]
async fn a_machine_is_stopped_while_it_starts() {
    let s = Site::new();
    s.set(1, false);
    s.yard.borrow_mut().halted = Some(s.fleet.clone());
    assert_eq!(s.step(NOW).await.state, State::Asleep);
    s.step(NOW).await;
    assert_eq!((s.runs().len(), s.yard.borrow().made), (0, 1));
}

/// Two machines for workers that were made in the same second, at a provider
/// that knows them by name.
fn twins(machines: i64, before: &[(&str, &str)]) -> Site {
    let config = Config {
        machines,
        worker_id: TOGETHER[0].to_owned(),
        more: vec![slot(TOGETHER[1])],
        ..config()
    };
    let s = Site::with(config, before);
    s.yard.borrow_mut().by_name = true;
    s
}

/// The runs of one worker end first: its machine goes, and the other's, with
/// a name as good as the same, is left alone.
#[kinetio::test]
async fn machines_made_at_the_same_time_are_told_apart() {
    let s = twins(2, &[]);
    s.set(2, false);
    s.step(NOW).await;
    assert_eq!(s.runs(), ["m1", "m2"]);
    // The second stopped by itself, and its launcher looks whether another
    // runs there.
    s.set(0, true);
    s.step(MINUTE).await;
    s.yard.borrow_mut().runs.truncate(1);
    for _ in 0..3 {
        assert_eq!(s.step(MINUTE).await.machines, 1);
    }
    assert_eq!(
        (s.runs(), s.yard.borrow().stops),
        (vec!["m1".to_owned()], 0)
    );
    // Nor is it taken for one that a start which failed made after all.
    s.only(2, TOGETHER[0]);
    s.yard.borrow_mut().fails = Some("no answer");
    s.step(MINUTE).await;
    s.yard.borrow_mut().runs.truncate(1);
    s.yard.borrow_mut().fails = None;
    s.only(0, TOGETHER[0]);
    for _ in 0..3 {
        assert_eq!(s.step(MINUTE).await.machines, 1);
    }
    assert_eq!(
        (s.runs(), s.yard.borrow().stops),
        (vec!["m1".to_owned()], 0)
    );
}

/// After a restart each is found again, and one machine less removes the
/// one of the worker that is turned off.
#[kinetio::test]
async fn machines_made_at_the_same_time_are_found_again() {
    let before = [("b", TOGETHER[1]), ("a", TOGETHER[0])];
    let s = twins(2, &before);
    s.set(2, true);
    assert_eq!(s.step(NOW).await.machines, 2);
    assert_eq!((s.runs().len(), s.yard.borrow().made), (2, 0));
    let s = twins(1, &before);
    s.set(2, true);
    assert_eq!(s.step(NOW).await.machine, "a");
    assert_eq!(s.runs(), ["a"]);
}

/// Machines that an earlier version rented have names that several workers
/// share, so nobody knows which is whose.
fn renamed(mut s: Site) -> Site {
    for machine in &mut s.yard.get_mut().runs {
        machine.name = old_name(&machine.worker);
    }
    s
}

/// Each launcher goes on with one of them, and none is lost while the worker
/// on it learns.
#[kinetio::test]
async fn machines_with_the_old_name_are_followed() {
    let before = [("b", TOGETHER[1]), ("a", TOGETHER[0])];
    let s = renamed(twins(2, &before));
    // Only the second worker is there, on the machine that the first
    // launcher took.
    s.only(2, TOGETHER[1]);
    let status = s.step(NOW).await;
    assert_eq!((status.machines, status.machine.as_str()), (2, "b"));
    s.step(DEFAULT_CONNECT_TIMEOUT + MINUTE).await;
    assert_eq!((s.runs().len(), s.yard.borrow().made), (2, 0));
    // Once no worker is left on them they go, both.
    s.set(0, false);
    s.step(NOW).await;
    s.step(GONE_GRACE + MINUTE).await;
    assert_eq!(s.runs(), [""; 0]);
    // From then on each is known by its own name.
    s.set(2, false);
    for _ in 0..3 {
        s.step(MINUTE).await;
    }
    assert_eq!((s.runs().len(), s.yard.borrow().made), (2, 2));
}

/// One that is turned off removes none that the other goes on with, whichever
/// looks first, and leaves none behind.
#[kinetio::test]
async fn machines_with_the_old_name_go_when_nobody_wants_them() {
    let before = [("a", TOGETHER[0]), ("b", TOGETHER[1])];
    for misses in [None, Some(TOGETHER[0])] {
        for (before, stops) in [(&before[..1], 0), (&before[..], 1)] {
            let s = renamed(twins(1, before));
            s.set(1, true);
            s.yard.borrow_mut().misses = misses;
            for _ in 0..4 {
                s.step(MINUTE).await;
            }
            assert_eq!((s.runs().len(), s.yard.borrow().stops), (1, stops));
            assert_eq!((s.fleet.status().machines, s.yard.borrow().made), (1, 0));
        }
    }
    // With renting turned off all go.
    let s = renamed(twins(2, &before));
    s.fleet.configure(Config {
        enabled: false,
        ..s.fleet.config()
    });
    s.step(NOW).await;
    s.step(MINUTE).await;
    assert_eq!(s.runs(), [""; 0]);
}
