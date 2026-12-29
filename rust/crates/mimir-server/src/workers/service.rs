// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! `WorkerService`, answered as internal/api's workers.go and placement.go
//! answer it, and `ModelService`'s SetModelWorker. The workers' own call,
//! Link, is in [`link`](super::link).

use std::collections::HashMap;
use std::rc::Rc;

use chrono::{Duration, Utc};
use kakarot::grpcx::{self, Named};
use kakarot::{Code, Ctx, Endpoint, Error, Result};
use mimir_api::mimir::v1 as pb;
use mimir_cluster::{Status, Work};
use mimir_store as tables;
use stormbreaker::driver::postgres::AsyncPgDb;

use super::store::{self, Item, NewWorker, Placement};
use super::{fingerprint, host_of, WorkerCalls, Workers, PREFIX};
use crate::accounts::service::{actor, clean_name, timestamp, valid_id};
use crate::auth::{self, internal, Guard, Principal};
use crate::models::proto::model_proto;
use crate::models::service::ModelService;
use crate::models::store as models;
use crate::password;
use crate::scorings::models::job_status;
use crate::text::go_quote;

kakarot::grpc_service!(pub WorkerService = "mimir.v1.WorkerService");

/// About how many points a worker's charts have.
const CHART_POINTS: i64 = 240;

/// How many of a worker's events its page shows.
const EVENTS: u64 = 10;

/// The connected links of each worker, by its id.
type Live = HashMap<String, Vec<Status>>;

impl Workers {
    /// The service: the calls people make behind `guard`, and the workers'
    /// own Link, which checks its caller itself.
    pub fn service(&self, guard: &Guard) -> WorkerCalls {
        let s = Rc::new(self.clone());
        let svc = grpcx::Service::<WorkerService>::new(&[]);
        svc.intercept(guard.interceptor());
        svc.unary("ListWorkers", endpoint(&s, Workers::list_workers));
        svc.unary("CreateWorker", endpoint(&s, Workers::create_worker));
        svc.unary("DeleteWorker", endpoint(&s, Workers::delete_worker));
        svc.unary("GetWorker", endpoint(&s, Workers::get_worker));
        svc.unary(
            "ReplaceWorkerToken",
            endpoint(&s, Workers::replace_worker_token),
        );
        svc.unary("SetWorkerTasks", endpoint(&s, Workers::set_worker_tasks));
        svc.unary(
            "SetWorkerReadData",
            endpoint(&s, Workers::set_worker_read_data),
        );
        svc.unary(
            "ListWorkerChoices",
            endpoint(&s, Workers::list_worker_choices),
        );
        svc.unary("GetCloudGpu", endpoint(&s, Workers::get_cloud_gpu));
        svc.unary("UpdateCloudGpu", endpoint(&s, Workers::update_cloud_gpu));
        svc.unary("StopCloudGpu", endpoint(&s, Workers::stop_cloud_gpu));
        WorkerCalls::new(svc, s)
    }

    /// Adds the call that places a model to the service of the models.
    pub fn add_model_calls(&self, svc: &grpcx::Service<ModelService>) {
        let s = Rc::new(self.clone());
        svc.unary("SetModelWorker", endpoint(&s, Workers::set_model_worker));
    }

    /// The connected links, by worker.
    fn live(&self) -> Live {
        let mut out = Live::new();
        for st in self.pool().statuses() {
            out.entry(st.join.worker.id.clone()).or_default().push(st);
        }
        out
    }

    /// A registered worker, or that there is none in plain words.
    pub(crate) async fn worker(&self, db: &AsyncPgDb, id: &str) -> Result<tables::Worker> {
        let missing = || not_found("That worker doesn't exist anymore. Pick another one.");
        if !valid_id(id) {
            return Err(missing());
        }
        store::get(db, id).await?.ok_or_else(missing)
    }

    async fn list_workers(
        &self,
        _ctx: Ctx,
        _req: pb::ListWorkersRequest,
    ) -> Result<pb::ListWorkersResponse> {
        let db = self.db().await?;
        let rows = store::list(&db).await?;
        let placed = store::placement(&db).await?;
        let live = self.live();
        Ok(pb::ListWorkersResponse {
            workers: rows.iter().map(|w| view(w, &live, &placed)).collect(),
            secure_join: !self.shared().options().pin.is_empty(),
        })
    }

