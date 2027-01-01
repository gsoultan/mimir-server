// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! The GPU rented by the hour while training waits. The settings live here,
//! sealed in the `cloud.gpu` setting, with the workers its machines join as.
//!
//! Changes to the setting take turns, on every core, so that two of them
//! can't lose one another.

use crate::log;
use std::time::Duration;

use chrono::{DateTime, Utc};
use kakarot::{Code, Ctx, Error, Result};
use kinetio::time::timeout;
use mimir_api::mimir::v1 as pb;
use mimir_arch::gpu::learns_on_gpu;
use mimir_cluster::gpu::{self, Clouds, Config, Console, Extras, Slot};
use mimir_cluster::worker::Key;
use mimir_cluster::{Stop, MAX_TASK_BYTES};
use serde_json::Value;
use stormbreaker::driver::postgres::AsyncPgDb;

use super::service::{caller, invalid, new_token};
use super::store::{self, NewWorker, Waiting};
use super::{fingerprint, Workers};
use crate::accounts::service::{actor, timestamp};
use crate::auth::{internal, Principal};
use crate::settings::store as settings;

/// The setting that holds the rented GPU's config; sealed, like every
/// "cloud." setting.
pub const SETTING: &str = "cloud.gpu";

/// The setting that says whether this server trains runs itself.
const TRAINING: &str = "training";

/// The name of the worker a rented GPU joins as; the ones after it have a
/// number.
const WORKER_NAME: &str = "Rented GPU";

/// The most waiting runs looked at for one a rented machine would take.
const MOST_WAITING: u64 = 500;

/// How long to wait before reading the config again after a failure.
const LOAD_AGAIN: Duration = Duration::from_secs(30);

/// Whether this program would start on a rented machine, which is
/// linux/amd64.
const STARTS_THERE: bool = cfg!(all(target_os = "linux", target_arch = "x86_64"));

/// Whether it would, but as the static build, for Linux without glibc. That
/// can't load a GPU's driver, so a machine paid for its GPU has no use for
/// it.
pub(super) const STATIC: bool = STARTS_THERE && cfg!(target_env = "musl");

/// Whether this program is handed to the rented machines.
pub(super) const SERVES_PROGRAM: bool = STARTS_THERE && !STATIC;

/// Why no GPU is rented for a run that would keep it waiting, and what to
/// do. The run's page goes on saying it once the run is over, so it has to
/// stay true.
const ON_PROCESSOR: &str = "No GPU is rented for this run, because only boosted trees and fine-tunes of language models learn on one. It starts once another worker has room for it, or when \"Training on this console\" is on under Settings → Workers.";

/// The same for one that no worker can be sent.
const TOO_LARGE: &str = "No GPU is rented for this run, because the model it starts from is over 1 GB, which is too large to send to a worker. It starts when \"Training on this console\" is on under Settings → Workers.";

/// How this server's fleet goes about it.
pub(super) fn options() -> gpu::Options {
    let extras = Extras {
        serves_program: SERVES_PROGRAM,
        static_program: STATIC,
        ..Extras::default()
    };
    gpu::Options {
        extras: extras.with_tracing(),
        ..gpu::Options::default()
    }
}

impl Workers {
    /// The stored config, with what it leaves out.
    async fn gpu_config(&self, db: &AsyncPgDb) -> Result<Config> {
        let raw = settings::get(db, self.secrets.as_ref(), SETTING).await?;
        if raw.is_empty() {
            return Ok(Config::default().with_defaults());
        }
        serde_json::from_str::<Config>(&raw)
            .map(Config::with_defaults)
            .map_err(|e| internal("rented GPU setting", e))
    }

    /// Stores a config and hands it to the fleet.
    async fn set_gpu_config(&self, db: &AsyncPgDb, c: &Config) -> Result<()> {
        let raw = serde_json::to_string(c).map_err(|e| internal("rented GPU setting", e))?;
        settings::set(db, self.secrets.as_ref(), SETTING, &raw).await?;
        self.shared().fleet().configure(c.clone());
        self.shared().set_loaded();
        Ok(())
    }

