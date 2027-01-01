// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! What a rented machine runs: the program fetched from the console, then
//! a worker that teaches until it has nothing left to do.

use std::collections::BTreeMap;
use std::fmt::Write;
use std::time::Duration;

use base64::engine::general_purpose::{STANDARD, URL_SAFE_NO_PAD};
use base64::Engine;

use super::config::Config;
use super::providers::provider;
use super::PROGRAM_PATH;

/// NVIDIA's CUDA runtime, which carries the libraries the GPU backend
/// loads, for providers that run a container. CUDA 12.4 runs on the
/// drivers most hosts have.
pub(super) const CONTAINER_IMAGE: &str = "nvidia/cuda:12.4.1-runtime-ubuntu22.04";

/// What marks the machines started for a worker.
pub(super) const TAG: &str = "mimir-worker-id";

/// Paths on the machine.
const PROGRAM: &str = "/usr/local/bin/mimir-server";
const DATA: &str = "/var/lib/mimir";

/// The environment of a machine, in the order it is written out.
pub type Env = BTreeMap<String, String>;

/// What the console asks a provider to start.
#[derive(Clone, Default, PartialEq)]
pub struct Machine {
    /// Tags the machine, so a console that restarts finds it.
    pub worker_id: String,
    /// What the provider shows for it.
    pub name: String,
    pub gpu: String,
    /// How many GPUs it has.
    pub gpus: u32,
    pub region: String,
    /// What it gets besides the GPUs, where the provider lets them be
    /// picked: whole cores and MiB.
    pub cpu: u32,
    pub memory_mib: u32,
    pub timeout: Duration,
    /// Fetches the program; `run` then runs the worker until it has been
    /// idle long enough. Both are sh, with `env` and `secrets` in the
    /// environment.
    pub setup: String,
    pub run: String,
    pub env: Env,
    pub secrets: Env,
}

impl std::fmt::Debug for Machine {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Machine")
            .field("name", &self.name)
            .field("gpu", &self.gpu)
            .finish_non_exhaustive()
    }
}

/// What the console adds to every machine it starts.
#[derive(Clone, Default, PartialEq, Eq)]
pub struct Extras {
    /// The console hands its own program out at [`PROGRAM_PATH`], which
    /// the machine downloads when the config names no address. It can when
    /// it runs on linux/amd64 itself.
    pub serves_program: bool,
    /// It doesn't since its own program is a static one, which can't use a
    /// GPU: the machine would be paid for its GPU and learn on its
    /// processor.
    pub static_program: bool,
    /// The settings that make a machine send its traces where the console
    /// does, and the headers for them, which may hold a key.
    pub env: Env,
    pub secrets: Env,
}

impl std::fmt::Debug for Extras {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Extras")
            .field("serves_program", &self.serves_program)
            .finish_non_exhaustive()
    }
}

impl Extras {
    /// Has machines send traces to the collector this process's
    /// environment names, when it names one.
    #[must_use]
    pub fn with_tracing(mut self) -> Extras {
        let [env, secrets] = mimir_trace::for_machines();
        self.env.extend(env);
        self.secrets.extend(secrets);
        self
    }
}

/// `s` quoted for sh.
fn quote(s: &str) -> String {
    format!("'{}'", s.replace('\'', r"'\''"))
}

