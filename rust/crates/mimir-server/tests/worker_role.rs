// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! This program run as a worker (`-role worker`) for a server on several
//! cores, doing real work: the queue's runs through [`Teachers`], and
//! questions to the models they made. Needs MIMIR_TEST_DATABASE_URL;
//! without it the test says so and passes.

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::cast_possible_wrap,
    clippy::cast_precision_loss
)]

mod common;
mod machines;
mod process;

use common::*;
use machines::*;
use mimir_server::workers::teachers::Teachers;
use mimir_server::workers::Options;
use mimir_training::{Error, Workers as _};
use process::Program;

/// Starts the program as a worker, with a data folder of its own.
fn worker(console: &Console, token: &str, data: &process::Folder) -> Program {
    let server = console.url();
    let args = ["-role", "worker", "-server", &server, "-data", &data.0];
    let more = ["-capacity", "2", "-name", "test"];
    let env = [("MIMIR_WORKER_TOKEN", token)];
    Program::start(&[&args[..], &more].concat(), &env)
}

#[test]
fn the_program_works_as_a_worker() {
    let Some(url) = process::base() else { return };
    let _one_at_a_time = serial();
    let p = People::new(&url);
    let console = Console::start(&url, Options::default(), "");
    let (a, pool) = (console.addr, console.machines.pool());
    let names = ["One", "Two"].map(|n| format!("Role {n} {}", p.suffix));
    let [(one, token), (two, other)] = names.each_ref().map(|n| register(a, &p.owner, n));
    let folders = ["one", "two"].map(process::Folder::new);
    let mut first = worker(&console, &token, &folders[0]);
    first.wait_for("worker: starting");
    until("the worker", || console.is_online(&one));

    let described = mimir_arch::Architecture {
        name: "my-own".to_owned(),
        custom: true,
        ..mimir_arch::Architecture::default()
    };
    let teachers = Teachers::new(pool.clone(), move |name| {
        (name == described.name).then(|| described.clone())
    });
    assert!(teachers.can_train("table-mlp", "") && teachers.can_train("table-forest", &one));
    assert!(!teachers.can_train("table-mlp", &two) && !teachers.can_train("my-own", ""));
    assert!(teachers.custom("my-own").is_some() && teachers.custom("other").is_none());
    assert_eq!((teachers.slots(), teachers.training_only(&one)), (2, false));

    // Runs of the queue, and questions to what they made.
    let source = examples("bought");
    let kind = |name| mimir_arch::lookup(name).unwrap();
    for architecture in ["table-mlp", "table-linear", "table-forest"] {
        let listener = Listener::default();
        let task = queued(kind(architecture), &source, 30);
        let (by, made) = teachers.train("job", &one, &task, &listener).unwrap();
        let made = made.unwrap();
        assert_eq!(by, names[0]);
        assert_eq!(made.report.as_ref().unwrap().kind, "class");
        assert_eq!(made.columns.len(), 2);
        assert!(!listener.heard.lock().unwrap().is_empty(), "{architecture}");
        std::thread::scope(|threads| {
            for _ in 0..4 {
                threads.spawn(|| {
                    for _ in 0..10 {
                        assert_eq!(buys(pool, architecture, &made, 58.0), "yes");
                        assert_eq!(buys(pool, architecture, &made, 22.0), "no");
                    }
                });
            }
        });
    }

    // What goes wrong comes back in the queue's words.
    let mlp = kind("table-mlp");
    let nobody = Listener::default();
    assert!(teachers
        .train("job", &two, &queued(mlp, &source, 1), &nobody)
        .is_none());
    let wrong = examples("nothing");
    let failed = teachers.train("job", "", &queued(mlp, &wrong, 1), &nobody);
    let why = failed.unwrap().1.unwrap_err().to_string();
    assert!(
        why.starts_with("cluster: the worker couldn't do it: training: bad table"),
        "{why}"
    );
    let impatient = Listener {
        impatient: true,
        ..Listener::default()
    };
    let long = queued(mlp, &source, 1_000_000);
    let stopped = teachers.train("job", "", &long, &impatient);
    assert_eq!(stopped.unwrap().1, Err(Error::Stopped));

    // Two of them share a run, once the second is there.
    assert!(teachers
        .train_group("job", 2, 2, &queued(mlp, &source, 5), &nobody)
        .is_none());
    let second = worker(&console, &other, &folders[1]);
    until("the second worker", || console.is_online(&two));
    for architecture in ["table-mlp", "table-forest"] {
        let task = queued(kind(architecture), &source, 30);
        let shared = teachers.train_group("job", 2, 2, &task, &nobody);
        let (by, made) = shared.unwrap();
        assert!(names.iter().all(|n| by.contains(n.as_str())), "{by}");
        let made = made.unwrap();
        assert_eq!(
            buys(pool, architecture, &made, 58.0),
            "yes",
            "{architecture}"
        );
        assert_eq!(
            buys(pool, architecture, &made, 22.0),
            "no",
            "{architecture}"
        );
    }
    // Told to stop, it leaves in good order.
    second.terminate();
    let (status, log) = second.end();
    assert!(status.success(), "{log:#?}");
    until("the second one's leave", || !console.is_online(&two));

    // The first is lost in the middle of a run.
    let lost = std::thread::scope(|threads| {
        let run = threads.spawn(|| teachers.train("job", "", &long, &nobody).unwrap().1);
        until("the run", || {
            pool.statuses().iter().any(|s| !s.tasks.is_empty())
        });
        drop(first);
        run.join().unwrap()
    });
    assert!(matches!(lost, Err(Error::WorkerLost(_))), "{lost:?}");
    for id in [one, two] {
        let body = format!(r#"{{"id":"{id}"}}"#);
        answered(a, &p.owner, "WorkerService/DeleteWorker", &body);
    }
}