    /// The fleet's config, which it is given the first time it is asked
    /// for.
    pub(crate) async fn rented(&self, db: &AsyncPgDb) -> Result<Config> {
        let shared = self.shared();
        if !shared.is_loaded() {
            let _mine = shared.0.turn.take().await;
            if !shared.is_loaded() {
                shared.fleet().configure(self.gpu_config(db).await?);
                shared.set_loaded();
            }
        }
        Ok(shared.fleet().config())
    }

    /// Whether `id` is a worker a rented machine joins as.
    pub(crate) async fn is_rented(&self, db: &AsyncPgDb, id: &str) -> Result<bool> {
        Ok(joins_as(&self.rented(db).await?).any(|w| w == id))
    }

    fn gpu_proto(&self, c: Config) -> pb::CloudGpu {
        let st = self.shared().fleet().status();
        let small = |n: i64| i32::try_from(n).unwrap_or(i32::MAX);
        pb::CloudGpu {
            enabled: c.enabled,
            provider: c.provider,
            token_id: c.token_id,
            has_token_secret: !c.token_secret.is_empty(),
            gpu: c.gpu,
            region: c.region,
            ssh_key: c.ssh_key,
            console_url: c.console_url,
            idle_minutes: small(c.idle_minutes),
            max_hours: small(c.max_hours),
            capacity: small(c.capacity),
            program_url: c.program_url,
            can_serve_program: SERVES_PROGRAM,
            worker_id: c.worker_id,
            state: st.state.as_str().to_owned(),
            state_time: st.since.map(|t| timestamp(DateTime::<Utc>::from(t))),
            error: st.error,
            machines: small(c.machines),
            running: i32::try_from(st.machines).unwrap_or(i32::MAX),
            stuck: st.stuck,
        }
    }

    pub(super) async fn get_cloud_gpu(
        &self,
        _ctx: Ctx,
        _req: pb::GetCloudGpuRequest,
    ) -> Result<pb::GetCloudGpuResponse> {
        let db = self.db().await?;
        let c = self.rented(&db).await?;
        Ok(pb::GetCloudGpuResponse {
            cloud_gpu: Some(self.gpu_proto(c)),
            providers: gpu::PROVIDERS.iter().map(provider_proto).collect(),
        })
    }

    pub(super) async fn update_cloud_gpu(
        &self,
        ctx: Ctx,
        req: pb::UpdateCloudGpuRequest,
    ) -> Result<pb::UpdateCloudGpuResponse> {
        let p = caller(&ctx)?;
        let db = self.db().await?;
        let c = {
            let _mine = self.shared().0.turn.take().await;
            let mut c = changed(self.gpu_config(&db).await?, &req);
            c.check().map_err(|why| invalid(&why))?;
            if c.enabled {
                if c.program_url.is_empty() && !SERVES_PROGRAM {
                    return Err(invalid(no_program(STATIC)));
                }
                self.ensure_workers(&db, &mut c, p).await?;
            }
            self.set_gpu_config(&db, &c).await?;
            c
        };
        self.record
            .audit(p, "settings.cloud_gpu", "", &said(&c))
            .await;
        self.shared().kick();
        Ok(pb::UpdateCloudGpuResponse {
            cloud_gpu: Some(self.gpu_proto(c)),
        })
    }

    pub(super) async fn stop_cloud_gpu(
        &self,
        ctx: Ctx,
        _req: pb::StopCloudGpuRequest,
    ) -> Result<pb::StopCloudGpuResponse> {
        let p = caller(&ctx)?;
        let db = self.db().await?;
        let c = self.rented(&db).await?;
        self.stop_rented().await.map_err(|why| {
            Error::new(
                Code::UNAVAILABLE,
                format!("The provider didn't stop the machine: {why}"),
            )
        })?;
        self.record
            .audit(
                p,
                "worker.cloud_gpu.stop",
                WORKER_NAME,
                "stopped the rented GPU",
            )
            .await;
        Ok(pb::StopCloudGpuResponse {
            cloud_gpu: Some(self.gpu_proto(c)),
        })
    }

    /// Stops every rented machine that runs now, and those that couldn't be
    /// stopped before. What they teach goes back in the queue, as it was
    /// this console that let them go.
    async fn stop_rented(&self) -> std::result::Result<(), String> {
        for id in joins_as(&self.shared().fleet().config()) {
            self.pool().retire(id, None);
        }
        self.shared().fleet().stop(&Clouds::new()?).await
    }

