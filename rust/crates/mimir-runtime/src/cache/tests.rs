// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

#![allow(clippy::unwrap_used, clippy::panic)]

use std::sync::atomic::{AtomicBool, AtomicUsize};
use std::sync::mpsc;
use std::thread;
use std::time::Duration;

use super::*;
use crate::batch::Rows;

/// A model that answers each number with its double, and counts itself
/// among those in memory.
struct Double {
    alive: Arc<AtomicUsize>,
    /// Told when a run starts, and waited for before it ends.
    held: Option<Gates>,
}

type Gates = (Mutex<mpsc::Sender<()>>, Mutex<mpsc::Receiver<()>>);

impl Double {
    fn new(alive: &Arc<AtomicUsize>) -> Double {
        alive.fetch_add(1, Ordering::SeqCst);
        Double {
            alive: Arc::clone(alive),
            held: None,
        }
    }
}

impl Drop for Double {
    fn drop(&mut self) {
        self.alive.fetch_sub(1, Ordering::SeqCst);
    }
}

impl Rows for Double {
    fn engine(&self) -> &'static str {
        "mimir"
    }

    fn run(&self, x: &[f32], _: usize, _: &AtomicBool) -> Result<Vec<f32>> {
        if let Some((started, end)) = &self.held {
            lock(started).send(()).unwrap();
            lock(end).recv().unwrap();
        }
        Ok(x.iter().map(|v| 2.0 * v).collect())
    }
}

/// Loads models of any size and counts them.
#[derive(Clone, Default)]
struct Shelf {
    cache: Cache,
    alive: Arc<AtomicUsize>,
    loads: Arc<Mutex<HashMap<String, usize>>>,
}

impl Shelf {
    fn holding(limit: u64) -> Shelf {
        Shelf {
            cache: Cache::new(limit),
            ..Shelf::default()
        }
    }

    fn get(&self, id: &str, version: &str, size: usize) -> Result<Arc<Entry>> {
        self.get_with(id, version, &|| {
            *lock(&self.loads).entry(id.to_owned()).or_default() += 1;
            in_memory(&vec![0; size])
        })
    }

    fn get_with(&self, id: &str, version: &str, load: Loader<'_>) -> Result<Arc<Entry>> {
        self.cache.get(&Cancel::new(), id, version, load, &|_| {
            ("built", self.double())
        })
    }

    fn double(&self) -> Result<Loaded> {
        let rows = Box::new(Double::new(&self.alive));
        let shared = Arc::clone(&self.cache.0.shared);
        Ok(Loaded::Rows(Batcher::new(rows, shared)))
    }

    fn loads(&self, id: &str) -> usize {
        lock(&self.loads).get(id).copied().unwrap_or(0)
    }

    fn alive(&self) -> usize {
        self.alive.load(Ordering::SeqCst)
    }
}

/// Waits until done says so, but not for ever.
fn until(done: impl Fn() -> bool) {
    let start = Instant::now();
    while !done() {
        assert!(start.elapsed() < Duration::from_secs(20), "it never came");
        thread::sleep(Duration::from_millis(1));
    }
}

/// A model retrained in place keeps its id, so another version is loaded
/// rather than the old one asked.
#[test]
fn a_new_version_is_loaded() {
    let s = Shelf::default();
    let a = s.get("m", "v1", 10).unwrap();
    assert!(Arc::ptr_eq(&a, &s.get("m", "v1", 10).unwrap()));
    let b = s.get("m", "v2", 20).unwrap();
    assert!(!Arc::ptr_eq(&a, &b));
    // The new version's bytes replace the old one's.
    assert_eq!(s.cache.used(), (20, 1));
    drop(a);
    assert_eq!(s.alive(), 1);
    s.cache.forget("m");
    assert_eq!(s.cache.used(), (0, 0));
    assert!(!Arc::ptr_eq(&b, &s.get("m", "v2", 20).unwrap()));
}

