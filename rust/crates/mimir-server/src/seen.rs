// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! Remembering who a token belongs to between calls, so that signing in a
//! call usually asks the database nothing.
//!
//! A remembered caller is used only while nothing that this server
//! answered could have changed them: every call that may change something
//! forgets them all, on every core, as it is answered. Changes
//! made elsewhere, by another server on the same database, are seen within
//! [`KEEP`].

use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use crate::auth::Principal;

/// How long a caller is remembered at most: how late a sign-out or a
/// changed role on another server can take effect here.
pub const KEEP: Duration = Duration::from_secs(1);

/// Most callers remembered on one core.
const MOST: usize = 4096;

/// The methods that change nothing: those the API marks NO_SIDE_EFFECTS. A
/// method missing here only costs speed. Sorted, for the lookup.
const READS: &[&str] = &[
    "ApiKeyService/ListApiKeys",
    "AuditService/ListAuditEvents",
    "AuthService/GetSetupState",
    "AuthService/ListSessions",
    "AuthService/WhoAmI",
    "BenchmarkService/GetBenchmark",
    "BenchmarkService/ListBenchmarks",
    "ConnectionService/BuildQuery",
    "ConnectionService/CheckQuery",
    "ConnectionService/GetConnection",
    "ConnectionService/ListConnections",
    "ConnectionService/ListTables",
    "ConnectionService/ParseConnectionString",
    "DatasetService/FindAlike",
    "DatasetService/FindMisplaced",
    "DatasetService/GetDataset",
    "DatasetService/GetFetch",
    "DatasetService/ListDatasetRows",
    "DatasetService/ListDatasets",
    "DatasetService/ListExampleFiles",
    "DatasetService/ListMedia",
    "DatasetService/ListModelData",
    "DatasetService/ProfileData",
    "DatasetService/ProfileDataset",
    "DatasetService/SortMedia",
    "DocumentService/GetCollection",
    "DocumentService/GetDocument",
    "DocumentService/GetDocumentFile",
    "DocumentService/GetThumbnails",
    "DocumentService/ListCollections",
    "DocumentService/Search",
    "DocumentService/SortPhotos",
    "ModelService/CheckGroups",
    "ModelService/GetDeviceModel",
    "ModelService/GetModel",
    "ModelService/GetModelExample",
    "ModelService/GetModelQuality",
    "ModelService/GetModelTrial",
    "ModelService/ListArchitectures",
    "ModelService/ListKnownAnswers",
    "ModelService/ListModelVersions",
    "ModelService/ListModels",
    "ModelService/ListReviews",
    "ModelService/ListTestQuestions",
    "PredictService/Explain",
    "PredictService/ExplainModel",
    "PredictService/FindFlips",
    "ScoringService/GetScoring",
    "ScoringService/ListScorings",
    "SettingsService/GetAbout",
    "SettingsService/GetCompanyDaysOff",
    "SettingsService/GetDatabaseInfo",
    "SettingsService/GetSettings",
    "SettingsService/GetUpdates",
    "SettingsService/GetUsage",
    "SignInService/ListSignInOptions",
    "SignInService/ListSignInProviders",
    "SolutionService/GetSolution",
    "SolutionService/GetSolutionRun",
    "SolutionService/ListSolutionPins",
    "SolutionService/ListSolutionRuns",
    "SolutionService/ListSolutions",
    "SolutionService/LookupSolution",
    "TeamService/ListTeams",
    "TemplateService/DraftTemplate",
    "TemplateService/GetTemplateExample",
    "TemplateService/ListTemplates",
    "TrainingService/AdviseKind",
    "TrainingService/CompareJobs",
    "TrainingService/EstimateJob",
    "TrainingService/GetJob",
    "TrainingService/GetStudy",
    "TrainingService/ListJobs",
    "UserService/ListUsers",
    "VisitService/GetForecastCustomer",
    "VisitService/GetHistoryExample",
    "VisitService/GetSalespersonPlan",
    "VisitService/GetVisitForecast",
    "VisitService/GetVisitForecastExample",
    "VisitService/GetVisitPlan",
    "VisitService/GetVisitPlanExample",
    "VisitService/GetVisitPlanResults",
    "VisitService/ListPlanSalespeople",
    "VisitService/ListVisitForecasts",
    "VisitService/ListVisitPlans",
    "VisitService/PlanVisits",
    "WebhookService/ListDeliveries",
    "WebhookService/ListWebhooks",
    "WorkerService/GetCloudGpu",
    "WorkerService/GetWorker",
    "WorkerService/ListWorkerChoices",
    "WorkerService/ListWorkers",
];

