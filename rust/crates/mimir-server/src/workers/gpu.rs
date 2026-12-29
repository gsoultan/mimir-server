// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! The GPU rented by the hour while training waits: internal/api's gpu.go,
//! over the fleet in `mimir-cluster`. The settings live here, sealed in
//! the `cloud.gpu` setting, with the workers its machines join as.
//!
//! Changes to the setting take turns, on every core, so that two of them
//! can't lose one another.

use crate::log;
use std::time::Duration;

use chrono::{DateTime, Utc};
use kakarot::{Code, Ctx, Error, Result};
use kinetio::time::timeout;
use mimir_api::mimir::v1 as pb;
use mimir_cluster::gpu::{self, Clouds, Config, Console, Extras, Slot};
use mimir_cluster::worker::Key;
use mimir_cluster::Stop;
use serde_json::Value;
use stormbreaker::driver::postgres::AsyncPgDb;

use super::service::{caller, invalid, new_token};
use super::store::{self, NewWorker, Waiting};
use super::{fingerprint, Workers};
use crate::accounts::service::{actor, timestamp};
use crate::auth::{internal, Principal};
use crate::models::archs::{Registry, WRITTEN};
use crate::settings::store as settings;

/// The setting that holds the rented GPU's config; sealed, like every
/// "cloud." setting.
const SETTING: &str = "cloud.gpu";

/// The setting that says whether this server trains runs itself.
const TRAINING: &str = "training";

/// The name of the worker a rented GPU joins as; the ones after it have a
/// number.
const WORKER_NAME: &str = "Rented GPU";

/// The most waiting runs looked at for one a rented machine would take.
const MOST_WAITING: u64 = 500;

/// How long to wait before reading the config again after a failure.
const LOAD_AGAIN: Duration = Duration::from_secs(30);

/// Whether this program runs on a rented machine, which is linux/amd64.
pub(super) const SERVES_PROGRAM: bool = cfg!(all(target_os = "linux", target_arch = "x86_64"));

/// How this server's fleet goes about it.
pub(super) fn options() -> gpu::Options {
    let extras = Extras {
        serves_program: SERVES_PROGRAM,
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
    pub(super) async fn is_rented(&self, db: &AsyncPgDb, id: &str) -> Result<bool> {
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
                    return Err(invalid("This console doesn't run on linux/amd64, so it can't hand the GPU machine its program. Give a download address for mimir-server for linux/amd64."));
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

    /// Stops every rented machine that runs now.
    async fn stop_rented(&self) -> std::result::Result<(), String> {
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

    /// Whether a training run waits that rented machine `slot`, which joins
    /// as `worker_id`, would take: one placed on it; for machine 0, one
    /// placed nowhere that nothing connected can take and this server won't
    /// train itself; or one asked to be split between more workers than are
    /// connected without the rented machines, by at least slot+1, which
    /// rented machines 0 to slot make up.
    pub async fn gpu_wanted(&self, slot: usize, worker_id: &str) -> Result<bool> {
        let db = self.db().await?;
        let runs = store::waiting_runs(&db, MOST_WAITING).await?;
        if runs.is_empty() {
            return Ok(false);
        }
        let rented = self.rented(&db).await?;
        let here = self.trains_here(&db).await?;
        let pool = self.pool();
        let own = |arch: &str| {
            let ids = pool.group_workers(arch);
            let rented = |id: &&String| joins_as(&rented).any(|w| w == id.as_str());
            ids.len() - ids.iter().filter(rented).count()
        };
        let idle = |arch: &str| slot == 0 && !here && !pool.can_train(arch, "");
        Ok(runs
            .iter()
            .any(|run| wants(run, slot, worker_id, own, idle)))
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
}

/// The workers a config's machines join as, machine 0's first.
pub(crate) fn joins_as(c: &Config) -> impl Iterator<Item = &str> {
    std::iter::once(c.worker_id.as_str())
        .chain(c.more.iter().map(|m| m.worker_id.as_str()))
        .filter(|id| !id.is_empty())
}

/// Whether one waiting run wants machine `slot`. `own` counts the workers
/// that aren't rented and could share a run of a model type; `idle` says
/// that nothing else takes one.
fn wants(
    run: &Waiting,
    slot: usize,
    worker_id: &str,
    own: impl Fn(&str) -> usize,
    idle: impl Fn(&str) -> bool,
) -> bool {
    // This server's own program, which a rented machine runs, teaches
    // every built-in type but the language models.
    let built_in = Registry::default();
    let Some(a) = built_in
        .lookup(&run.architecture)
        .filter(|a| a.answers != WRITTEN)
    else {
        return false;
    };
    if run.run_on == worker_id {
        return true;
    }
    if !run.run_on.is_empty() {
        return false;
    }
    if run.workers > 1 && a.splits {
        let need = usize::try_from(run.workers).unwrap_or(usize::MAX);
        return slot < need.saturating_sub(own(&run.architecture));
    }
    idle(&run.architecture)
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
        what.push_str(&format!(
            "; up to {} at once for a run split between workers",
            c.machines
        ));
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
mod tests {
    use super::*;

    fn run(architecture: &str, run_on: &str, workers: i64) -> Waiting {
        Waiting {
            architecture: architecture.into(),
            run_on: run_on.into(),
            workers,
        }
    }

    /// `wants` with `own` workers that aren't rented.
    fn asks(run: &Waiting, slot: usize, own: usize, idle: bool) -> bool {
        wants(run, slot, "gpu", |_| own, |_| idle && slot == 0)
    }

    #[test]
    fn a_run_wants_the_machine_it_lacks() {
        // Placed on it, or on another.
        assert!(asks(&run("table-mlp", "gpu", 0), 0, 0, false));
        assert!(asks(&run("table-mlp", "gpu", 0), 1, 0, false));
        assert!(!asks(&run("table-mlp", "else", 0), 0, 0, true));
        // Placed nowhere: machine 0, when nothing else takes it.
        assert!(asks(&run("table-mlp", "", 0), 0, 0, true));
        assert!(!asks(&run("table-mlp", "", 0), 0, 0, false));
        assert!(!asks(&run("table-mlp", "", 1), 1, 0, true));
        // Only someone's own worker teaches these.
        assert!(!asks(&run("their-own", "gpu", 0), 0, 0, true));
        assert!(!asks(&run("language-model", "gpu", 0), 0, 0, true));
        // Split between four, with two there: machines 0 and 1.
        let split = run("table-mlp", "", 4);
        let wanted: Vec<bool> = (0..4).map(|slot| asks(&split, slot, 2, true)).collect();
        assert_eq!(wanted, [true, true, false, false]);
        assert!(!asks(&split, 0, 9, true));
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

    #[test]
    fn the_log_says_what_go_says() {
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
        assert!(said(&c).ends_with("; up to 3 at once for a run split between workers"));
        c.enabled = false;
        assert_eq!(said(&c), "off");
    }
}
