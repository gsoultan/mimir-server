// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! What gives way as memory runs short, so that the server slows down rather
//! than run out: loaded models are let go, and so are the ids that results
//! were looked up by, the lists that solutions read and the collections that
//! were searched; no more models are loaded, computations take smaller
//! pieces, and the owners are told. Uploads are turned away by
//! [`crate::uploads::Gate`].
//!
//! Something that needs a lot at once, as a run does on its way to a worker,
//! may find no room long before that, while most of what is in use is only
//! kept for later. Then that much of it makes way.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use mimir_os::{cpus, heap};
use mimir_runtime::Cache;

use crate::alerts::Notifier;
use crate::background::{Kick, Stop};
use crate::documents::index::Indexes;
use crate::log;
use crate::memguard::{format_bytes, Guard, Level, LowMemory};
use crate::solutions::{lookup, shared};

/// The least time between two alerts.
const ALERT_EVERY: Duration = Duration::from_secs(60 * 60);

/// Has `cache`, `indexes` and the computations of this process give way as
/// `memory` says: the models used least are let go, half of them when it is
/// high and all but the last used when it is critical, and none is loaded
/// while it is. Of the collections only the one searched last stays when it
/// is high, and none when it is critical. What this gives is kicked when it
/// turns critical, for [`alert`].
///
/// What is only kept for later makes way, too, for what says that it lacks
/// memory ([`Guard::lacks`]).
pub fn watch(memory: &Guard, cache: &Cache, indexes: &Indexes) -> Kick {
    let critical = Kick::default();
    if memory.limit() <= 0 {
        return critical;
    }
    let gate = memory.clone();
    cache.set_gate(Arc::new(move || {
        gate.check(Level::Critical).map_err(|e| refused(&e))
    }));
    let normal = compute_share(memory.limit());
    mimir_runtime::set_compute_budget(normal);
    give_way(memory, indexes);
    let (cache, indexes, kick) = (cache.clone(), indexes.clone(), critical.clone());
    memory.watch(move |level| {
        mimir_runtime::set_compute_budget_at(level == Level::Critical, normal);
        mimir_runtime::set_memory_short(level != Level::Ok);
        if level == Level::Ok {
            return;
        }
        if level == Level::Critical {
            kick.kick();
        }
        let (cache, indexes) = (cache.clone(), indexes.clone());
        beside(move || shed(&cache, &indexes, level));
    });
    critical
}

/// Has what is only kept for later make way for whoever says that it lacks
/// memory, one after another: who finds another at it says so again in a few
/// seconds.
fn give_way(memory: &Guard, indexes: &Indexes) {
    let (indexes, busy) = (indexes.clone(), Arc::new(AtomicBool::new(false)));
    memory.on_lack(move |bytes| {
        let Some(busy) = Busy::begin(&busy) else {
            return;
        };
        let indexes = indexes.clone();
        beside(move || {
            let _busy = busy;
            make_way(&indexes, bytes);
        });
    });
}

/// Lets go of memory on a thread of its own: gigabytes of it take a while,
/// and whoever finds it short is a core. Without a thread to be had nothing
/// goes until it is next asked for.
fn beside(let_go: impl FnOnce() + Send + 'static) {
    let _ = std::thread::Builder::new()
        .name("shed".to_owned())
        .spawn(move || {
            cpus::roam();
            let_go();
        });
}

/// What only one does at a time, until this is dropped.
struct Busy(Arc<AtomicBool>);

impl Busy {
    fn begin(busy: &Arc<AtomicBool>) -> Option<Busy> {
        let was = busy.swap(true, Ordering::SeqCst);
        (!was).then(|| Busy(busy.clone()))
    }
}

impl Drop for Busy {
    fn drop(&mut self) {
        self.0.store(false, Ordering::SeqCst);
    }
}

/// The part of a memory budget that computations may hold at once; the rest is
/// for loaded models and requests.
fn compute_share(limit: i64) -> u64 {
    u64::try_from(limit).unwrap_or(0) / 4 * 3
}

/// The runtime's words for the same refusal.
fn refused(e: &LowMemory) -> mimir_runtime::Error {
    let said = e.to_string();
    let rest = said.strip_prefix("memory is running low").unwrap_or(&said);
    mimir_runtime::Error::LowMemory(rest.to_owned())
}

