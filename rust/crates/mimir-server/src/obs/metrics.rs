// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! The server's metrics, by name: internal/obs/metrics.go.

use std::time::Duration;

use mimir_runtime::Observer;

use super::process::Process;
use super::series::{single, Counters, Histograms, SECONDS};

const BATCH_SIZES: &[f64] = &[1.0, 2.0, 4.0, 8.0, 16.0, 32.0, 64.0, 128.0];
const QUEUE_SECONDS: &[f64] = &[
    0.000_05, 0.000_1, 0.000_25, 0.000_5, 0.001, 0.002_5, 0.005, 0.01, 0.025, 0.05, 0.1, 0.25, 1.0,
];
const BATCH_SECONDS: &[f64] = &[
    0.000_1, 0.000_25, 0.000_5, 0.001, 0.002_5, 0.005, 0.01, 0.025, 0.05, 0.1, 0.25, 0.5, 1.0, 2.5,
];

/// What is counted as it happens. One for the whole server; every core adds
/// to it.
///
/// Every HTTP request is counted by method, route and status, where routes
/// are a small fixed set. Connect, gRPC and gRPC-Web calls are counted
/// again by procedure, with the call's own status: a gRPC error is an HTTP
/// 200.
#[derive(Debug)]
pub struct Metrics {
    pub(super) http_requests: Counters,
    pub(super) http_errors: Counters,
    http_time: Histograms,
    pub(super) rpc_requests: Counters,
    pub(super) rpc_errors: Counters,
    rpc_time: Histograms,
    predictions: Counters,
    batches: Histograms,
    queue_time: Histograms,
    batch_time: Histograms,
    loads: Counters,
    load_time: Histograms,
}

/// What is read when Prometheus asks.
#[derive(Debug, Default)]
pub struct Now {
    /// Bytes of the models held loaded, and how many there are.
    pub models: (u64, usize),
    /// `None` when the server keeps to no budget.
    pub memory: Option<Memory>,
    /// How many panics were caught.
    pub panics: u64,
    /// `None` where the system doesn't say.
    pub process: Option<Process>,
}

/// The memory guard's view.
#[derive(Clone, Copy, Debug)]
pub struct Memory {
    pub used: i64,
    pub limit: i64,
    /// 0 ok, 1 high, 2 critical.
    pub pressure: i32,
}

impl Default for Metrics {
    fn default() -> Metrics {
        Metrics::new()
    }
}

impl Metrics {
    pub fn new() -> Metrics {
        Metrics {
            http_requests: Counters::new(
                "mimir_http_requests_total",
                "HTTP requests served, by method, route and status code.",
            ),
            http_errors: Counters::new(
                "mimir_http_errors_total",
                "HTTP requests answered with a 5xx status, by method and route.",
            ),
            http_time: Histograms::new(
                "mimir_http_request_duration_seconds",
                "Time to serve an HTTP request, by method and route.",
                SECONDS,
            ),
            rpc_requests: Counters::new(
                "mimir_rpc_requests_total",
                "Connect, gRPC and gRPC-Web calls handled, by procedure and status code (ok or the Connect code).",
            ),
            rpc_errors: Counters::new(
                "mimir_rpc_errors_total",
                "Calls that ended in an error, by procedure and Connect code.",
            ),
            rpc_time: Histograms::new(
                "mimir_rpc_duration_seconds",
                "Time to handle a call, by procedure; a stream counts until it ends.",
                SECONDS,
            ),
            predictions: Counters::new(
                "mimir_predictions_total",
                "Questions the server's models answered, by engine (interpreter or mimir) and result (ok or error).",
            ),
            batches: Histograms::new(
                "mimir_prediction_batch_size",
                "Questions run together in one batch, by engine.",
                BATCH_SIZES,
            ),
            queue_time: Histograms::new(
                "mimir_prediction_queue_seconds",
                "Time a question waited for a batch to start, by engine.",
                QUEUE_SECONDS,
            ),
            batch_time: Histograms::new(
                "mimir_prediction_batch_seconds",
                "Time to run one batch of questions, by engine.",
                BATCH_SECONDS,
            ),
            loads: Counters::new(
                "mimir_model_loads_total",
                "Models loaded into memory, by kind (built, file or language) and result (ok or error).",
            ),
            load_time: Histograms::new(
                "mimir_model_load_seconds",
                "Time to load a model into memory, by kind.",
                SECONDS,
            ),
        }
    }