    async fn create_worker(
        &self,
        ctx: Ctx,
        req: pb::CreateWorkerRequest,
    ) -> Result<pb::CreateWorkerResponse> {
        let p = caller(&ctx)?;
        let name = clean_name("worker", &req.name)?;
        let tasks = clean_tasks(&req.tasks)?;
        let (secret, token_hash) = new_token()?;
        let db = self.db().await?;
        let new = NewWorker {
            name: &name,
            created_by: &actor(p),
            tasks,
            token_hash: &token_hash,
            public_key: None,
        };
        let w = store::create(&db, new).await?;
        self.record
            .audit(p, "worker.create", &w.name, takes(tasks, ""))
            .await;
        Ok(pb::CreateWorkerResponse {
            worker: Some(worker_proto(&w)),
            token: self.join_token(&secret),
        })
    }

    async fn delete_worker(
        &self,
        ctx: Ctx,
        req: pb::DeleteWorkerRequest,
    ) -> Result<pb::DeleteWorkerResponse> {
        let p = caller(&ctx)?;
        let missing = || not_found("No such worker.");
        if !valid_id(&req.id) {
            return Err(missing());
        }
        let db = self.db().await?;
        let w = store::get(&db, &req.id).await?.ok_or_else(missing)?;
        self.forget_rented(&db, &w.id).await?;
        store::delete(&db, &w.id).await?;
        self.pool().drop_worker(&w.id);
        self.record.audit(p, "worker.delete", &w.name, "").await;
        Ok(pb::DeleteWorkerResponse {})
    }

    /// One worker's page.
    async fn get_worker(
        &self,
        _ctx: Ctx,
        req: pb::GetWorkerRequest,
    ) -> Result<pb::GetWorkerResponse> {
        let db = self.db().await?;
        let w = self.worker(&db, &req.id).await?;
        let hours = match req.hours {
            0 => 1,
            h @ (1 | 24 | 168) => h,
            _ => return Err(invalid("Chart 1, 24 or 168 hours.")),
        };
        let placed = store::placement(&db).await?;
        let live = self.live();
        let since = Utc::now() - Duration::hours(i64::from(hours));
        let samples = store::samples(&db, &w.id, since, CHART_POINTS).await?;
        let links = live.get(&w.id).map_or(&[][..], Vec::as_slice);
        let tasks = self.tasks(&db, links).await?;
        let models = store::models_on(&db, &w.id).await?;
        let runs = store::runs_on(&db, &w).await?;
        let log = self
            .log
            .get()
            .await
            .map_err(|e| internal("log database", e))?;
        let events = store::events(&log, &w.name, EVENTS).await?;
        Ok(pb::GetWorkerResponse {
            worker: Some(view(&w, &live, &placed)),
            samples: samples.into_iter().map(sample_proto).collect(),
            tasks,
            models: models.into_iter().map(|m| item(m, String::new())).collect(),
            runs: runs
                .into_iter()
                .map(|r| {
                    let status = status_word(r.status);
                    item(r, status)
                })
                .collect(),
            events: events
                .into_iter()
                .map(|e| pb::WorkerItem {
                    id: e.id,
                    name: e.action,
                    status: e.detail,
                    time: Some(timestamp(e.time)),
                })
                .collect(),
        })
    }

    /// What a worker is doing now: training runs one by one, predictions
    /// counted per model.
    async fn tasks(&self, db: &AsyncPgDb, links: &[Status]) -> Result<Vec<pb::WorkerTask>> {
        let mut out: Vec<pb::WorkerTask> = Vec::new();
        // Where each model's predictions are in `out`, and since when.
        let mut asked = HashMap::new();
        for task in links.iter().flat_map(|st| &st.tasks) {
            let at = task.started;
            match &task.work {
                Work::Train { job_id } => out.push(pb::WorkerTask {
                    kind: "train".to_owned(),
                    job_id: job_id.clone(),
                    job_name: store::run_name(db, job_id).await?,
                    start_time: Some(timestamp(at)),
                    count: 1,
                    ..pb::WorkerTask::default()
                }),
                Work::Predict { model_id } => {
                    let (i, since) = asked.entry(model_id).or_insert((out.len(), at));
                    if let Some(seen) = out.get_mut(*i) {
                        seen.count += 1;
                        if at < *since {
                            *since = at;
                            seen.start_time = Some(timestamp(at));
                        }
                        continue;
                    }
                    out.push(pb::WorkerTask {
                        kind: "predict".to_owned(),
                        model_id: model_id.clone(),
                        model_name: store::model_name(db, model_id).await?,
                        start_time: Some(timestamp(at)),
                        count: 1,
                        ..pb::WorkerTask::default()
                    });
                }
            }
        }
        Ok(out)
    }

