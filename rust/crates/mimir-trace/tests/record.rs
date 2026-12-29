// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! Spans recorded, as the server and its workers record them. In a file of
//! its own: spans are recorded for a whole process at once, or not at all.

#![allow(clippy::unwrap_used, clippy::panic)]

use std::collections::HashMap;

use mimir_trace::{current, extract, inject, record, serve, start, start_in, Context, Settings};

const CALLER: &str = "00-4bf92f3577b34da6a3ce929d0e0e4736-00f067aa0ba902b7-01";

/// How often `part` is in `whole`.
fn times(whole: &[u8], part: &[u8]) -> usize {
    whole.windows(part.len()).filter(|w| *w == part).count()
}

#[test]
fn spans_are_nothing_until_they_are_recorded() {
    let caller = Context::read(Some(CALLER), None);
    let about = || -> (String, [_; 0]) { panic!("nobody asked for it") };

    // Off: a trace a caller sent is passed on as it came, and nothing else
    // happens.
    assert!(!mimir_trace::on());
    let request = serve(caller.clone(), about);
    let sent = request.within(|| {
        let work = start("worker predict", &[("mimir.model_id", "m".into())]);
        assert_eq!(work.context(), None);
        work.within(inject)
    });
    assert_eq!(sent, HashMap::from([own("traceparent", CALLER)]));
    assert_eq!(
        start_in(extract(&sent), "there", &[]).context(),
        caller.as_ref()
    );
    assert!(serve(None, about).context().is_none());
    assert!(start("alone", &[]).within(inject).is_empty());

    // On.
    let mut settings = settings();
    settings.share = 0.0;
    let queue = record(&settings).unwrap();
    assert!(mimir_trace::on() && record(&settings).is_none());
    let mut request = serve(caller.clone(), || {
        ("POST rpc".to_owned(), [("http.route", "rpc".into())])
    });
    let place = request.context().unwrap().clone();
    assert_eq!(place.trace_id(), caller.as_ref().unwrap().trace_id());
    assert_ne!(place.span_id(), caller.as_ref().unwrap().span_id());
    let (sent, work_id) = request.within(|| {
        let mut work = start("worker predict", &[]);
        work.broke("it fell over");
        let id = work.context().unwrap().span_id();
        (work.within(inject), id)
    });
    assert_eq!(current(), None);
    // The worker reads the task's trace and goes on with it.
    let there = start_in(extract(&sent), "predict on worker", &[]);
    assert_eq!(extract(&sent).unwrap().span_id(), work_id);
    assert_eq!(there.context().unwrap().trace_id(), place.trace_id());
    drop(there);
    request.fail("Bad Gateway");
    request.set("http.response.status_code", 502u16);
    drop(request);

    // A caller that doesn't record its trace isn't recorded here, nor is
    // one that begins here with none kept; both are still named.
    let quiet = CALLER.replace("b7-01", "b7-00");
    let unseen = serve(Context::read(Some(&quiet), None), || (String::new(), []));
    assert!(unseen.within(inject)["traceparent"].ends_with("-00"));
    drop(unseen);
    let run = start("training run", &[]);
    assert!(run.within(inject)["traceparent"].ends_with("-00"));
    drop(run);

    let batch = queue.take(&settings.resource).unwrap();
    assert_eq!(batch.spans, 3);
    let sent = &batch.message;
    for (part, n) in [
        ("POST rpc", 1),
        ("worker predict", 1),
        ("predict on worker", 1),
        // As the event's message and as the status.
        ("it fell over", 2),
        ("Bad Gateway", 1),
        ("mimir-test", 1),
        ("training run", 0),
    ] {
        assert_eq!(times(sent, part.as_bytes()), n, "{part}");
    }
    let trace = [0x4b, 0xf9, 0x2f, 0x35, 0x77, 0xb3, 0x4d, 0xa6];
    assert_eq!(times(sent, &trace), 3);
    assert!(queue.take(&[]).is_none() && queue.lost() == 0);

    // What a caller can make long is cut, between letters.
    let long = "é".repeat(5000);
    let about = [("url.path", long.as_str().into())];
    drop(start_in(caller, "long", &about));
    let batch = queue.take(&[]).unwrap();
    assert!(batch.message.len() < 2500, "{}", batch.message.len());
}

fn own(a: &str, b: &str) -> (String, String) {
    (a.to_owned(), b.to_owned())
}

fn settings() -> Settings {
    // Set before anything else of this process reads it.
    std::env::set_var("OTEL_EXPORTER_OTLP_ENDPOINT", "http://127.0.0.1:1");
    let settings = Settings::from_env("mimir-test", "console", "dev");
    settings.unwrap().unwrap()
}