    /// Counts an HTTP request answered with `status`.
    pub fn request(&self, method: &str, route: &str, status: u16, took: Duration) {
        let to = [("method", method), ("route", route)];
        let code = status.to_string();
        let counted = [
            ("code", code.as_str()),
            ("method", method),
            ("route", route),
        ];
        self.http_requests.add(&counted, 1);
        if status >= 500 {
            self.http_errors.add(&to, 1);
        }
        self.http_time.observe(&to, [took.as_secs_f64()]);
    }

    /// Counts a call to `procedure` that ended with `code`: "ok" or the
    /// Connect code's name.
    pub fn call(&self, procedure: &str, code: &str, took: Duration) {
        let ended = [("code", code), ("procedure", procedure)];
        if code != "ok" {
            self.rpc_errors.add(&ended, 1);
        }
        self.rpc_requests.add(&ended, 1);
        self.rpc_time
            .observe(&[("procedure", procedure)], [took.as_secs_f64()]);
    }

    /// Everything in Prometheus's text format, by name.
    pub fn text(&self, now: &Now) -> String {
        let mut out = String::with_capacity(16 << 10);
        self.http_errors.write(&mut out);
        self.http_time.write(&mut out);
        self.http_requests.write(&mut out);
        if let Some(memory) = &now.memory {
            memory.write(&mut out);
        }
        now.write_models_held(&mut out);
        self.load_time.write(&mut out);
        self.loads.write(&mut out);
        now.write_models_loaded(&mut out);
        now.write_panics(&mut out);
        self.batch_time.write(&mut out);
        self.batches.write(&mut out);
        self.queue_time.write(&mut out);
        self.predictions.write(&mut out);
        self.rpc_time.write(&mut out);
        self.rpc_errors.write(&mut out);
        self.rpc_requests.write(&mut out);
        if let Some(process) = &now.process {
            process.write(&mut out);
        }
        out
    }
}

impl Observer for Metrics {
    fn observe_batch(
        &self,
        engine: &str,
        size: usize,
        waited: &[Duration],
        took: Duration,
        failed: bool,
    ) {
        let by = [("engine", engine)];
        let size = u64::try_from(size).unwrap_or(u64::MAX);
        self.predictions
            .add(&[("engine", engine), ("result", result(failed))], size);
        self.batches.observe(&by, [float(size)]);
        self.batch_time.observe(&by, [took.as_secs_f64()]);
        self.queue_time
            .observe(&by, waited.iter().map(Duration::as_secs_f64));
    }

    fn observe_load(&self, kind: &str, took: Duration, failed: bool) {
        self.loads
            .add(&[("kind", kind), ("result", result(failed))], 1);
        self.load_time
            .observe(&[("kind", kind)], [took.as_secs_f64()]);
    }
}

fn result(failed: bool) -> &'static str {
    if failed {
        "error"
    } else {
        "ok"
    }
}

#[allow(clippy::cast_precision_loss)] // Prometheus keeps floats
fn float(n: u64) -> f64 {
    n as f64
}

impl Now {
    fn write_models_held(&self, out: &mut String) {
        single(
            out,
            "mimir_model_cache_bytes",
            "Bytes of models held loaded, counted by the size of their files.",
            "gauge",
            float(self.models.0),
        );
    }

    fn write_models_loaded(&self, out: &mut String) {
        single(
            out,
            "mimir_models_loaded",
            "Models held loaded.",
            "gauge",
            float(u64::try_from(self.models.1).unwrap_or(u64::MAX)),
        );
    }

    fn write_panics(&self, out: &mut String) {
        single(
            out,
            "mimir_panics_recovered_total",
            "Panics in a request, job or task that were caught and turned into an error for that one piece of work.",
            "counter",
            float(self.panics),
        );
    }
}