    /// Gives a worker a new token and cuts off the old one.
    async fn replace_worker_token(
        &self,
        ctx: Ctx,
        req: pb::ReplaceWorkerTokenRequest,
    ) -> Result<pb::ReplaceWorkerTokenResponse> {
        let p = caller(&ctx)?;
        let db = self.db().await?;
        let w = self.worker(&db, &req.id).await?;
        if self.is_rented(&db, &w.id).await? {
            return Err(precondition("The console keeps this worker's token for the GPU it rents. To give it a new one, remove the worker and turn renting a GPU on again."));
        }
        let (secret, token_hash) = new_token()?;
        if !store::replace_token(&db, &w.id, &token_hash).await? {
            return Err(internal("replace worker token", "gone"));
        }
        self.pool().drop_worker(&w.id);
        self.note(
            p,
            "worker.token",
            &w.name,
            "made a new token; the old one stopped working",
        )
        .await;
        Ok(pb::ReplaceWorkerTokenResponse {
            token: self.join_token(&secret),
        })
    }

    /// Tells a worker what to take, from its page.
    async fn set_worker_tasks(
        &self,
        ctx: Ctx,
        req: pb::SetWorkerTasksRequest,
    ) -> Result<pb::SetWorkerTasksResponse> {
        let p = caller(&ctx)?;
        let db = self.db().await?;
        let mut w = self.worker(&db, &req.id).await?;
        let tasks = clean_tasks(&req.tasks)?;
        if !store::set_tasks(&db, &w.id, tasks).await? {
            return Err(gone());
        }
        self.pool().set_tasks(&w.id, tasks);
        tasks.clone_into(&mut w.tasks);
        let what = takes(tasks, "takes what it was started with");
        self.note(p, "worker.tasks", &w.name, what).await;
        self.shared().kick();
        let placed = store::placement(&db).await?;
        Ok(pb::SetWorkerTasksResponse {
            worker: Some(view(&w, &self.live(), &placed)),
        })
    }

    /// Turns on or off, from the worker's page, whether it reads databases
    /// on its network for the connections that name it.
    async fn set_worker_read_data(
        &self,
        ctx: Ctx,
        req: pb::SetWorkerReadDataRequest,
    ) -> Result<pb::SetWorkerReadDataResponse> {
        let p = caller(&ctx)?;
        let db = self.db().await?;
        let mut w = self.worker(&db, &req.id).await?;
        let on = req.read_data;
        if !store::set_read_data(&db, &w.id, on).await? {
            return Err(gone());
        }
        self.pool().set_read_data(&w.id, on);
        w.read_data = on;
        let what = if on {
            "reads databases on its network for the connections that name it"
        } else {
            "stopped reading databases for connections"
        };
        self.note(p, "worker.read_data", &w.name, what).await;
        let placed = store::placement(&db).await?;
        Ok(pb::SetWorkerReadDataResponse {
            worker: Some(view(&w, &self.live(), &placed)),
        })
    }

    /// The short list of workers a model or run can be placed on.
    async fn list_worker_choices(
        &self,
        _ctx: Ctx,
        _req: pb::ListWorkerChoicesRequest,
    ) -> Result<pb::ListWorkerChoicesResponse> {
        let db = self.db().await?;
        let rows = store::list(&db).await?;
        let live = self.live();
        Ok(pb::ListWorkerChoicesResponse {
            workers: rows.iter().map(|w| choice(w, &live)).collect(),
        })
    }