#[test]
fn the_least_used_go_first() {
    let s = Shelf::holding(100);
    let get = |id, size| drop(s.get(id, "v1", size).unwrap());
    get("a", 40);
    get("b", 40);
    assert_eq!(s.cache.used(), (80, 2));
    get("a", 40); // a is now the most recently used
    get("c", 40); // over the limit: b goes, not a
    assert_eq!(s.cache.used(), (80, 2));
    assert_eq!((s.loads("a"), s.loads("b"), s.loads("c")), (1, 1, 1));
    get("b", 40); // gone, so loaded again; a goes now
    assert_eq!(s.loads("b"), 2);
    get("c", 40);
    assert_eq!(s.loads("c"), 1);
    assert_eq!(s.cache.used(), (80, 2));

    // One model over the whole limit still stays, alone.
    get("big", 150);
    get("big", 150);
    assert_eq!((s.cache.used(), s.loads("big")), ((150, 1), 1));
    assert_eq!(s.alive(), 1);

    // Lowering the limit drops what no longer fits, but not the last one.
    s.cache.set_limit(0);
    get("x", 10);
    assert_eq!(s.cache.used(), (160, 2));
    s.cache.set_limit(50);
    assert_eq!(s.cache.used(), (10, 1));
}

#[test]
fn shedding_keeps_the_last_ones_used() {
    let s = Shelf::default();
    for id in ["a", "b", "c", "d"] {
        s.get(id, "v1", 10).unwrap();
    }
    assert_eq!(s.cache.shed(20), 20);
    assert_eq!((s.cache.used(), s.alive()), ((20, 2), 2));
    assert!(s.cache.find("c", "v1").is_some());
    assert!(s.cache.find("d", "v1").is_some());
    assert_eq!(s.cache.shed(0), 10);
    assert_eq!(s.cache.used(), (10, 1));
    assert!(s.cache.find("d", "v1").is_some());
    assert_eq!(s.cache.shed(0), 0);
}

/// While the gate says no, no model is loaded, those loaded keep
/// answering, and the next request after it says yes loads.
#[test]
fn a_closed_gate_keeps_new_models_out() {
    let s = Shelf::default();
    s.get("loaded", "v1", 10).unwrap();
    let open = Arc::new(AtomicBool::new(false));
    let is_open = Arc::clone(&open);
    s.cache
        .set_gate(Arc::new(move || match is_open.load(Ordering::SeqCst) {
            true => Ok(()),
            false => Err(Error::LowMemory(" (7.9 GiB of 8.0 GiB in use)".into())),
        }));
    s.get("loaded", "v1", 10).unwrap();
    let e = s.get("new", "v1", 10).err().unwrap();
    assert!(matches!(e, Error::LowMemory(_)), "{e}");
    assert_eq!((s.loads("new"), s.cache.used()), (0, (10, 1)));
    open.store(true, Ordering::SeqCst);
    s.get("new", "v1", 10).unwrap();
    assert_eq!(s.cache.used(), (20, 2));
}

