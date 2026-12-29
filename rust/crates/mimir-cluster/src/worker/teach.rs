// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! Teaching a model for the server, alone or with other workers.

use std::fmt;
use std::pin::pin;
use std::rc::Rc;
use std::sync::{Mutex, TryLockError};
use std::time::{Duration, Instant};

use kinetio::future::{select, Either};
use kinetio::sync::mpsc::{self, Receiver, Sender};
use mimir_api::mimir::v1 as pb;
use pb::link_request::Body as Say;

use super::session::Link;
use super::work::{aside, LOW_MEMORY};
use super::Tasks;
use crate::event::{lock, wait_here, Stop, Why};
use crate::memguard::Level;

/// How often a step within a pass is worth telling; a pass always is.
const TELL_EVERY: Duration = Duration::from_secs(1);

/// How a training run goes.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Progress {
    /// The pass under way, from 1.
    pub epoch: i32,
    /// The step within it; 0 when a pass has just ended or begun.
    pub step: i32,
    /// How many steps a pass takes.
    pub steps: i32,
    /// The passes finished so far.
    pub history: Vec<pb::EpochResult>,
}

type Tell = Box<dyn Fn(Progress) + Send + Sync>;

/// What a run is given besides its task: whether to stop, whom to tell how
/// it goes, and those it learns together with.
pub struct Run {
    stop: Stop,
    tell: Tell,
    group: Option<Group>,
}

impl fmt::Debug for Run {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Run")
            .field("stop", &self.stop)
            .field("group", &self.group)
            .finish_non_exhaustive()
    }
}

impl Run {
    /// A run taught by this machine alone.
    pub fn new(stop: Stop, tell: impl Fn(Progress) + Send + Sync + 'static) -> Run {
        Run {
            stop,
            tell: Box::new(tell),
            group: None,
        }
    }

    /// Whether to stop, and why. Ask it at every step.
    pub fn stopped(&self) -> Option<Why> {
        self.stop.asked()
    }

    /// The word to stop, to hand to code that takes one.
    pub fn stop(&self) -> &Stop {
        &self.stop
    }

    /// Says how it goes, as often as it likes: steps are passed on once a
    /// second at most, and a [`Progress`] with step 0 always.
    pub fn progress(&self, progress: Progress) {
        (self.tell)(progress);
    }

    /// The workers it learns with, when there are any.
    pub fn group(&self) -> Option<&Group> {
        self.group.as_ref()
    }
}

/// This worker's part in a run taught by several.
#[derive(Debug)]
pub struct Group {
    /// This worker's place, from 0. The weights of member 0 are the run's.
    pub rank: usize,
    /// How many workers teach the run.
    pub size: usize,
    task_id: String,
    stop: Stop,
    out: Sender<pb::LinkRequest>,
    rounds: Mutex<Rounds>,
}

#[derive(Debug)]
struct Rounds {
    next: i64,
    means: Receiver<pb::GroupMean>,
}

impl Group {
    /// Sends `values`, which count by `weight`, and waits for the mean of
    /// every member's. Every member calls it equally often, with equally
    /// many values. It ends with an error when the run is told to stop,
    /// which the server does when a member is lost.
    ///
    /// Waits without a core: call it on the thread `teach` was called on.
    pub fn mean(&self, values: Vec<f32>, weight: f64) -> Result<Vec<f32>, String> {
        let mut rounds = match self.rounds.try_lock() {
            Ok(rounds) => rounds,
            Err(TryLockError::Poisoned(rounds)) => rounds.into_inner(),
            Err(TryLockError::WouldBlock) => {
                return Err("worker: a group takes one mean at a time".to_owned())
            }
        };
        let round = rounds.next;
        rounds.next = round.saturating_add(1);
        let share = pb::GroupShare {
            task_id: self.task_id.clone(),
            round,
            values,
            weight,
        };
        let gone = || "worker: the group's run has ended".to_owned();
        wait_here(async {
            let exchange = pin!(async {
                let body = Some(Say::GroupShare(share));
                self.out.send(pb::LinkRequest { body }).await.ok()?;
                loop {
                    let mean = rounds.means.recv().await?;
                    if mean.round == round {
                        return Some(mean.values);
                    }
                }
            });
            match select(exchange, pin!(self.stop.wait())).await {
                Either::Left(mean) => mean.ok_or_else(gone),
                Either::Right(_) => Err(gone()),
            }
        })
    }
}

fn low_memory() -> pb::TrainResult {
    pb::TrainResult {
        low_memory: true,
        error: LOW_MEMORY.to_owned(),
        ..pb::TrainResult::default()
    }
}

/// How a run that was told to stop ended.
pub(super) fn stopped(why: Why) -> pb::TrainResult {
    match why {
        // Back to the queue: it resumes from its checkpoint.
        Why::LowMemory => low_memory(),
        Why::Asked | Why::Idle => pb::TrainResult {
            cancelled: true,
            ..pb::TrainResult::default()
        },
    }
}