    /// Places a model on one worker, or back on automatic.
    async fn set_model_worker(
        &self,
        ctx: Ctx,
        req: pb::SetModelWorkerRequest,
    ) -> Result<pb::SetModelWorkerResponse> {
        let p = caller(&ctx)?;
        let db = self.db().await?;
        let mut m = model(&db, p, &req.id).await?;
        let reg = models::registry(&db).await?;
        let mut place = "any worker".to_owned();
        if !req.worker_id.is_empty() {
            if let Some(a) = reg.lookup(&m.architecture).filter(|a| a.on_console) {
                return Err(precondition(&format!(
                    "{} models run on the console itself, not on workers.",
                    a.title
                )));
            }
            let w = self.worker(&db, &req.worker_id).await?;
            if self.pool().training_only(&w.id) {
                return Err(precondition(&format!("{} only teaches models (it was started with -tasks train). Pick a worker that runs them.", w.name)));
            }
            place = w.name;
        }
        if !store::set_model_worker(&db, &m.id, &req.worker_id).await? {
            return Err(no_model(&m.id));
        }
        m.worker_id = req.worker_id;
        self.shared().0.around.forget(&m.id);
        if !m.worker_id.is_empty() {
            // Pinned to one worker, the others never answer it again.
            self.pool().forget(&m.id, &m.worker_id);
        }
        // Its new home gets the weights now, not with the first question.
        self.warm_model(&m.id);
        self.record
            .audit(p, "model.worker", &m.name, &format!("runs on {place}"))
            .await;
        Ok(pb::SetModelWorkerResponse {
            model: Some(model_proto(&m, &reg)),
        })
    }

    /// Records an event about a worker, which is no team's.
    pub(super) async fn note(&self, p: &Principal, action: &str, worker: &str, detail: &str) {
        self.record
            .audit_in("", &actor(p), action, worker, detail)
            .await;
    }
}

/// A new worker token and what its row keeps of it.
pub(super) fn new_token() -> Result<(String, String)> {
    password::new_token(PREFIX).ok_or_else(|| internal("worker token", "no randomness"))
}

/// One of the caller's team's models that the caller may reach; any other
/// reads as missing, so the ids don't leak.
async fn model(db: &AsyncPgDb, p: &Principal, id: &str) -> Result<tables::MlModel> {
    if !valid_id(id) {
        return Err(no_model(id));
    }
    models::model(db, id)
        .await?
        .filter(|m| m.team_id.as_deref().unwrap_or("") == p.team() && p.access.allows(&m.id))
        .ok_or_else(|| no_model(id))
}

/// Checks what a worker is told to take: "all", "train", "serve", or ""
/// for what it was started with.
fn clean_tasks(typed: &str) -> Result<&'static str> {
    match typed.trim().to_lowercase().as_str() {
        "" => Ok(""),
        "all" => Ok("all"),
        "train" => Ok("train"),
        "serve" => Ok("serve"),
        _ => Err(invalid("A worker takes all work, train (training runs only) or serve (predictions only); leave it empty to use what the worker was started with.")),
    }
}