impl Machine {
    /// The machine to start for `config`.
    pub fn new(config: &Config, extras: &Extras) -> Result<Machine, String> {
        let console = config.console_url.trim_end_matches('/');
        let own = config.program_url.is_empty();
        if own && !extras.serves_program {
            let why = if extras.static_program {
                "this console runs the static build of mimir-server, as on Alpine, which can't use a GPU; give a download address for the ordinary build for linux/amd64"
            } else {
                "this console can't hand the GPU machine its program, since it doesn't run on linux/amd64; give a download address for mimir-server for linux/amd64"
            };
            return Err(why.to_owned());
        }
        if config.token.is_empty() || config.key.is_empty() || config.worker_id.len() < 8 {
            return Err(
                "the GPU's worker has no token; turn renting a GPU off and on again".to_owned(),
            );
        }
        let (secret, pin) = config.token.split_once('.').unwrap_or((&config.token, ""));
        let download = if own {
            download_own(console, pin)?
        } else {
            download(&config.program_url, "")
        };
        let gpus = count(config);
        let mut env = extras.env.clone();
        if !env.is_empty() {
            env.insert(
                "OTEL_SERVICE_NAME".to_owned(),
                "mimir-rented-gpu".to_owned(),
            );
        }
        let mut secrets = extras.secrets.clone();
        let set = |env: &mut Env, name: &str, value: String| env.insert(name.to_owned(), value);
        set(&mut env, "MIMIR_DEVICE", "gpu".to_owned());
        set(&mut env, "MIMIR_CACHE_DIR", format!("{DATA}/cache"));
        set(&mut secrets, "MIMIR_WORKER_TOKEN", config.token.clone());
        set(&mut secrets, "MIMIR_WORKER_SECRET", secret.to_owned());
        set(&mut secrets, "MIMIR_WORKER_KEY", config.key.clone());
        let hours = u64::try_from(config.max_hours).unwrap_or(0);
        Ok(Machine {
            worker_id: config.worker_id.clone(),
            name: machine_name(&config.worker_id),
            gpu: config.gpu.clone(),
            gpus,
            region: config.region.clone(),
            // A physical core (two vCPUs) and 4 GB for each GPU: Modal
            // bills a sandbox's CPU and memory at three times its usual
            // rate, so only what feeding the GPUs needs.
            cpu: gpus,
            memory_mib: gpus.saturating_mul(4 << 10),
            timeout: Duration::from_secs(hours.saturating_mul(3600)),
            setup: format!(
                "nvidia-smi --query-gpu=name,memory.total --format=csv,noheader || true\n{download}\nchmod +x {PROGRAM}"
            ),
            run: format!(
                "{PROGRAM} -role=worker -tasks=train -server {} -data {DATA} -capacity {} -exit-when-idle {}m -name {}",
                quote(console),
                config.capacity,
                config.idle_minutes,
                quote(&worker_name(config)),
            ),
            env,
            secrets,
        })
    }

    /// Everything in its environment, secrets last.
    pub(super) fn all_env(&self) -> impl Iterator<Item = (&String, &String)> {
        self.env.iter().chain(&self.secrets)
    }

    /// Setup then run, ending when the worker does: for a container that
    /// stops when its command ends.
    pub fn script(&self) -> String {
        format!("set -e\n{}\nexec {}", self.setup, self.run)
    }

    /// For a container that the provider restarts when its command ends:
    /// it gets curl, runs the worker, though no longer than its time, and
    /// then has the machine stopped with `leave`, the provider's way to do
    /// that from inside, so that it isn't paid for should the console be
    /// gone. After that it waits for the console to remove the machine,
    /// rather than starting the worker again.
    ///
    /// While the program can't be fetched it tries again, as the console may
    /// be away for a moment, but not for ever: after a few times it leaves
    /// without one.
    pub fn container_script(&self, leave: &str) -> String {
        format!(
            "ready() (\n\
             set -e\n\
             command -v curl >/dev/null || {{ apt-get update -qq && apt-get install -y -qq --no-install-recommends curl ca-certificates >/dev/null; }}\n\
             {setup}\n\
             )\n\
             for try in 1 2 3 4 5; do ready; failed=$?; [ $failed = 0 ] && break; sleep 60; done\n\
             [ $failed = 0 ] && timeout -k 60 {seconds} {run}\n\
             {leave}\n\
             echo 'mimir-worker: stopped; waiting for the console to remove this machine'\n\
             exec sleep infinity",
            setup = self.setup,
            seconds = self.timeout.as_secs(),
            run = self.run,
        )
    }