impl Link {
    /// Teaches a model, as part of the server's run, and says how it ended.
    /// What is kept for the run goes only once the server says that it has
    /// the result: a link that ends before then has it start again, here
    /// from where it was. A server too old to say so is taken to have it.
    pub async fn train(self: &Rc<Self>, task: pb::TrainTask, stop: &Stop) {
        let about = [
            ("mimir.job_id", (&task.job_id).into()),
            ("mimir.architecture", (&task.architecture).into()),
            ("mimir.group_rank", task.group_rank.into()),
            ("mimir.group_size", task.group_size.into()),
        ];
        let place = mimir_trace::extract(&task.trace);
        let mut span = mimir_trace::start_in(place, "train on worker", &about);
        let (task_id, job_id) = (task.task_id.clone(), task.job_id.clone());
        let confirms = task.confirms;
        let result = span.around(self.teach(task, stop)).await;
        let result = result.unwrap_or_else(|error| pb::TrainResult {
            error,
            ..pb::TrainResult::default()
        });
        span.fail(&result.error);
        if result.error.is_empty() && !result.cancelled {
            let mut unconfirmed = self.unconfirmed.borrow_mut();
            unconfirmed.insert(task_id.clone(), job_id);
        }
        self.say(Say::TrainResult(pb::TrainResult {
            task_id: task_id.clone(),
            ..result
        }))
        .await;
        if !confirms {
            self.forget(&task_id).await;
        }
    }

    async fn teach(
        self: &Rc<Self>,
        task: pb::TrainTask,
        stop: &Stop,
    ) -> Result<pb::TrainResult, String> {
        let machine = &self.machine;
        let knows = |list: &[String]| list.contains(&task.architecture);
        let teaches = machine
            .crew
            .teaches
            .clone()
            // One that only answers teaches nothing; the server knows.
            .filter(|_| self.tasks != Tasks::Serve && knows(&machine.taught))
            .ok_or_else(|| format!("this worker doesn't train {}", task.architecture))?;
        if machine.memory.level() != Level::Ok {
            // Back to the queue, for when this worker or another has room.
            return Ok(low_memory());
        }
        let together = task.group_size > 1;
        if together && !knows(&machine.hello.group_architectures) {
            return Err(format!(
                "this worker doesn't train {} together with others",
                task.architecture
            ));
        }
        let member = together.then(|| Member::join(self, &task, stop));
        let (seat, group) = member.unzip();
        let follower = together && task.group_rank != 0;
        let run = Run {
            stop: stop.clone(),
            tell: self.teller(&task.task_id),
            group,
        };
        let what = format!("training {}", task.architecture);
        let taught = aside(what, move || teaches.teach(task, &run)).await;
        drop(seat);
        if let Some(why) = stop.asked() {
            return Ok(stopped(why));
        }
        // Member 0 sends the weights.
        taught.map(|t| {
            if follower {
                pb::TrainResult::default()
            } else {
                t
            }
        })
    }

    /// Passes a run's progress on to the server.
    fn teller(&self, task_id: &str) -> Tell {
        let (out, task_id) = (self.out(), task_id.to_owned());
        let told: Mutex<Option<Instant>> = Mutex::new(None);
        Box::new(move |p| {
            {
                let mut told = lock(&told);
                if p.step != 0 && told.is_some_and(|t| t.elapsed() < TELL_EVERY) {
                    return;
                }
                *told = Some(Instant::now());
            }
            let body = Some(Say::TrainProgress(pb::TrainProgress {
                task_id: task_id.clone(),
                epoch: p.epoch,
                step: p.step,
                steps_per_epoch: p.steps,
                history: p.history,
            }));
            // A link that ended has told the run to stop.
            let _ = wait_here(out.send(pb::LinkRequest { body }));
        })
    }
}

/// A run's place among those the link brings means to, left when dropped.
struct Member {
    link: Rc<Link>,
    task_id: String,
}

impl Member {
    fn join(link: &Rc<Link>, task: &pb::TrainTask, stop: &Stop) -> (Member, Group) {
        // A member waits for each mean before it asks for the next.
        let (bring, means) = mpsc::channel(1);
        let task_id = &task.task_id;
        link.groups.borrow_mut().insert(task_id.clone(), bring);
        let group = Group {
            rank: usize::try_from(task.group_rank).unwrap_or(0),
            size: usize::try_from(task.group_size).unwrap_or(1),
            task_id: task_id.clone(),
            stop: stop.clone(),
            out: link.out(),
            rounds: Mutex::new(Rounds { next: 0, means }),
        };
        let member = Member {
            link: link.clone(),
            task_id: task_id.clone(),
        };
        (member, group)
    }
}

impl Drop for Member {
    fn drop(&mut self) {
        self.link.groups.borrow_mut().remove(&self.task_id);
    }
}