/// The methods that keep a record of what was asked and answered, and
/// change nothing about people or what they may reach. They are the busiest
/// ones and can run for minutes. Sorted.
const ANSWERS: &[&str] = &[
    "DocumentService/Ask",
    "DocumentService/SortPhotos",
    "MediaService/MatchPhotos",
    "MediaService/Transcribe",
    "PredictService/Chat",
    "PredictService/Explain",
    "PredictService/ExplainModel",
    "PredictService/FindFlips",
    "PredictService/Generate",
    "PredictService/GenerateStream",
    "PredictService/Predict",
    "PredictService/SendFeedback",
    "SolutionService/AnswerSolution",
    "WorkerService/Link",
];

/// The services about people and what they may do.
const ACCESS: [&str; 6] = [
    "ApiKeyService/",
    "AuthService/",
    "SettingsService/",
    "SignInService/",
    "TeamService/",
    "UserService/",
];

/// What a call can change about its own caller or another.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Change {
    Nothing,
    /// Which models someone reaches, such as by making one.
    Data,
    /// Who may do what.
    Access,
}

/// What a call to `path` may change. A
/// method this doesn't know counts as a change.
pub fn change(path: &str) -> Change {
    if let Some(method) = path.strip_prefix("/mimir.v1.") {
        if READS.binary_search(&method).is_ok() || ANSWERS.binary_search(&method).is_ok() {
            return Change::Nothing;
        }
        if ACCESS.iter().any(|service| method.starts_with(service)) {
            return Change::Access;
        }
        return Change::Data;
    }
    if path.starts_with("/auth/sso/") {
        Change::Access
    } else if path.starts_with("/api/uploads/") {
        // A part of a file, which is nothing yet.
        Change::Nothing
    } else if path.starts_with("/api/") {
        Change::Data
    } else {
        Change::Nothing
    }
}

/// What every core shares: how many calls that change things have ended,
/// and how many changes of access are running.
#[derive(Debug, Default)]
pub struct Changes {
    ended: AtomicU64,
    running: AtomicUsize,
}

impl Changes {
    /// Marks a call as running until the answer is dropped, `None` when it
    /// changes nothing. Nobody is remembered while a change of access runs;
    /// one of data can take minutes, as an upload does, and only forgets
    /// everyone as it ends.
    pub fn begin(self: &Arc<Self>, path: &str) -> Option<Changing> {
        let change = change(path);
        if change == Change::Nothing {
            return None;
        }
        let access = change == Change::Access;
        if access {
            self.running.fetch_add(1, Ordering::SeqCst);
        }
        Some(Changing {
            changes: self.clone(),
            access,
        })
    }

    /// How many calls that change things have ended: what else is
    /// remembered goes by it.
    pub fn count(&self) -> u64 {
        self.ended.load(Ordering::SeqCst)
    }

    /// Says something was changed outside a call, as a finished training
    /// run changes its model.
    pub fn bump(&self) {
        self.ended.fetch_add(1, Ordering::SeqCst);
    }

    /// The state callers can be remembered under, `None` while access
    /// changes.
    fn state(&self) -> Option<u64> {
        // This order matters: a change that starts and ends between the
        // two reads shows in the count.
        let still = self.running.load(Ordering::SeqCst) == 0;
        let ended = self.ended.load(Ordering::SeqCst);
        still.then_some(ended)
    }
}

/// A change in progress.
#[derive(Debug)]
pub struct Changing {
    changes: Arc<Changes>,
    access: bool,
}

impl Drop for Changing {
    fn drop(&mut self) {
        self.changes.ended.fetch_add(1, Ordering::SeqCst);
        if self.access {
            self.changes.running.fetch_sub(1, Ordering::SeqCst);
        }
    }
}

/// The hash of a token: what the store looks up, before it is written out.
pub type TokenHash = [u8; 32];

struct Entry {
    caller: Rc<Principal>,
    /// The User-Agent it came from; another one asks the store again, which
    /// ends a session whose token was copied.
    agent: Box<str>,
    state: u64,
    at: Instant,
}

/// The callers one core remembers.
#[derive(Clone, Default)]
pub struct Seen {
    changes: Arc<Changes>,
    callers: Rc<RefCell<HashMap<TokenHash, Entry>>>,
}

/// Taken before the store is asked, so that an answer older than a change
/// is never kept past it.
#[derive(Clone, Copy, Debug)]
pub struct Ticket(Option<u64>);

impl Seen {
    pub fn new(changes: Arc<Changes>) -> Seen {
        Seen {
            changes,
            callers: Rc::default(),
        }
    }

    pub fn ticket(&self) -> Ticket {
        Ticket(self.changes.state())
    }

    /// The caller with this token, if they were seen a moment ago from the
    /// same browser and nothing has changed since.
    pub fn get(&self, token: &TokenHash, agent: &str) -> Option<Rc<Principal>> {
        let state = self.changes.state()?;
        let callers = self.callers.borrow();
        let e = callers.get(token)?;
        (e.state == state && *e.agent == *agent && e.at.elapsed() < KEEP).then(|| e.caller.clone())
    }