    /// The boot script for a virtual machine with NVIDIA's driver and
    /// CUDA installed: it runs the worker as root in the background, then
    /// powers the machine off once the worker stops or its time is up, in
    /// case the console can't remove it. The secrets stay in a file only
    /// root reads.
    pub fn vm_script(&self) -> String {
        let mut env = String::new();
        for (name, value) in self.all_env() {
            let _ = writeln!(env, "export {name}={}", quote(value));
        }
        format!(
            "#!/bin/bash\n\
             mkdir -p /etc/mimir-worker && chmod 700 /etc/mimir-worker\n\
             cat >/etc/mimir-worker/env <<'MIMIR_ENV'\n\
             {env}MIMIR_ENV\n\
             cat >/etc/mimir-worker/run.sh <<'MIMIR_RUN'\n\
             set -e\n\
             for i in $(seq 120); do nvidia-smi >/dev/null 2>&1 && break; sleep 5; done\n\
             export LD_LIBRARY_PATH=/usr/local/cuda/lib64${{LD_LIBRARY_PATH:+:$LD_LIBRARY_PATH}}\n\
             . /etc/mimir-worker/env\n\
             {setup}\n\
             set +e\n\
             {run}\n\
             shutdown -h now\n\
             MIMIR_RUN\n\
             chmod 600 /etc/mimir-worker/env\n\
             shutdown -h +{minutes} || true\n\
             setsid nohup bash /etc/mimir-worker/run.sh >/var/log/mimir-worker.log 2>&1 </dev/null &\n",
            setup = self.setup,
            run = self.run,
            minutes = self.timeout.as_secs() / 60,
        )
    }
}

/// The command that fetches the program from `url`.
fn download(url: &str, with: &str) -> String {
    format!(
        "curl -fsSL --retry 5 --retry-all-errors -o {PROGRAM}{with} {}",
        quote(url)
    )
}

/// Fetches it from the console, which only hands it to its own workers. A
/// console with its own certificate is known by its key alone, as the
/// worker knows it.
fn download_own(console: &str, pin: &str) -> Result<String, String> {
    let mut with = " -H \"Authorization: Bearer $MIMIR_WORKER_SECRET\"".to_owned();
    if !pin.is_empty() {
        let raw = URL_SAFE_NO_PAD.decode(pin).map_err(|_| {
            "the GPU's worker token is damaged; turn renting a GPU off and on again".to_owned()
        })?;
        let _ = write!(with, " -k --pinnedpubkey sha256//{}", STANDARD.encode(raw));
    }
    Ok(download(&format!("{console}{PROGRAM_PATH}"), &with))
}

/// How many GPUs the machine has: as offered, or for a Modal GPU not on
/// the list, the count after its ":".
fn count(config: &Config) -> u32 {
    let offered = provider(&config.provider).and_then(|p| p.gpu(&config.gpu));
    let typed = || config.gpu.split_once(':')?.1.parse().ok();
    offered.map(|g| g.count).or_else(typed).unwrap_or(1).max(1)
}

/// What the provider shows for a worker's machine; the providers without
/// tags find it by this name. It has the whole id, as that of workers made
/// at the same time starts alike. A UUID gives 49 lower-case letters, digits
/// and dashes, of which Google Cloud takes 63.
pub(super) fn machine_name(worker_id: &str) -> String {
    format!("mimir-worker-{}", worker_id.to_lowercase())
}

/// What it was before, with only the start of the id. Machines that an
/// earlier version rented still have it, and those of several workers may
/// have the same.
pub(super) fn old_name(worker_id: &str) -> String {
    let start: String = worker_id.chars().take(8).collect();
    machine_name(&start)
}

/// The names a worker's machine may have, and whether another worker's may
/// have it too: its own first.
pub(super) fn names(worker_id: &str) -> [(String, bool); 2] {
    [
        (machine_name(worker_id), false),
        (old_name(worker_id), true),
    ]
}

/// The name the machine's worker gives itself, such as modal-l4 or
/// aws-g6.xlarge.
fn worker_name(config: &Config) -> String {
    let gpu = config.gpu.to_lowercase();
    let gpu = gpu.replace([' ', '_'], "-").replace(':', "x");
    format!("{}-{gpu}", config.provider)
}