    /// Makes the workers the machines join as, each its own, unless it has
    /// one already. A worker since removed is made again.
    async fn ensure_workers(&self, db: &AsyncPgDb, c: &mut Config, p: &Principal) -> Result<()> {
        let first = Slot {
            worker_id: std::mem::take(&mut c.worker_id),
            token: std::mem::take(&mut c.token),
            key: std::mem::take(&mut c.key),
        };
        let first = self.ensure_worker(db, first, WORKER_NAME, p).await?;
        (c.worker_id, c.token, c.key) = (first.worker_id, first.token, first.key);
        // `check` keeps the machines to a handful.
        let more = usize::try_from(c.machines - 1).unwrap_or(0);
        if c.more.len() < more {
            c.more.resize_with(more, Slot::default);
        }
        for (i, slot) in c.more.iter_mut().take(more).enumerate() {
            let name = format!("{WORKER_NAME} {}", i + 2);
            *slot = self
                .ensure_worker(db, std::mem::take(slot), &name, p)
                .await?;
        }
        Ok(())
    }

    /// `slot` while its worker is there, else a new worker: a token, and a
    /// key the console makes and records now, so that every machine
    /// started for it is the same worker.
    async fn ensure_worker(
        &self,
        db: &AsyncPgDb,
        slot: Slot,
        name: &str,
        p: &Principal,
    ) -> Result<Slot> {
        let whole = !slot.worker_id.is_empty() && !slot.token.is_empty() && !slot.key.is_empty();
        if whole && store::get(db, &slot.worker_id).await?.is_some() {
            return Ok(slot);
        }
        let (secret, token_hash) = new_token()?;
        let key = Key::new().map_err(|e| internal("worker key", e))?;
        let public = key.public();
        let new = NewWorker {
            name,
            created_by: &actor(p),
            tasks: "train",
            token_hash: &token_hash,
            public_key: Some(&public),
        };
        let w = store::create(db, new).await?;
        let what = format!("for a rented GPU, with key {}", fingerprint(&public));
        self.record.audit(p, "worker.create", &w.name, &what).await;
        Ok(Slot {
            worker_id: w.id,
            token: self.join_token(&secret),
            key: key.to_text(),
        })
    }

    /// Turns renting off when its worker is about to be removed, so that a
    /// GPU isn't started for a worker that no longer exists.
    pub(super) async fn forget_rented(&self, db: &AsyncPgDb, id: &str) -> Result<()> {
        if !self.is_rented(db, id).await? {
            return Ok(());
        }
        let _mine = self.shared().0.turn.take().await;
        let mut c = self.gpu_config(db).await?;
        if c.worker_id == id {
            if let Err(why) = self.stop_rented().await {
                log::warn("rented GPU: stop", &[("error", why.into())]);
            }
            c.enabled = false;
            c.worker_id.clear();
            c.token.clear();
            c.key.clear();
        } else {
            // One of the other machines' workers: only that machine stops,
            // until saving the settings again makes it a new worker.
            for slot in c.more.iter_mut().filter(|s| s.worker_id == id) {
                *slot = Slot::default();
            }
        }
        self.set_gpu_config(db, &c).await
    }

    /// Whether this server trains runs itself when no worker takes them.
    async fn trains_here(&self, db: &AsyncPgDb) -> Result<bool> {
        let options = self.shared().options();
        if !options.local {
            return Ok(false);
        }
        let raw = settings::get(db, self.secrets.as_ref(), TRAINING).await?;
        if raw.is_empty() {
            return Ok(options.train_here);
        }
        let v: Value =
            serde_json::from_str(&raw).map_err(|e| internal("the training setting", e))?;
        Ok(v.get("train_here")
            .and_then(Value::as_bool)
            .unwrap_or(options.train_here))
    }