fn shed(cache: &Cache, indexes: &Indexes, level: Level) {
    let keep = match level {
        Level::Ok => return,
        Level::High => cache.used().0 / 2,
        Level::Critical => 0,
    };
    let freed = cache.shed(keep);
    if freed > 0 {
        log::warn(
            "memory: let go of models",
            &[("bytes", freed.into()), ("level", level.to_string().into())],
        );
    }
    let freed = lookup::let_go();
    if freed > 0 {
        log::warn(
            "memory: let go of the ids of results",
            &[("bytes", freed.into()), ("level", level.to_string().into())],
        );
    }
    let freed = shared::let_go();
    if freed > 0 {
        log::warn(
            "memory: let go of the lists of solutions",
            &[("bytes", freed.into()), ("level", level.to_string().into())],
        );
    }
    let freed = indexes.let_go(level == Level::Critical);
    if freed > 0 {
        log::warn(
            "memory: let go of collections",
            &[("bytes", freed.into()), ("level", level.to_string().into())],
        );
    }
}

/// Has what is only kept for later make way for so many bytes, and says how
/// many went: first what is soon read again, then the caches of chats that
/// have ended, from the one used longest ago on, and last the collections
/// but the one searched last. Nothing goes when all of it wouldn't do, or
/// one that waits in vain would have it go again and again.
fn make_way(indexes: &Indexes, bytes: u64) -> u64 {
    type LetGo<'a> = &'a dyn Fn(u64) -> u64;
    let kept: [(u64, LetGo<'_>); 4] = [
        (lookup::held() as u64, &|_| lookup::let_go() as u64),
        (shared::unused() as u64, &|_| shared::let_go() as u64),
        (
            mimir_runtime::kept_for_later(),
            &mimir_runtime::let_go_of_kept,
        ),
        (indexes.beside_the_last() as u64, &|_| {
            indexes.let_go(false) as u64
        }),
    ];
    if kept.iter().map(|(held, _)| held).sum::<u64>() < bytes {
        return 0;
    }
    let mut freed = 0;
    for (_, let_go) in kept {
        if freed < bytes {
            freed += let_go(bytes - freed);
        }
    }
    // Much of it lies in small pieces.
    heap::give_back();
    log::info(
        "memory: let go of what was kept for later",
        &[("bytes", freed.into()), ("missing", bytes.into())],
    );
    freed
}

/// Tells the owners when `critical` is kicked, at most once an hour, until
/// it is time to stop. One core runs it.
pub async fn alert(memory: Guard, critical: Kick, notifier: Notifier, stop: Stop) {
    let mut last: Option<Instant> = None;
    while stop.or(critical.kicked()).await.is_some() {
        if last.is_some_and(|at| at.elapsed() < ALERT_EVERY) {
            continue;
        }
        last = Some(Instant::now());
        let words = words(&memory);
        let told = notifier.notify("mimir is running low on memory", &words);
        stop.or(told).await;
    }
}

fn words(memory: &Guard) -> String {
    format!(
        "The console is using {} of the {} it may use. To stay up it has let go of loaded models, paused training here and is turning away new model loads and uploads until memory frees up.\n\nIf this keeps happening, give the console more memory (-memory-limit), lower -model-cache-mb, or move training to a worker.",
        format_bytes(memory.used()),
        format_bytes(memory.limit())
    )
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use std::path::Path;
    use std::sync::atomic::{AtomicI64, Ordering};

    use super::*;
    use crate::documents::index::searched;
    use crate::solutions::lookup::tests::Folder;

    #[test]
    fn work_gives_way_as_memory_runs_short() {
        let limit = 8 << 30;
        let used = Arc::new(AtomicI64::new(0));
        let read = used.clone();
        let memory = Guard::reading(limit, move || read.load(Ordering::SeqCst));
        let indexes = kinetio::block_on(searched(&["a", "b"]));
        let critical = watch(&memory, &Cache::new(0), &indexes);
        assert_eq!(mimir_runtime::compute_budget(), 6 << 30);
        used.store(limit, Ordering::SeqCst);
        assert_eq!(memory.measure(), Level::Critical);
        assert_eq!(mimir_runtime::compute_budget(), (6 << 30) / 4);
        assert!(mimir_runtime::memory_short());
        let began = Instant::now();
        while indexes.held("b").is_some() {
            assert!(
                began.elapsed() < Duration::from_secs(5),
                "it is still there"
            );
            std::thread::sleep(Duration::from_millis(5));
        }
        let kicked = kinetio::Runtime::new().unwrap().block_on(async {
            kinetio::time::timeout(Duration::from_secs(5), critical.kicked()).await
        });
        assert!(kicked.is_ok());
        let e = refused(&memory.check(Level::Critical).unwrap_err());
        assert_eq!(
            e.to_string(),
            "memory is running low (8.0 GiB of 8.0 GiB in use)"
        );
        assert!(words(&memory).starts_with("The console is using 8.0 GiB of the 8.0 GiB it"));
        used.store(limit / 100 * 85, Ordering::SeqCst);
        assert_eq!(memory.measure(), Level::High);
        assert_eq!(mimir_runtime::compute_budget(), 6 << 30);
        assert!(mimir_runtime::memory_short());
        used.store(0, Ordering::SeqCst);
        assert_eq!(memory.measure(), Level::Ok);
        assert_eq!(mimir_runtime::compute_budget(), 6 << 30);
        assert!(!mimir_runtime::memory_short());
        // A server without a budget is left as it is.
        watch(&Guard::off(), &Cache::new(0), &indexes);
        assert_eq!(mimir_runtime::compute_budget(), 6 << 30);
        mimir_runtime::set_compute_budget(0);
    }

    #[test]
    fn the_ids_of_results_go_as_memory_runs_short() {
        let folder = Folder::new();
        let run = folder.run(&[("a", "one")], true);
        let asked = ["a".to_owned()];
        let found = kinetio::block_on(lookup::find(folder.data(), &run, "", &asked));
        assert_eq!(found.unwrap().found.len(), 1);
        shed(&Cache::new(0), &Indexes::default(), Level::High);
        assert_eq!(lookup::let_go(), 0, "they are still there");
    }

    #[test]
    fn the_lists_of_solutions_go_as_memory_runs_short() {
        let folder = Folder::new();
        let list = Path::new(folder.data()).join("list.csv");
        std::fs::write(&list, "shop,name\nA1,North\n").unwrap();
        assert_eq!(shared::tests::count(&list), 1);
        shed(&Cache::new(0), &Indexes::default(), Level::High);
        assert_eq!(shared::let_go(), 0, "they are still there");
    }

    /// It makes way long before memory is short, but not when all of it
    /// wouldn't do. Other tests keep things too, which count here.
    #[test]
    fn what_is_kept_makes_way_for_what_lacks_memory() {
        let indexes = kinetio::block_on(searched(&["a", "b", "c"]));
        let there = || ["a", "b", "c"].map(|c| indexes.held(c).is_some());
        let all = |of: usize| {
            let others = lookup::held() + shared::unused() + of;
            others as u64 + mimir_runtime::kept_for_later()
        };
        let collections = indexes.beside_the_last();
        assert!(collections > 0);
        assert_eq!(make_way(&indexes, all(collections) + (1 << 40)), 0);
        assert_eq!(there(), [true; 3]);
        let memory = Guard::reading(1 << 30, || 0);
        give_way(&memory, &indexes);
        let began = Instant::now();
        while there() != [false, false, true] {
            assert!(began.elapsed() < Duration::from_secs(10), "{:?}", there());
            memory.lacks(all(collections));
            std::thread::sleep(Duration::from_millis(5));
        }
        assert_eq!(indexes.beside_the_last(), 0);
    }

    #[test]
    fn collections_go_as_memory_runs_short() {
        let indexes = kinetio::block_on(searched(&["a", "b", "c"]));
        let there = || ["a", "b", "c"].map(|c| indexes.held(c).is_some());
        assert_eq!(there(), [true, true, true]);
        shed(&Cache::new(0), &indexes, Level::Ok);
        assert_eq!(there(), [true, true, true]);
        // The one searched last is the likeliest to be searched next.
        shed(&Cache::new(0), &indexes, Level::High);
        assert_eq!(there(), [false, false, true]);
        shed(&Cache::new(0), &indexes, Level::Critical);
        assert_eq!(there(), [false, false, false]);
    }
}
