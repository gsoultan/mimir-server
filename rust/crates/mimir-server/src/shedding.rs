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

use std::sync::Arc;
use std::time::{Duration, Instant};

use mimir_os::cpus;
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
        // Letting gigabytes go takes a while, and this is called on a core.
        // Without a thread to be had, the next change of level does it.
        let (cache, indexes) = (cache.clone(), indexes.clone());
        let _ = std::thread::Builder::new()
            .name("shed".to_owned())
            .spawn(move || {
                cpus::roam();
                shed(&cache, &indexes, level);
            });
    });
    critical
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