    /// Whether a training run waits for rented machine `slot`, which joins
    /// as `worker_id`: one placed on it or, for machine 0, one placed
    /// nowhere that nothing connected can take and this server won't train
    /// itself. Workers that share a run teach it on their processors, so no
    /// machine is rented to help the others with one.
    ///
    /// A run that would leave the GPU idle gets no machine. It is told why,
    /// and one that was placed here may go anywhere, or it would wait for
    /// ever.
    pub async fn gpu_wanted(&self, slot: usize, worker_id: &str) -> Result<bool> {
        let db = self.db().await?;
        let runs = store::waiting_runs(&db, MOST_WAITING).await?;
        if runs.is_empty() {
            return Ok(false);
        }
        let here = self.trains_here(&db).await?;
        let pool = self.pool();
        // A kind of a person's own waits for the worker that has its code.
        let idle = |kind: &str| {
            slot == 0 && !here && mimir_arch::lookup(kind).is_some() && !pool.can_train(kind, "")
        };
        let mut wanted = false;
        for run in runs.iter().filter(|run| asks(run, worker_id, idle)) {
            match no_use(&db, run).await? {
                None => wanted = true,
                Some(why) => {
                    if let Some(note) = told(run, why) {
                        store::place_anywhere(&db, &run.id, note).await?;
                        // Something else may have room for it now.
                        self.shared().0.around.training();
                    }
                }
            }
        }
        Ok(wanted)
    }

    /// Looks after the rented GPUs until `stop`: starts one when a run
    /// waits that nothing connected takes, and stops it when idle or past
    /// its hours. One core of one server runs this, for as long as the
    /// server does.
    pub async fn rent_gpus(&self, stop: &Stop) {
        let cloud = match Clouds::new() {
            Ok(cloud) => cloud,
            Err(why) => {
                log::error("rented GPU", &[("error", why.into())]);
                return;
            }
        };
        // Without the config the machines of an earlier start can't be
        // found again, so keep trying.
        while let Err(e) = self.load_rented().await {
            log::error("rented GPU: config", &[("error", (&e.message).into())]);
            if timeout(LOAD_AGAIN, stop.wait()).await.is_ok() {
                return;
            }
        }
        let console = Desk(self.clone());
        self.shared().fleet().run(cloud, console, stop).await;
    }

    async fn load_rented(&self) -> Result<()> {
        let db = self.db().await?;
        self.rented(&db).await.map(drop)
    }
}

/// What the fleet asks this server.
struct Desk(Workers);

impl Console for Desk {
    async fn wanted(&self, slot: usize, worker_id: &str) -> std::result::Result<bool, String> {
        self.0
            .gpu_wanted(slot, worker_id)
            .await
            .map_err(|e| e.message)
    }

    fn online(&self, worker_id: &str) -> bool {
        self.0.pool().online(worker_id)
    }

    fn leaving(&self, worker_id: &str, hours: Option<Duration>) {
        self.0.pool().retire(worker_id, hours);
    }
}

/// The workers a config's machines join as, machine 0's first.
pub(crate) fn joins_as(c: &Config) -> impl Iterator<Item = &str> {
    std::iter::once(c.worker_id.as_str())
        .chain(c.more.iter().map(|m| m.worker_id.as_str()))
        .filter(|id| !id.is_empty())
}

/// Whether a waiting run asks for the machine that joins as `worker_id`: it
/// was placed on it or, placed nowhere, nothing else takes its kind, as
/// `idle` says.
fn asks(run: &Waiting, worker_id: &str, idle: impl Fn(&str) -> bool) -> bool {
    run.run_on == worker_id || (run.run_on.is_empty() && idle(&run.architecture))
}

/// Why a rented GPU would be no use to a run that asks for one; `None` when
/// it is worth its price.
async fn no_use(db: &AsyncPgDb, run: &Waiting) -> Result<Option<&'static str>> {
    let base = run.base_model_id.as_str();
    if !learns_on_gpu(&run.architecture, !base.is_empty()) {
        return Ok(Some(ON_PROCESSOR));
    }
    let bytes = store::base_bytes(db, base).await?;
    let fits = usize::try_from(bytes).is_ok_and(|n| n <= MAX_TASK_BYTES);
    Ok((!fits).then_some(TOO_LARGE))
}

/// What the page of a run says from now on that no GPU is rented for, after
/// what it said already; `None` when it says so and the run may go anywhere.
fn told(run: &Waiting, why: &str) -> Option<String> {
    match run.note.as_str() {
        "" => Some(why.to_owned()),
        said if said.contains(why) => (!run.run_on.is_empty()).then(|| said.to_owned()),
        said => Some(format!("{said} {why}")),
    }
}

