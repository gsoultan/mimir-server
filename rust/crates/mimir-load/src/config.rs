// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! The flags, as the Go program read them: `-name value`, `-name=value`, or
//! either with two dashes.

use std::fmt::Write;
use std::time::Duration;

use crate::say::spell;

/// What to load the server with.
#[derive(Clone, Debug, PartialEq)]
pub struct Config {
    pub server: String,
    pub setup_token: String,
    pub owner_email: String,
    pub password: String,
    pub metrics_token: String,
    pub teams: usize,
    pub models: String,
    pub predict: usize,
    pub lm: String,
    pub chat: usize,
    pub chat_tokens: usize,
    pub train: usize,
    pub train_rows: usize,
    pub train_epochs: usize,
    pub browse: usize,
    pub duration: Duration,
    pub worker_bin: String,
    pub worker_logs: String,
    pub train_workers: usize,
    pub serve_workers: usize,
    pub group: usize,
    pub train_here: String,
    pub churn: bool,
    pub predict_trained: usize,
    pub keep_models: usize,
    pub keep_learning: usize,
    pub keep_new_rows: usize,
    pub source_driver: String,
    pub source_dsn: String,
    pub source_query: String,
    pub kill_every: Duration,
    pub report_every: Duration,
}

impl Default for Config {
    fn default() -> Config {
        Config {
            server: "http://localhost:8080".into(),
            setup_token: String::new(),
            owner_email: "owner@load.test".into(),
            password: "load-test-password-1".into(),
            metrics_token: String::new(),
            teams: 4,
            models: "mnist-mlp,mnist-cnn".into(),
            predict: 4,
            lm: String::new(),
            chat: 4,
            chat_tokens: 64,
            train: 2,
            train_rows: 20000,
            train_epochs: 40,
            browse: 1,
            duration: Duration::from_secs(60),
            worker_bin: String::new(),
            worker_logs: "load-workers".into(),
            train_workers: 0,
            serve_workers: 0,
            group: 0,
            train_here: String::new(),
            churn: false,
            predict_trained: 0,
            keep_models: 10,
            keep_learning: 0,
            keep_new_rows: 500,
            source_driver: "postgres".into(),
            source_dsn: String::new(),
            source_query: String::new(),
            kill_every: Duration::ZERO,
            report_every: Duration::ZERO,
        }
    }
}

