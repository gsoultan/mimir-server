// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! Sends the spans this process records to an OpenTelemetry collector, over
//! OTLP/HTTP, when the environment names one: `SetupTracing` of
//! internal/obs/trace.go. What is recorded, and which variables say so, is
//! [`mimir_trace`]'s.
//!
//! A thread of its own sends them, a batch at a time, so that a collector
//! that is slow or gone holds up nothing: what it doesn't take in time is
//! lost, and the log says so now and then.

use std::borrow::Cow;
use std::cell::Cell;
use std::future::poll_fn;
use std::io::Write as _;
use std::pin::pin;
use std::sync::Arc;
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use flate2::write::GzEncoder;
use flate2::Compression;
use kinetio::future::select;
use kinetio::time::{sleep, timeout};
use kinetio_http::client::Proxies;
use kinetio_http_tls::ClientConfig;
use mimir_cluster::{Stop, Why};
use mimir_trace::{Queue, Settings};

use crate::log;
use crate::outbound::http::{Client, Request, Response, Settings as Reaching};
use crate::outbound::Reach;

/// How long the last spans have to be sent once the server has stopped.
pub const LAST: Duration = Duration::from_secs(5);

/// How long a collector that is busy is left alone: at first, and at most.
const PAUSE: Duration = Duration::from_secs(5);
const LONGEST_PAUSE: Duration = Duration::from_secs(30);

/// The most read of what a collector answers: why it took nothing.
const MOST_ANSWER: usize = 4 << 10;

/// How often the log says that spans were lost.
const SAY_EVERY: Duration = Duration::from_secs(60);

/// How often a thread that should end is looked at.
const LOOK: Duration = Duration::from_millis(10);

/// The spans on their way to the collector, when tracing is on.
#[must_use = "the last spans are sent by `finish`"]
#[derive(Default)]
pub struct Tracing(Option<Sending>);

struct Sending {
    end: Stop,
    thread: JoinHandle<()>,
}

/// Records spans from now on and sends them, when the environment asks for
/// it, as the service `mimir-<role>` unless it names another.
pub fn start(role: &str) -> Result<Tracing, String> {
    let service = format!("mimir-{role}");
    let settings = match Settings::from_env(&service, role, crate::VERSION) {
        Ok(Some(settings)) => settings,
        Ok(None) => return Ok(Tracing::default()),
        Err(why) => {
            log::warn("tracing: no spans are sent", &[("error", why.into())]);
            return Ok(Tracing::default());
        }
    };
    let Some(queue) = mimir_trace::record(&settings) else {
        return Err("it was started before".to_owned());
    };
    let end = Stop::new();
    let told = end.clone();
    let thread = std::thread::Builder::new()
        .name("tracing".to_owned())
        .spawn(move || kinetio::block_on(Sender::new(settings).run(&queue, &told)))
        .map_err(|e| e.to_string())?;
    log::info(
        "tracing: sending spans over OTLP",
        &[("service", service.into())],
    );
    Ok(Tracing(Some(Sending { end, thread })))
}

impl Tracing {
    /// Sends the spans that wait, `limit` at most, once nothing makes any
    /// more.
    pub fn finish(self, limit: Duration) {
        let Some(sending) = self.0 else { return };
        sending.end.stop(Why::Asked);
        let until = Instant::now() + limit;
        while !sending.thread.is_finished() {
            if Instant::now() >= until {
                // The process ends now, and takes the thread with it.
                return log::warn(
                    "tracing: couldn't send the last spans",
                    &[("error", "it took too long".into())],
                );
            }
            std::thread::sleep(LOOK);
        }
    }
}

struct Sender {
    settings: Settings,
    client: Client,
    /// How long a collector that is busy is left alone at first.
    pause: Duration,
    /// When the log last said that spans were lost.
    said: Cell<Option<Instant>>,
}

/// The certificates to trust: those of the file the environment names, or
/// the machine's own.
fn trust(settings: &Settings) -> Option<ClientConfig> {
    let file = settings.certificate.as_deref()?;
    let read = std::fs::read_to_string(file).map_err(|e| e.to_string());
    let config = read.and_then(|pem| ClientConfig::with_roots_pem(&pem).map_err(|e| e.to_string()));
    config
        .map_err(|why| {
            log::warn(
                "tracing: couldn't read the collector's certificate",
                &[("file", file.into()), ("error", why.into())],
            );
        })
        .ok()
}