impl Memory {
    #[allow(clippy::cast_precision_loss)] // Prometheus keeps floats
    fn write(&self, out: &mut String) {
        single(
            out,
            "mimir_memory_limit_bytes",
            "The process's memory budget in bytes.",
            "gauge",
            self.limit as f64,
        );
        single(
            out,
            "mimir_memory_pressure",
            "How tight memory is: 0 ok, 1 high (training waits, caches shrink), 2 critical (training here stops, no new model loads or uploads).",
            "gauge",
            f64::from(self.pressure),
        );
        single(
            out,
            "mimir_memory_used_bytes",
            "Bytes of memory the process holds for live data, as its memory guard counts them.",
            "gauge",
            self.used as f64,
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The numbers written for the series that start with `start`.
    fn read(text: &str, start: &str) -> Vec<String> {
        text.lines()
            .filter_map(|line| line.strip_prefix(start))
            .map(|rest| rest.rsplit(' ').next().unwrap_or_default().to_owned())
            .collect()
    }

    #[test]
    fn requests_and_calls_are_counted() {
        let m = Metrics::new();
        let ms = Duration::from_millis(7);
        m.request("GET", "ui", 200, ms);
        m.request("GET", "ui", 200, ms);
        m.request("GET", "/api/backup", 500, ms);
        m.call("/mimir.v1.X/Y", "ok", ms);
        m.call("/mimir.v1.X/Y", "not_found", ms);
        let ui = [("code", "200"), ("method", "GET"), ("route", "ui")];
        assert_eq!(m.http_requests.get(&ui), 2);
        let backup = [("method", "GET"), ("route", "/api/backup")];
        assert_eq!(m.http_errors.get(&backup), 1);
        let gone = [("code", "not_found"), ("procedure", "/mimir.v1.X/Y")];
        assert_eq!(m.rpc_requests.get(&gone), 1);
        assert_eq!(m.rpc_errors.get(&gone), 1);
        let fine = [("code", "ok"), ("procedure", "/mimir.v1.X/Y")];
        assert_eq!(m.rpc_requests.get(&fine), 1);
        assert_eq!(m.rpc_errors.get(&fine), 0);
        let text = m.text(&Now::default());
        let took =
            r#"mimir_http_request_duration_seconds_bucket{method="GET",route="ui",le="0.01"}"#;
        assert_eq!(read(&text, took), ["2"]);
    }

    #[test]
    fn models_are_counted_as_go_counts_them() {
        let m = Metrics::new();
        let waited = [Duration::from_micros(40), Duration::from_micros(300)];
        m.observe_batch("mimir", 2, &waited, Duration::from_millis(2), false);
        m.observe_load("file", Duration::from_secs(3), true);
        let text = m.text(&Now {
            models: (1024, 1),
            memory: Some(Memory {
                used: 5,
                limit: 9,
                pressure: 1,
            }),
            panics: 3,
            process: None,
        });
        for line in [
            r#"mimir_predictions_total{engine="mimir",result="ok"} 2"#,
            r#"mimir_prediction_batch_size_bucket{engine="mimir",le="2"} 1"#,
            r#"mimir_prediction_queue_seconds_bucket{engine="mimir",le="5e-05"} 1"#,
            r#"mimir_prediction_batch_seconds_bucket{engine="mimir",le="0.0025"} 1"#,
            r#"mimir_model_loads_total{kind="file",result="error"} 1"#,
            r#"mimir_model_load_seconds_sum{kind="file"} 3"#,
            "mimir_model_cache_bytes 1024",
            "mimir_models_loaded 1",
            "mimir_memory_used_bytes 5",
            "mimir_memory_limit_bytes 9",
            "mimir_memory_pressure 1",
            "mimir_panics_recovered_total 3",
        ] {
            assert!(text.lines().any(|l| l == line), "no {line} in\n{text}");
        }
        let names: Vec<&str> = text
            .lines()
            .filter_map(|l| l.strip_prefix("# TYPE ")?.split(' ').next())
            .collect();
        assert!(names.is_sorted(), "{names:?}");
    }
}