/// Why this console can't hand a rented machine its program, and what to do.
fn no_program(is_static: bool) -> &'static str {
    match is_static {
        true => "This console runs the static build of mimir-server, which can't use a GPU, so it has no program for the GPU machine. Give a download address for the ordinary build of mimir-server for linux/amd64.",
        false => "This console doesn't run on linux/amd64, so it can't hand the GPU machine its program. Give a download address for mimir-server for linux/amd64.",
    }
}

/// The config a person asked for: `old`, with what the request says.
fn changed(old: Config, req: &pb::UpdateCloudGpuRequest) -> Config {
    let typed = |s: &str| s.trim().to_owned();
    let mut provider = typed(&req.provider);
    if provider.is_empty() {
        provider = gpu::DEFAULT_PROVIDER.to_owned();
    }
    let mut c = Config {
        enabled: req.enabled,
        token_id: typed(&req.token_id),
        gpu: typed(&req.gpu),
        region: typed(&req.region),
        ssh_key: typed(&req.ssh_key),
        console_url: req.console_url.trim().trim_end_matches('/').to_owned(),
        idle_minutes: i64::from(req.idle_minutes),
        max_hours: i64::from(req.max_hours),
        capacity: i64::from(req.capacity),
        program_url: typed(&req.program_url),
        machines: i64::from(req.machines),
        // Turned on, it finds the machines that are its own from now on.
        copied: old.copied && !req.enabled,
        ..old
    };
    if c.provider != provider {
        // Another provider's credentials are no use here.
        c.token_secret.clear();
        c.provider = provider;
    }
    let secret = req.token_secret.trim();
    if !secret.is_empty() {
        secret.clone_into(&mut c.token_secret);
    }
    if !matches!(c.provider.as_str(), "modal" | "aws") {
        c.token_id.clear(); // These have a key alone.
    } else if c.token_id.is_empty() {
        c.token_secret.clear(); // The console's own environment, then.
    }
    c.with_defaults()
}

/// The setting as a backup's copy is to have it, where renting is off, and
/// whether it was on.
pub fn copied(raw: &str) -> serde_json::Result<(String, bool)> {
    let mut c: Config = serde_json::from_str(raw)?;
    let rented = c.enabled;
    (c.enabled, c.copied) = (false, true);
    Ok((serde_json::to_string(&c)?, rented))
}

/// What the audit log says of a config.
fn said(c: &Config) -> String {
    if !c.enabled {
        return "off".to_owned();
    }
    let name = gpu::provider(&c.provider).map_or("", |p| p.name);
    let mut what = format!(
        "rents a {} on {name} when training waits; stops after {} idle minutes",
        c.gpu, c.idle_minutes
    );
    if c.machines > 1 {
        what.push_str(&format!("; up to {} at once", c.machines));
    }
    what
}

