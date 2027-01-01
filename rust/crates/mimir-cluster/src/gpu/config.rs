// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! How the console rents a GPU: the setting a person fills in, what is
//! wrong with it, and what it leaves to defaults.

use std::net::{IpAddr, Ipv4Addr};

use serde::{Deserialize, Serialize};

use super::gcp;
use super::providers::{provider, Provider};

/// How the console rents a GPU. It is stored as one setting, sealed, since
/// it holds the provider's credentials and the worker's token and key.
#[derive(Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Config {
    pub enabled: bool,
    /// Where the GPU is rented: the id of one of the providers.
    pub provider: String,
    /// `token_id` and `token_secret` are the provider's credentials:
    ///   - Modal: an API token. Without it the console uses
    ///     `MODAL_TOKEN_ID` and `MODAL_TOKEN_SECRET` from its environment,
    ///     or ~/.modal.toml.
    ///   - AWS: an access key. Without it the console uses its own AWS
    ///     credentials (environment, ~/.aws or an instance role).
    ///   - Google Cloud: `token_secret` is a service account's JSON key.
    ///   - RunPod, Lambda Cloud, Vast.ai: `token_secret` is an API key.
    #[serde(skip_serializing_if = "String::is_empty")]
    pub token_id: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub token_secret: String,
    /// What the provider calls the machine.
    pub gpu: String,
    /// The AWS or Lambda region, or Google Cloud zone.
    #[serde(skip_serializing_if = "String::is_empty")]
    pub region: String,
    /// The SSH key Lambda Cloud requires on every machine.
    #[serde(skip_serializing_if = "String::is_empty")]
    pub ssh_key: String,
    /// The https address the machine reaches the console at.
    pub console_url: String,
    /// How long the worker waits for more work before it stops.
    pub idle_minutes: i64,
    /// The longest one machine runs.
    pub max_hours: i64,
    /// How many runs the worker trains at once.
    pub capacity: i64,
    /// Where the machine downloads mimir-server for linux/amd64 from;
    /// empty takes it from the console.
    #[serde(skip_serializing_if = "String::is_empty")]
    pub program_url: String,
    /// The worker the machine joins as: its record, its join token and
    /// its private key.
    #[serde(skip_serializing_if = "String::is_empty")]
    pub worker_id: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub token: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub key: String,
    /// The most machines rented at once: the first for a run that nothing
    /// else takes, and each for the runs placed on it.
    #[serde(skip_serializing_if = "is_zero")]
    pub machines: i64,
    /// The workers the machines after the first join as.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub more: Vec<Slot>,
    /// Whether this came out of a backup, turned off. The machines of these
    /// workers may teach for the console the backup is of, so none is looked
    /// for, and removed, until a person turns renting on here.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub copied: bool,
}

/// The worker one more rented machine joins as.
#[derive(Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Slot {
    pub worker_id: String,
    pub token: String,
    pub key: String,
}

#[allow(clippy::trivially_copy_pass_by_ref)] // as serde calls it
fn is_zero(n: &i64) -> bool {
    *n == 0
}

// Neither prints its secrets.
impl std::fmt::Debug for Config {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Config")
            .field("enabled", &self.enabled)
            .field("provider", &self.provider)
            .field("gpu", &self.gpu)
            .field("worker_id", &self.worker_id)
            .finish_non_exhaustive()
    }
}

impl std::fmt::Debug for Slot {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Slot")
            .field("worker_id", &self.worker_id)
            .finish_non_exhaustive()
    }
}

/// The most machines a console rents at once.
pub const MAX_MACHINES: i64 = 16;

/// The longest a machine may run; Modal allows no more.
pub const MAX_HOURS: i64 = 24;

/// What a config left at zero gets.
pub const DEFAULT_PROVIDER: &str = "modal";
pub const DEFAULT_IDLE_MINUTES: i64 = 5;
pub const DEFAULT_MAX_HOURS: i64 = 6;
pub const DEFAULT_CAPACITY: i64 = 1;