fn squeezed(message: &[u8]) -> std::io::Result<Vec<u8>> {
    let mut out = GzEncoder::new(Vec::new(), Compression::fast());
    out.write_all(message)?;
    out.finish()
}

/// How long the collector asks to be left alone, when it says so in
/// seconds.
fn retry_after(answer: &Response) -> Duration {
    let seconds = answer.header("retry-after").and_then(|v| v.parse().ok());
    Duration::from_secs(seconds.unwrap_or(0))
}

impl Sender {
    fn new(settings: Settings) -> Sender {
        let reaching = Reaching {
            // A batch every few seconds isn't worth a connection kept open,
            // which the collector may close just as one is sent.
            keep: 0,
            proxies: Proxies::from_env().unwrap_or_else(|_| Proxies::none()),
            trust: trust(&settings),
            // Whoever runs the server chose the address.
            ..Reaching::new(Reach::Anywhere, settings.request_limit)
        };
        Sender {
            client: Client::new(reaching),
            settings,
            pause: PAUSE,
            said: Cell::new(None),
        }
    }

    /// Sends what waits every so often, sooner when a whole batch does, and
    /// once more when told to end.
    async fn run(self, queue: &Arc<Queue>, told: &Stop) {
        while told.asked().is_none() {
            let more = timeout(self.settings.delay, poll_fn(|cx| queue.poll_full(cx)));
            select(pin!(told.wait()), pin!(more)).await;
            self.empty(queue, told).await;
        }
    }

    async fn empty(&self, queue: &Queue, told: &Stop) {
        while let Some(batch) = queue.take(&self.settings.resource) {
            if let Err(why) = self.send(&batch.message, told).await {
                self.lost("tracing: couldn't send spans", batch.spans as u64, &why);
            }
            let lost = queue.lost();
            if lost > 0 {
                let why = "more ended than the collector took";
                self.lost("tracing: dropped the oldest spans", lost, why);
            }
        }
    }

    fn lost(&self, what: &str, spans: u64, why: &str) {
        let said = self.said.get();
        if said.is_some_and(|at| at.elapsed() < SAY_EVERY) {
            return;
        }
        self.said.set(Some(Instant::now()));
        log::warn(what, &[("spans", spans.into()), ("error", why.into())]);
    }

    /// Sends one batch, again when the collector is only busy, within the
    /// time a batch may take. An error is why it was lost.
    async fn send(&self, message: &[u8], told: &Stop) -> Result<(), String> {
        let settings = &self.settings;
        let mut headers = vec![("content-type", "application/x-protobuf")];
        let own = settings.headers.iter();
        headers.extend(
            own.map(|(name, value)| (name.as_str(), value.as_str()))
                .filter(|(name, _)| !name.eq_ignore_ascii_case("content-type")),
        );
        let body = if settings.gzip {
            headers.push(("content-encoding", "gzip"));
            Cow::Owned(squeezed(message).map_err(|e| e.to_string())?)
        } else {
            Cow::Borrowed(message)
        };
        let request = Request {
            method: "POST",
            url: &settings.url,
            headers: &headers,
            body: &body,
        };
        let until = Instant::now() + settings.batch_limit;
        let mut pause = self.pause;
        loop {
            let answer = self.client.send(request, MOST_ANSWER).await;
            let answer = answer.map_err(|e| format!("{}: {e}", settings.url))?;
            if (200..300).contains(&answer.status) {
                return Ok(());
            }
            let busy = matches!(answer.status, 429 | 502 | 503 | 504);
            let wait = pause.max(retry_after(&answer));
            let time = until.saturating_duration_since(Instant::now());
            if !busy || time <= wait || told.asked().is_some() {
                let said = String::from_utf8_lossy(&answer.body);
                let (url, status) = (&settings.url, &answer.status_line);
                return Err(format!("{url}: {status}: {}", said.trim()));
            }
            // Told to end, it tries once more right away.
            select(pin!(told.wait()), pin!(sleep(wait))).await;
            pause = pause.saturating_mul(2).min(LONGEST_PAUSE);
        }
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests;