/// A provider and the machines to pick from there. A run uses one GPU, so
/// those with several, which cost as many times more, aren't offered; one
/// picked before stays as it is.
fn provider_proto(p: &gpu::Provider) -> pb::CloudGpuProvider {
    pb::CloudGpuProvider {
        id: p.id.to_owned(),
        name: p.name.to_owned(),
        gpus: p
            .gpus
            .iter()
            .filter(|g| g.count == 1)
            .map(|g| pb::CloudGpuChoice {
                id: g.id.to_owned(),
                label: g.label.to_owned(),
            })
            .collect(),
        default_gpu: p.default_gpu.to_owned(),
        regions: p.regions.iter().map(|r| (*r).to_owned()).collect(),
        default_region: p.default_region.to_owned(),
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    fn run(architecture: &str, run_on: &str) -> Waiting {
        Waiting {
            id: "run".into(),
            architecture: architecture.into(),
            run_on: run_on.into(),
            ..Waiting::default()
        }
    }

    #[test]
    fn a_run_asks_for_the_machine_it_was_placed_on_or_that_alone_takes_it() {
        let asks = |run_on: &str, idle: bool| asks(&run("table-boost", run_on), "gpu", |_| idle);
        assert!(asks("gpu", false) && asks("gpu", true));
        assert!(!asks("else", true));
        assert!(asks("", true));
        assert!(!asks("", false));
    }

    #[test]
    fn a_run_no_gpu_is_rented_for_is_told_once() {
        let mut waits = run("photo-cnn", "");
        assert_eq!(told(&waits, "Why.").as_deref(), Some("Why."));
        waits.note = "Why.".into();
        assert_eq!(told(&waits, "Why."), None);
        // What it says already stays.
        waits.note = "Learned from 5 new rows.".into();
        let note = "Learned from 5 new rows. Why.";
        assert_eq!(told(&waits, "Why.").as_deref(), Some(note));
        // One placed on the machine is let go, whatever it says.
        waits = run("photo-cnn", "gpu");
        waits.note = note.into();
        assert_eq!(told(&waits, "Why.").as_deref(), Some(note));
    }

    #[test]
    fn a_console_without_a_program_for_the_machine_says_what_to_give() {
        let elsewhere = no_program(false);
        assert!(elsewhere.starts_with("This console doesn't run on linux/amd64"));
        assert!(elsewhere.ends_with("Give a download address for mimir-server for linux/amd64."));
        let fixed = no_program(true);
        assert!(fixed.starts_with("This console runs the static build of mimir-server"));
        assert!(fixed.ends_with("for the ordinary build of mimir-server for linux/amd64."));
    }

    #[test]
    fn a_change_keeps_what_still_fits() {
        let old = Config {
            enabled: true,
            provider: "modal".into(),
            token_id: "ak-1".into(),
            token_secret: "as-1".into(),
            worker_id: "w".into(),
            ..Config::default()
        };
        let asked = |provider: &str, id: &str, secret: &str| pb::UpdateCloudGpuRequest {
            enabled: true,
            provider: provider.into(),
            token_id: id.into(),
            token_secret: secret.into(),
            console_url: " https://mimir.example.com// ".into(),
            ..pb::UpdateCloudGpuRequest::default()
        };
        // The secret stays while the provider does.
        let c = changed(old.clone(), &asked("", " ak-2 ", ""));
        assert_eq!(
            (c.provider.as_str(), c.token_id.as_str()),
            ("modal", "ak-2")
        );
        assert_eq!(
            (c.token_secret.as_str(), c.worker_id.as_str()),
            ("as-1", "w")
        );
        assert_eq!(c.console_url, "https://mimir.example.com");
        assert_eq!((c.idle_minutes, c.max_hours, c.machines), (5, 6, 1));
        // No id: the console's own environment.
        assert_eq!(
            changed(old.clone(), &asked("modal", "", "x")).token_secret,
            ""
        );
        // Another provider has its own, and one with a key alone no id.
        assert_eq!(
            changed(old.clone(), &asked("aws", "AKIA", "")).token_secret,
            ""
        );
        let c = changed(old, &asked("vast", "ak", " key "));
        assert_eq!((c.token_id.as_str(), c.token_secret.as_str()), ("", "key"));
    }

    /// What a backup's copy rents, it rents for the other console, until a
    /// person turns it on here.
    #[test]
    fn a_copy_rents_nothing_until_it_is_turned_on() {
        let old = Config {
            enabled: true,
            worker_id: "w".into(),
            token_secret: "as-1".into(),
            ..Config::default()
        };
        let raw = serde_json::to_string(&old).unwrap();
        assert!(!raw.contains("copied"), "{raw}");
        let (raw, rented) = copied(&raw).unwrap();
        assert!(rented);
        let copy: Config = serde_json::from_str(&raw).unwrap();
        let off = Config {
            enabled: false,
            copied: true,
            ..old.clone()
        };
        assert_eq!(copy, off);
        assert_eq!(copied(&raw).unwrap(), (raw, false));
        let save = |enabled| {
            let asked = pb::UpdateCloudGpuRequest {
                enabled,
                ..pb::UpdateCloudGpuRequest::default()
            };
            let c = changed(copy.clone(), &asked);
            (c.copied, c.worker_id)
        };
        assert_eq!(save(false), (true, "w".into()));
        assert_eq!(save(true), (false, "w".into()));
        assert!(copied("nothing").is_err());
    }

    #[test]
    fn the_log_says() {
        let mut c = Config {
            enabled: true,
            provider: "modal".into(),
            gpu: "A10".into(),
            idle_minutes: 5,
            machines: 1,
            ..Config::default()
        };
        assert_eq!(
            said(&c),
            "rents a A10 on Modal when training waits; stops after 5 idle minutes"
        );
        c.machines = 3;
        assert!(said(&c).ends_with("; stops after 5 idle minutes; up to 3 at once"));
        c.enabled = false;
        assert_eq!(said(&c), "off");
    }
}