/// What the audit log says a worker takes; `own` when that is left to it.
fn takes(tasks: &str, own: &'static str) -> &'static str {
    match tasks {
        "all" => "takes predictions and training runs",
        "train" => "takes training runs only",
        "serve" => "takes predictions only",
        _ => own,
    }
}

/// What a worker's row says of it.
fn worker_proto(w: &tables::Worker) -> pb::Worker {
    pb::Worker {
        id: w.id.clone(),
        name: w.name.clone(),
        created_by: w.created_by.clone(),
        create_time: Some(timestamp(w.create_time)),
        last_seen: w.last_seen.map(timestamp),
        tasks: w.tasks.clone(),
        ..pb::Worker::default()
    }
}

fn count(n: usize) -> i32 {
    i32::try_from(n).unwrap_or(i32::MAX)
}

/// A count of rows kept for a worker, 0 when there are none.
fn placed(counts: &HashMap<String, i64>, id: &str) -> i32 {
    let n = counts.get(id).copied().unwrap_or(0);
    i32::try_from(n).unwrap_or(i32::MAX)
}

/// A worker as the pages about workers show it.
fn view(w: &tables::Worker, live: &Live, p: &Placement) -> pb::Worker {
    let mut out = worker_proto(w);
    out.models = placed(&p.models, &w.id);
    out.waiting = placed(&p.waiting, &w.id);
    if let Some(key) = w.public_key.as_deref().filter(|k| !k.is_empty()) {
        out.key_fingerprint = fingerprint(key);
    }
    out.address = host_of(&w.last_address);
    let links = live.get(&w.id).map_or(&[][..], Vec::as_slice);
    for st in links {
        add_link(&mut out, st);
        out.last_seen = Some(timestamp(Utc::now()));
        out.cpus = st.hello.cpus;
        out.memory_bytes = st.hello.memory_bytes;
        out.gpus = st.hello.gpus;
        out.version.clone_from(&st.hello.version);
        out.address = host_of(&st.join.addr);
        out.stats.clone_from(&st.stats);
        out.security.clone_from(&st.join.security);
        out.tls_version.clone_from(&st.join.tls_version);
    }
    out.connect_time = links.iter().map(|st| st.since).min().map(timestamp);
    out.read_data = w.read_data;
    out.reads_data = out.can_read_data && w.read_data;
    out
}

/// A worker as something to place a model or run on.
fn choice(w: &tables::Worker, live: &Live) -> pb::Worker {
    let mut out = pb::Worker {
        id: w.id.clone(),
        name: w.name.clone(),
        read_data: w.read_data,
        ..pb::Worker::default()
    };
    for st in live.get(&w.id).into_iter().flatten() {
        add_link(&mut out, st);
    }
    out.reads_data = out.can_read_data && w.read_data;
    out
}

/// Adds what one of a worker's links says: what it can do is the last
/// one's word, the room it has is all of theirs together.
fn add_link(out: &mut pb::Worker, st: &Status) {
    out.online = true;
    out.device.clone_from(&st.hello.device);
    out.architectures.clone_from(&st.hello.architectures);
    out.trains = st.trains;
    out.training_only = st.training_only;
    out.can_read_data |= st.hello.reads_data;
    out.capacity = out.capacity.saturating_add(st.hello.capacity);
    out.busy = out.busy.saturating_add(count(st.busy));
}

fn sample_proto(x: tables::WorkerSample) -> pb::WorkerSample {
    let small = |n: i64| i32::try_from(n).unwrap_or(i32::MAX);
    pb::WorkerSample {
        time: Some(timestamp(x.time)),
        cpu_percent: x.cpu_percent,
        memory_used_bytes: x.memory_used,
        memory_total_bytes: x.memory_total,
        disk_used_bytes: x.disk_used,
        disk_total_bytes: x.disk_total,
        busy: small(x.busy),
        capacity: small(x.capacity),
    }
}

fn item(i: Item, status: String) -> pb::WorkerItem {
    pb::WorkerItem {
        id: i.id,
        name: i.name,
        status,
        time: Some(timestamp(i.time)),
    }
}

/// A run's status in one word, such as "succeeded".
fn status_word(status: i32) -> String {
    job_status(status)
        .as_str_name()
        .trim_start_matches("JOB_STATUS_")
        .to_lowercase()
}

/// An endpoint calling `f` on the shared state.
fn endpoint<Req, Resp, F>(s: &Rc<Workers>, f: F) -> Endpoint<Req, Resp>
where
    Req: 'static,
    Resp: 'static,
    F: AsyncFn(&Workers, Ctx, Req) -> Result<Resp> + 'static,
{
    let s = s.clone();
    let f = Rc::new(f);
    Endpoint::new(async move |ctx: Ctx, req: Req| f(&s, ctx, req).await)
}

pub(super) fn caller(ctx: &Ctx) -> Result<&Principal> {
    auth::principal(ctx).ok_or_else(|| Error::new(Code::UNAUTHORIZED, "Sign in to continue."))
}

pub(super) fn invalid(msg: &str) -> Error {
    Error::new(Code::INVALID, msg.to_owned())
}

fn precondition(msg: &str) -> Error {
    Error::new(auth::failed_precondition(), msg.to_owned())
}

fn not_found(msg: &str) -> Error {
    Error::new(Code::NOT_FOUND, msg.to_owned())
}

/// The worker was removed while the call ran.
fn gone() -> Error {
    not_found("That worker doesn't exist anymore.")
}

fn no_model(id: &str) -> Error {
    not_found(&format!("No model with id {}.", go_quote(id)))
}

/// The paths served, for the front: Link too, and the program a rented
/// machine downloads.
pub fn paths(svc: &WorkerCalls) -> Vec<String> {
    let methods = svc.methods().into_iter().chain(["Link".to_owned()]);
    methods
        .map(|m| format!("/{}/{m}", WorkerService::NAME))
        .chain([mimir_cluster::gpu::PROGRAM_PATH.to_owned()])
        .collect()
}