/// A load that panics or fails fails its requests and leaves the cache to
/// try again, whether the file, the model or the gate is to blame.
#[test]
fn a_load_that_breaks_is_tried_again() {
    let s = Shelf::default();
    let none = Cancel::new();
    let panics = |_: &Map| -> (&'static str, Result<Loaded>) { panic!("bad file") };
    let e = s.cache.get(&none, "m", "v1", &|| in_memory(b"m"), &panics);
    assert!(matches!(e, Err(Error::Panicked { .. })));
    let e = s.get_with("m", "v1", &|| panic!("no file"));
    assert!(matches!(e, Err(Error::Panicked { .. })));
    let e = s.get_with("m", "v1", &|| Err(Error::Other("no such file".into())));
    assert_eq!(e.err(), Some(Error::Other("no such file".into())));
    s.cache.set_gate(Arc::new(|| panic!("a broken gate")));
    let e = s.get("m", "v1", 10);
    assert!(matches!(e, Err(Error::Panicked { .. })));
    s.cache.set_gate(Arc::new(|| Ok(())));
    s.get("m", "v1", 10).unwrap();
    assert_eq!(s.cache.used(), (10, 1));
}

/// However many ask for a model at once, one loads it and all get that
/// one; when it fails, all are told, and nobody waits for ever.
#[test]
fn one_loads_for_all() {
    let s = Shelf::default();
    for round in 0..20 {
        let fails = round % 2 == 1;
        let id = format!("m{round}");
        let begun = std::sync::Barrier::new(12);
        let got: Vec<Result<Arc<Entry>>> = thread::scope(|t| {
            let ask = || {
                begun.wait();
                s.get_with(&id, "v1", &|| {
                    *lock(&s.loads).entry(id.clone()).or_default() += 1;
                    thread::sleep(Duration::from_millis(5));
                    match fails {
                        true => Err(Error::Other("no such file".into())),
                        false => in_memory(b"0123456789"),
                    }
                })
            };
            let all: Vec<_> = (0..12).map(|_| t.spawn(ask)).collect();
            all.into_iter().map(|t| t.join().unwrap()).collect()
        });
        if fails {
            assert!(got.iter().all(Result::is_err));
            assert!(s.cache.find(&id, "v1").is_none());
        } else {
            assert_eq!(s.loads(&id), 1);
            let first = got[0].as_ref().unwrap();
            assert!(got.iter().flatten().all(|e| Arc::ptr_eq(e, first)));
            assert_eq!(got.iter().flatten().count(), 12);
        }
    }
    assert_eq!(s.cache.used(), (100, 10));
    assert!(lock(&s.cache.0.models).pending.is_empty());
}

/// While a new version loads, the old one answers, and who waits for the
/// new one may give up. The switch happens once it is in.
#[test]
fn the_old_version_answers_while_the_new_loads() {
    let s = Shelf::default();
    let v1 = s.get("m", "v1", 10).unwrap();
    let (started, on_start) = mpsc::channel();
    let (finish, on_finish) = mpsc::channel::<()>();
    let loading = {
        let s = s.clone();
        thread::spawn(move || {
            s.get_with("m", "v2", &|| {
                started.send(()).unwrap();
                on_finish.recv().unwrap();
                in_memory(&[0; 20])
            })
        })
    };
    on_start.recv().unwrap();
    assert!(Arc::ptr_eq(&v1, &s.get("m", "v1", 10).unwrap()));
    assert_eq!(s.cache.used(), (10, 1));
    let soon = Cancel::until(Instant::now() + Duration::from_millis(20));
    let wait = s
        .cache
        .get(&soon, "m", "v2", &|| panic!("loaded twice"), &|_| {
            ("built", s.double())
        });
    assert_eq!(wait.err(), Some(Error::DeadlineExceeded));
    finish.send(()).unwrap();
    let v2 = loading.join().unwrap().unwrap();
    assert!(Arc::ptr_eq(&v2, &s.get("m", "v2", 20).unwrap()));
    assert_eq!(s.cache.used(), (20, 1));
    assert!(lock(&s.cache.0.models).pending.is_empty());
}

/// Forgetting a model while it loads leaves the load alone: it serves the
/// request that began it, and goes once that lets go.
#[test]
fn a_model_forgotten_while_it_loads_is_not_kept() {
    let s = Shelf::default();
    let e = s
        .get_with("m", "v1", &|| {
            s.cache.forget("m");
            in_memory(&[0; 10])
        })
        .unwrap();
    assert_eq!((s.alive(), s.cache.used()), (1, (0, 0)));
    assert!(s.cache.find("m", "v1").is_none());
    assert_eq!(
        e.rows().unwrap().answer(vec![4.0], &Cancel::new()),
        Ok(vec![8.0])
    );
    drop(e);
    assert_eq!(s.alive(), 0);
}

/// A model dropped from the cache goes once nothing runs it: not while a
/// batch of it runs, even one whose asker has gone.
#[test]
fn a_dropped_model_goes_after_its_last_run() {
    let s = Shelf::default();
    let (started, on_start) = mpsc::channel();
    let (finish, on_finish) = mpsc::channel();
    let gates = Mutex::new(Some((Mutex::new(started), Mutex::new(on_finish))));
    let e = s
        .cache
        .get(&Cancel::new(), "m", "v1", &|| in_memory(b"m"), &|_| {
            let mut rows = Double::new(&s.alive);
            rows.held = lock(&gates).take();
            let shared = Arc::clone(&s.cache.0.shared);
            (
                "built",
                Ok(Loaded::Rows(Batcher::new(Box::new(rows), shared))),
            )
        });
    let e = e.unwrap();
    let cancel = Cancel::new();
    let reply = e.rows().unwrap().ask(vec![1.0], &cancel).unwrap();
    drop(e);
    on_start.recv().unwrap();
    cancel.cancel(); // the asker gives up while its question runs
    assert_eq!(reply.wait(), Err(Error::Cancelled));
    s.cache.forget("m");
    assert_eq!(s.cache.used(), (0, 0));
    assert_eq!(s.alive(), 1, "gone while it ran");
    finish.send(()).unwrap();
    until(|| s.alive() == 0);
}

/// Many threads ask for more models than fit while others forget, shed,
/// retrain and give up. Every answer is right, the cache keeps to its
/// limit, and in the end only what it holds is in memory.
#[test]
fn it_holds_up_when_everything_happens_at_once() {
    let s = Shelf::holding(100);
    let answered = AtomicUsize::new(0);
    thread::scope(|t| {
        for n in 0..8usize {
            let (s, answered) = (&s, &answered);
            t.spawn(move || {
                for i in 0..400 {
                    let id = format!("m{}", (i * 7 + n * 3) % 9);
                    let version = if i % 50 < 40 { "v1" } else { "v2" };
                    let e = s.get(&id, version, 20).unwrap();
                    let cancel = Cancel::new();
                    if i % 11 == 0 {
                        cancel.cancel();
                    }
                    let x = (n * 1000 + i) as f32;
                    match e.rows().unwrap().answer(vec![x], &cancel) {
                        Ok(got) => {
                            assert_eq!(got, [2.0 * x]);
                            answered.fetch_add(1, Ordering::Relaxed);
                        }
                        Err(e) => assert_eq!((e, i % 11), (Error::Cancelled, 0)),
                    }
                    let (bytes, models) = s.cache.used();
                    assert_eq!(bytes, 20 * models as u64);
                    assert!(bytes <= 100, "{bytes} bytes");
                }
            });
        }
        t.spawn(|| {
            for i in 0..200 {
                match i % 3 {
                    0 => s.cache.forget(&format!("m{}", i % 9)),
                    1 => drop(s.cache.shed(40)),
                    _ => s.cache.set_batching(Batching {
                        max: 1 + i % 8,
                        wait: Duration::ZERO,
                    }),
                }
                thread::sleep(Duration::from_millis(1));
            }
        });
    });
    assert_eq!(answered.load(Ordering::Relaxed), 8 * (400 - 37));
    until(|| s.alive() == s.cache.used().1);
}

/// What the system says this process has mapped of the file at `path`.
#[cfg(target_os = "linux")]
fn in_the_map(path: &std::path::Path) -> bool {
    let maps = std::fs::read_to_string("/proc/self/maps").unwrap();
    maps.contains(path.to_str().unwrap())
}

#[test]
#[cfg(target_os = "linux")]
fn a_large_file_is_mapped_and_a_small_one_read() {
    let dir = std::env::temp_dir().join(format!("mimir-rs-mapped-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let write = |name: &str, size: usize, fill: u8| {
        let path = dir.join(name);
        std::fs::write(&path, vec![fill; size]).unwrap();
        path
    };
    let large = usize::try_from(MAPPED_FROM).unwrap();
    let path = write("large.mim", large, 7);
    let map = open_weights(&path).unwrap();
    assert!(in_the_map(&path));
    assert_eq!(map.len(), large);
    // A newer file in its place, or none, leaves the one in use as it was.
    std::fs::rename(write("newer.mim", large, 8), &path).unwrap();
    assert!(map.bytes().iter().all(|b| *b == 7));
    assert_eq!(open_weights(&path).unwrap().bytes()[0], 8);
    std::fs::remove_file(&path).unwrap();
    assert!(map.bytes().iter().all(|b| *b == 7));
    drop(map);

    let path = write("small.mim", large - 1, 7);
    let map = open_weights(&path).unwrap();
    assert!(!in_the_map(&path));
    assert_eq!(map.bytes(), vec![7; large - 1]);
    let e = open_weights(&dir.join("none.mim")).unwrap_err().to_string();
    assert!(e.starts_with("open ") && e.contains("none.mim"), "{e}");
    std::fs::remove_dir_all(dir).unwrap();
}