    /// Remember a caller the store gave after `ticket` was taken.
    pub fn keep(&self, ticket: Ticket, token: TokenHash, agent: &str, caller: &Rc<Principal>) {
        let Ticket(Some(state)) = ticket else {
            return;
        };
        let mut callers = self.callers.borrow_mut();
        if callers.len() >= MOST {
            callers.retain(|_, e| e.state == state && e.at.elapsed() < KEEP);
            if callers.len() >= MOST {
                callers.clear();
            }
        }
        callers.insert(
            token,
            Entry {
                caller: caller.clone(),
                agent: agent.into(),
                state,
                at: Instant::now(),
            },
        );
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::panic)]
mod tests {
    use super::*;
    use crate::auth::{Access, User};

    fn someone() -> Rc<Principal> {
        Rc::new(Principal::new(
            User::default(),
            None,
            None,
            Access::default(),
        ))
    }

    /// The list is what the API's own files say, in order.
    #[test]
    fn reads_are_the_apis() {
        let dir = concat!(env!("CARGO_MANIFEST_DIR"), "/../../../proto/mimir/v1");
        let mut want = Vec::new();
        for file in std::fs::read_dir(dir).unwrap() {
            let text = std::fs::read_to_string(file.unwrap().path()).unwrap();
            let (mut service, mut method) = (String::new(), String::new());
            for line in text.lines() {
                let line = line.trim();
                if let Some(rest) = line.strip_prefix("service ") {
                    service = rest.trim_end_matches(" {").to_owned();
                } else if let Some(rest) = line.strip_prefix("rpc ") {
                    method = rest.split('(').next().unwrap().to_owned();
                } else if line.starts_with("option idempotency_level = NO_SIDE_EFFECTS") {
                    want.push(format!("{service}/{method}"));
                }
            }
        }
        want.sort();
        assert_eq!(READS, want);
    }

    #[test]
    fn a_change_forgets_everyone() {
        let changes = Arc::new(Changes::default());
        let (one, other) = (Seen::new(changes.clone()), Seen::new(changes.clone()));
        for seen in [&one, &other] {
            seen.keep(seen.ticket(), [1; 32], "curl", &someone());
            assert!(seen.get(&[1; 32], "curl").is_some());
            assert!(seen.get(&[1; 32], "wget").is_none());
            assert!(seen.get(&[2; 32], "curl").is_none());
        }
        let change = changes.begin("/mimir.v1.UserService/UpdateUser");
        assert!(one.get(&[1; 32], "curl").is_none());
        // An answer from while the change ran may be from before it.
        one.keep(one.ticket(), [1; 32], "curl", &someone());
        drop(change);
        assert!(one.get(&[1; 32], "curl").is_none());
        assert!(other.get(&[1; 32], "curl").is_none());
    }

    #[test]
    fn an_answer_older_than_a_change_is_not_used() {
        let changes = Arc::new(Changes::default());
        let seen = Seen::new(changes.clone());
        let ticket = seen.ticket();
        drop(changes.begin("/mimir.v1.ModelService/CreateModel"));
        seen.keep(ticket, [1; 32], "curl", &someone());
        assert!(seen.get(&[1; 32], "curl").is_none());
    }

    #[test]
    fn stays_small() {
        let seen = Seen::default();
        for i in 0..10_000u32 {
            let mut token = [0; 32];
            token[..4].copy_from_slice(&i.to_le_bytes());
            seen.keep(seen.ticket(), token, "curl", &someone());
        }
        assert!(seen.callers.borrow().len() <= MOST);
    }

    #[test]
    fn what_changes() {
        assert_eq!(change("/mimir.v1.AuthService/SignOut"), Change::Access);
        assert_eq!(change("/mimir.v1.UserService/UpdateUser"), Change::Access);
        assert_eq!(change("/auth/sso/okta/callback"), Change::Access);
        assert_eq!(change("/mimir.v1.ModelService/CreateModel"), Change::Data);
        assert_eq!(change("/mimir.v1.NewService/Unknown"), Change::Data);
        assert_eq!(change("/api/uploads"), Change::Data);
        assert_eq!(change("/api/uploads/u1"), Change::Nothing);
        assert_eq!(change("/mimir.v1.AuthService/WhoAmI"), Change::Nothing);
        assert_eq!(change("/mimir.v1.PredictService/Predict"), Change::Nothing);
        assert_eq!(change("/healthz"), Change::Nothing);
        assert_eq!(change("/v1/chat/completions"), Change::Nothing);
        assert!(ANSWERS.is_sorted());
    }
}