/// Where a flag's value goes.
enum To<'a> {
    Text(&'a mut String),
    Count(&'a mut usize),
    Time(&'a mut Duration),
    Yes(&'a mut bool),
}

impl To<'_> {
    /// Its value now, as the help shows it; none when it is empty.
    fn now(&self) -> String {
        match self {
            To::Text(s) if s.is_empty() => String::new(),
            To::Text(s) => format!(" (default {s:?})"),
            To::Count(n) if **n == 0 => String::new(),
            To::Count(n) => format!(" (default {n})"),
            To::Time(d) if d.is_zero() => String::new(),
            To::Time(d) => format!(" (default {})", spell(**d)),
            To::Yes(_) => String::new(),
        }
    }

    fn put(self, name: &str, v: &str) -> Result<(), String> {
        let bad = |why: &str| format!("-{name}: {v:?} isn't {why}");
        match self {
            To::Text(s) => v.clone_into(s),
            To::Count(n) => *n = v.parse().map_err(|_| bad("a count"))?,
            To::Time(d) => *d = duration(v).ok_or_else(|| bad("a time, such as 90s or 5m"))?,
            To::Yes(b) => *b = truth(v).ok_or_else(|| bad("true or false"))?,
        }
        Ok(())
    }
}

/// Reads true or false in any of the ways Go does.
pub fn truth(v: &str) -> Option<bool> {
    match v {
        "1" | "t" | "T" | "true" | "TRUE" | "True" => Some(true),
        "0" | "f" | "F" | "false" | "FALSE" | "False" => Some(false),
        _ => None,
    }
}

/// Reads a time as Go writes one, such as 1m30s or 1.5h.
fn duration(mut v: &str) -> Option<Duration> {
    if v == "0" {
        return Some(Duration::ZERO);
    }
    let mut sum = 0.0;
    while !v.is_empty() {
        let n = v.find(|c: char| !c.is_ascii_digit() && c != '.')?;
        let (number, rest) = v.split_at_checked(n)?;
        let n = rest.find(|c: char| c.is_ascii_digit() || c == '.');
        let (unit, rest) = rest.split_at_checked(n.unwrap_or(rest.len()))?;
        let seconds = match unit {
            "h" => 3600.0,
            "m" => 60.0,
            "s" => 1.0,
            "ms" => 1e-3,
            "us" | "µs" => 1e-6,
            "ns" => 1e-9,
            _ => return None,
        };
        sum += number.parse::<f64>().ok()? * seconds;
        v = rest;
    }
    Duration::try_from_secs_f64(sum).ok().filter(|_| sum > 0.0)
}

impl Config {
    /// Every flag: its name, what it is for, and where it goes.
    fn flags(&mut self) -> Vec<(&'static str, &'static str, To<'_>)> {
        use To::{Count, Text, Time, Yes};
        vec![
            ("server", "the server to load", Text(&mut self.server)),
            ("setup-token", "the setup token, to set up a new server ($MIMIR_SETUP_TOKEN)", Text(&mut self.setup_token)),
            ("owner-email", "the owner to set up or sign in as", Text(&mut self.owner_email)),
            ("password", "the password of the owner and the team admins", Text(&mut self.password)),
            ("metrics-token", "bearer token for /metrics, when the server needs one ($MIMIR_METRICS_TOKEN)", Text(&mut self.metrics_token)),
            ("teams", "teams, each with its own admin, API key and models", Count(&mut self.teams)),
            ("models", "model types each team predicts with", Text(&mut self.models)),
            ("predict", "prediction callers per team and model", Count(&mut self.predict)),
            ("lm", "language model file (GGUF or .mim) to chat with; empty skips chat", Text(&mut self.lm)),
            ("chat", "chat callers, streaming at once", Count(&mut self.chat)),
            ("chat-tokens", "tokens each chat answer may write", Count(&mut self.chat_tokens)),
            ("train", "training jobs started at the beginning", Count(&mut self.train)),
            ("train-rows", "rows in the generated training table", Count(&mut self.train_rows)),
            ("train-epochs", "epochs each training job runs", Count(&mut self.train_epochs)),
            ("browse", "console callers per team (list models and runs, signed in)", Count(&mut self.browse)),
            ("duration", "how long to run", Time(&mut self.duration)),
            ("worker-bin", "the mimir-server binary to start -train-workers and -serve-workers with", Text(&mut self.worker_bin)),
            ("worker-logs", "folder for the workers' data folders and logs", Text(&mut self.worker_logs)),
            ("train-workers", "workers to start with -tasks train", Count(&mut self.train_workers)),
            ("serve-workers", "workers to start with -tasks serve", Count(&mut self.serve_workers)),
            ("group", "set Settings → Workers → Train each run on up to this many workers; 0 leaves it", Count(&mut self.group)),
            ("train-here", "set Training on this console: true or false; empty leaves it", Text(&mut self.train_here)),
            ("churn", "keep -train runs going for the whole run, starting the next as each ends, instead of starting -train once", Yes(&mut self.churn)),
            ("predict-trained", "callers asking the models runs make during the load", Count(&mut self.predict_trained)),
            ("keep-models", "with -churn, models from finished runs to keep; older ones are deleted", Count(&mut self.keep_models)),
            ("keep-learning", "keep-learning jobs on the -source-query table, each pass waiting for -keep-new-rows new rows", Count(&mut self.keep_learning)),
            ("keep-new-rows", "new rows each keep-learning pass waits for", Count(&mut self.keep_new_rows)),
            ("source-driver", "the keep-learning source's driver", Text(&mut self.source_driver)),
            ("source-dsn", "the keep-learning source's connection string", Text(&mut self.source_dsn)),
            ("source-query", "the query that reads the keep-learning table; something else must add rows to it", Text(&mut self.source_query)),
            ("kill-every", "kill a random worker this often, and start it again 5 seconds later; 0 never", Time(&mut self.kill_every)),
            ("report-every", "also print how each stretch of this long went; 0 only at the end", Time(&mut self.report_every)),
        ]
    }

    /// Reads the program's arguments over the environment's. None asks for
    /// help.
    pub fn read(
        args: impl IntoIterator<Item = String>,
        env: impl Fn(&str) -> Option<String>,
    ) -> Result<Option<Config>, String> {
        let mut c = Config {
            setup_token: env("MIMIR_SETUP_TOKEN").unwrap_or_default(),
            metrics_token: env("MIMIR_METRICS_TOKEN").unwrap_or_default(),
            ..Config::default()
        };
        let mut args = args.into_iter();
        while let Some(arg) = args.next() {
            let Some(flag) = arg.strip_prefix("--").or_else(|| arg.strip_prefix('-')) else {
                return Err(format!("what is {arg}?"));
            };
            let (name, value) = match flag.split_once('=') {
                Some((name, value)) => (name, Some(value.to_owned())),
                None => (flag, None),
            };
            if matches!(name, "h" | "help") {
                return Ok(None);
            }
            let to = c.flags().into_iter().find(|f| f.0 == name);
            let Some((_, _, to)) = to else {
                return Err(format!("there is no flag -{name}"));
            };
            let value = match (value, &to) {
                (Some(v), _) => v,
                (None, To::Yes(_)) => "true".to_owned(),
                (None, _) => args
                    .next()
                    .ok_or_else(|| format!("-{name} needs a value"))?,
            };
            to.put(name, &value)?;
        }
        c.server.truncate(c.server.trim_end_matches('/').len());
        Ok(Some(c))
    }

    /// What every flag is for.
    pub fn usage() -> String {
        let mut out = "Usage of mimir-load:\n".to_owned();
        for (name, what, to) in Config::default().flags() {
            let takes = match to {
                To::Text(_) => " string",
                To::Count(_) => " int",
                To::Time(_) => " duration",
                To::Yes(_) => "",
            };
            let _ = writeln!(out, "  -{name}{takes}\n        {what}{}", to.now());
        }
        out
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    fn read(args: &[&str]) -> Result<Option<Config>, String> {
        Config::read(args.iter().map(|&a| a.to_owned()), |name| {
            (name == "MIMIR_SETUP_TOKEN").then(|| "from env".to_owned())
        })
    }

    #[test]
    fn flags_are_read_as_the_go_program_read_them() {
        let c = read(&[]).unwrap().unwrap();
        assert_eq!((&*c.setup_token, c.teams), ("from env", 4));
        let c = read(&[
            "-churn",
            "-server",
            "http://a:1/",
            "--duration=1m30s",
            "-teams=8",
            "-kill-every",
            "1.5h",
            "-setup-token=",
        ])
        .unwrap()
        .unwrap();
        assert!(c.churn);
        assert_eq!(
            (&*c.server, &*c.setup_token, c.teams),
            ("http://a:1", "", 8)
        );
        assert_eq!(c.duration, Duration::from_secs(90));
        assert_eq!(c.kill_every, Duration::from_secs(5400));
        assert_eq!(read(&["-h"]), Ok(None));
        for bad in [
            &["-port", "1"][..],
            &["-teams"],
            &["-teams", "-1"],
            &["-duration", "5"],
            &["-duration", "s"],
            &["-churn=maybe"],
            &["8080"],
        ] {
            assert!(read(bad).is_err(), "{bad:?}");
        }
        let help = Config::usage();
        assert!(help.contains("-duration duration\n        how long to run (default 1m0s)"));
        assert!(help.contains("  -churn\n"));
    }
}