impl Config {
    /// The config machine `i`, from 0, starts with: this one, joining as
    /// its own worker. A machine with no worker yet has no worker id, and
    /// its launcher waits.
    pub fn slot(&self, i: usize) -> Config {
        let mut config = self.clone();
        let Some(before) = i.checked_sub(1) else {
            return config;
        };
        let slot = self.more.get(before).cloned().unwrap_or_default();
        config.worker_id = slot.worker_id;
        config.token = slot.token;
        config.key = slot.key;
        if i64::try_from(i).unwrap_or(i64::MAX) >= self.machines {
            config.enabled = false;
        }
        config
    }

    /// Fills in what was left at zero.
    #[must_use]
    pub fn with_defaults(mut self) -> Config {
        let fill = |field: &mut String, default: &str| {
            if field.is_empty() {
                default.clone_into(field);
            }
        };
        fill(&mut self.provider, DEFAULT_PROVIDER);
        if let Some(p) = provider(&self.provider) {
            fill(&mut self.gpu, p.default_gpu);
            fill(&mut self.region, p.default_region);
        }
        for (field, default) in [
            (&mut self.idle_minutes, DEFAULT_IDLE_MINUTES),
            (&mut self.max_hours, DEFAULT_MAX_HOURS),
            (&mut self.capacity, DEFAULT_CAPACITY),
            (&mut self.machines, 1),
        ] {
            if *field <= 0 {
                *field = default;
            }
        }
        self
    }

    /// What is wrong with a config that is turned on, in words for the
    /// person setting it up.
    pub fn check(&self) -> Result<(), String> {
        if !self.enabled {
            return Ok(());
        }
        let p = provider(&self.provider)
            .ok_or_else(|| format!("There is no GPU provider called {:?}.", self.provider))?;
        self.check_provider(p)?;
        let console = https(&self.console_url).filter(|u| matches!(u.path, "" | "/"));
        let console = console.ok_or("The console address must be the https address the GPU machine can reach this console at, such as https://mimir.example.com.")?;
        if is_local(console.host) {
            return Err(format!("The console address must be reachable from the internet: a machine on {} can't reach localhost or a private address.", p.name));
        }
        if !(1..=120).contains(&self.idle_minutes) {
            return Err("Wait between 1 and 120 minutes for more work before stopping.".to_owned());
        }
        if !(1..=MAX_HOURS).contains(&self.max_hours) {
            return Err(format!(
                "A machine can run between 1 and {MAX_HOURS} hours."
            ));
        }
        if !(1..=16).contains(&self.capacity) {
            return Err("Train between 1 and 16 runs at once.".to_owned());
        }
        if !(1..=MAX_MACHINES).contains(&self.machines) {
            return Err(format!(
                "Rent between 1 and {MAX_MACHINES} machines at once."
            ));
        }
        if !self.program_url.is_empty() && https(&self.program_url).is_none() {
            return Err(
                "The download address for mimir-server must be an https address.".to_owned(),
            );
        }
        Ok(())
    }

    /// What is wrong with the credentials, GPU and region.
    fn check_provider(&self, p: &Provider) -> Result<(), String> {
        let (id, secret) = (self.token_id.as_str(), self.token_secret.as_str());
        let half = id.is_empty() != secret.is_empty();
        let wrong = match p.id {
            "modal" if half => "Give both the Modal token id and its secret, or neither to use the console's MODAL_TOKEN_ID and MODAL_TOKEN_SECRET.",
            "modal" if !id.is_empty() && !(id.starts_with("ak-") && secret.starts_with("as-")) => "A Modal token id starts with ak- and its secret with as-. Make one under Settings → API tokens on modal.com.",
            "modal" if !p.takes_modal_gpu(&self.gpu) => {
                return Err(format!("Modal has no GPU called {:?}. Pick one of {}.", self.gpu, p.gpu_ids()));
            }
            // Modal takes any count of a GPU, and places it itself.
            "modal" => return Ok(()),
            "aws" if half => "Give both the AWS access key id and its secret, or neither to use the console's own AWS credentials.",
            "aws" if !id.is_empty() && !(id.starts_with("AKIA") || id.starts_with("ASIA")) => "An AWS access key id starts with AKIA. Make one in IAM for a user allowed to run and terminate EC2 instances.",
            "gcp" if secret.is_empty() => "Paste the JSON key of a Google Cloud service account allowed to create and delete VMs (Compute Instance Admin).",
            "gcp" => gcp::Account::parse(secret).err().unwrap_or(""),
            "runpod" if secret.is_empty() => "Give a RunPod API key, from Settings → API Keys on runpod.io.",
            "lambda" if secret.is_empty() => "Give a Lambda Cloud API key, from API keys in the Lambda Cloud dashboard.",
            "lambda" if self.ssh_key.trim().is_empty() => "Lambda Cloud needs the name of one of your SSH keys there to start a machine, even though the console never uses it.",
            "vast" if secret.is_empty() => "Give a Vast.ai API key, from Account → Keys on vast.ai.",
            _ => "",
        };
        if !wrong.is_empty() {
            return Err(wrong.to_owned());
        }
        if p.gpu(&self.gpu).is_none() {
            return Err(format!(
                "Pick one of the GPUs offered on {}: {}.",
                p.name,
                p.gpu_ids()
            ));
        }
        if !p.regions.is_empty() && !is_region(&self.region) {
            let what = if p.id == "gcp" { "zone" } else { "region" };
            return Err(format!(
                "Name the {what} to start the machine in, such as {}.",
                p.default_region
            ));
        }
        Ok(())
    }
}

/// Whether `r` is a name like us-east-1 or europe-west4-a.
fn is_region(r: &str) -> bool {
    let fits = |b: u8| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-';
    (1..=40).contains(&r.len()) && r.bytes().all(fits)
}

/// The parts of an https address that matter here.
struct Https<'a> {
    host: &'a str,
    path: &'a str,
}

/// Takes an https address apart; `None` when it isn't one.
fn https(url: &str) -> Option<Https<'_>> {
    let (scheme, rest) = url.split_once("://")?;
    if !scheme.eq_ignore_ascii_case("https") || url.bytes().any(|b| b < 0x20 || b == 0x7f) {
        return None;
    }
    let rest = rest.split(['?', '#']).next().unwrap_or(rest);
    let (authority, path) = match rest.find('/') {
        Some(at) => rest.split_at(at),
        None => (rest, ""),
    };
    let place = authority.rsplit_once('@').map_or(authority, |(_, h)| h);
    let (host, port) = match place.strip_prefix('[') {
        Some(v6) => {
            let (host, after) = v6.split_once(']')?;
            (host, after)
        }
        None => match place.find(':') {
            Some(at) => place.split_at(at),
            None => (place, ""),
        },
    };
    let port_ok = port.is_empty()
        || port
            .strip_prefix(':')
            .is_some_and(|p| p.bytes().all(|b| b.is_ascii_digit()));
    let host_ok = !place.is_empty() && !host.bytes().any(|b| b" \\^`{|}%/".contains(&b));
    (port_ok && host_ok).then_some(Https { host, path })
}

/// Whether a machine on the internet can't reach `host`.
fn is_local(host: &str) -> bool {
    let host = host.to_lowercase();
    if host == "localhost" {
        return true;
    }
    if [".localhost", ".local", ".internal"]
        .iter()
        .any(|end| host.ends_with(end))
    {
        return true;
    }
    let v4 = |ip: Ipv4Addr| {
        ip.is_loopback() || ip.is_private() || ip.is_link_local() || ip.is_unspecified()
    };
    match host.parse::<IpAddr>() {
        Ok(IpAddr::V4(ip)) => v4(ip),
        Ok(IpAddr::V6(ip)) => match ip.to_ipv4_mapped() {
            Some(ip) => v4(ip),
            None => {
                let [start, ..] = ip.segments();
                ip.is_loopback()
                    || ip.is_unspecified()
                    || start & 0xfe00 == 0xfc00
                    || start & 0xffc0 == 0xfe80
            }
        },
        Err(_) => false,
    }
}
