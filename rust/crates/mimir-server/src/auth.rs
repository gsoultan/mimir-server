// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! Who is calling and what they may do. A caller signs in with the browser's
//! session cookie or an API key.

use std::cell::OnceCell;
use std::collections::HashMap;
use std::rc::Rc;
use std::sync::Arc;

use chrono::{DateTime, Utc};
use kakarot::{Code, Ctx, Error};
use kinetio_http::Request;
use sha2::{Digest, Sha256};

use crate::accounts::store::{self, Lookup};
use crate::db::Database;
use crate::proxies::Proxies;
use crate::seen::{self, Change, Changes, Seen, TokenHash};

/// The session cookies. Over HTTPS only the `__Host-` one counts.
pub const SESSION_COOKIE: &str = "mimir_session";
pub const SECURE_SESSION_COOKIE: &str = "__Host-mimir_session";

/// What API keys start with.
pub const KEY_PREFIX: &str = "mimir_";

// The roles, as the store keeps them.
pub const VIEWER: i32 = 1;
pub const EDITOR: i32 = 2;
pub const ADMIN: i32 = 3;
pub const OWNER: i32 = 4;

// The permissions, by the names WhoAmI reports.
pub const MODELS_READ: &str = "models.read";
pub const MODELS_PREDICT: &str = "models.predict";
pub const MODELS_WRITE: &str = "models.write";
pub const USERS_READ: &str = "users.read";
pub const USERS_WRITE: &str = "users.write";
pub const USERS_ADMIN: &str = "users.admin";
pub const AUDIT_READ: &str = "audit.read";
pub const KEYS_MANAGE: &str = "keys.manage";
pub const WEBHOOKS_MANAGE: &str = "webhooks.manage";
pub const SETTINGS_MANAGE: &str = "settings.manage";
pub const WORKERS_MANAGE: &str = "workers.manage";
pub const TEAMS_MANAGE: &str = "teams.manage";
pub const DATABASE_QUERY: &str = "databases.query";

/// Each permission and the least role that has it.
const GRANTED: [(&str, i32); 13] = [
    (MODELS_READ, VIEWER),
    (MODELS_PREDICT, VIEWER),
    (KEYS_MANAGE, VIEWER),
    (MODELS_WRITE, EDITOR),
    (USERS_READ, ADMIN),
    (USERS_WRITE, ADMIN),
    (AUDIT_READ, ADMIN),
    (WEBHOOKS_MANAGE, ADMIN),
    (DATABASE_QUERY, ADMIN),
    (USERS_ADMIN, OWNER),
    (SETTINGS_MANAGE, OWNER),
    (WORKERS_MANAGE, OWNER),
    (TEAMS_MANAGE, OWNER),
];

/// What a role may do.
pub fn permissions(role: i32) -> Vec<&'static str> {
    GRANTED
        .iter()
        .filter(|(_, least)| role >= *least)
        .map(|(perm, _)| *perm)
        .collect()
}

/// Whether `role` has `perm`.
pub fn may(role: i32, perm: &str) -> bool {
    GRANTED
        .iter()
        .any(|(name, least)| *name == perm && role >= *least)
}

/// A role and the models it applies to.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Access {
    pub role: i32,
    pub all_models: bool,
    /// When not `all_models`.
    pub model_ids: Vec<String>,
}

impl Access {
    /// Whether the access covers the model.
    pub fn allows(&self, model_id: &str) -> bool {
        self.all_models || self.model_ids.iter().any(|id| id == model_id)
    }
}

/// A key's access capped by its owner's: the lower role and only models
/// both reach.
pub fn effective(user: &Access, key: &Access) -> Access {
    let model_ids = match (user.all_models, key.all_models) {
        (true, true) => Vec::new(),
        (true, false) => key.model_ids.clone(),
        (false, true) => user.model_ids.clone(),
        (false, false) => key
            .model_ids
            .iter()
            .filter(|id| user.allows(id))
            .cloned()
            .collect(),
    };
    Access {
        role: user.role.min(key.role),
        all_models: user.all_models && key.all_models,
        model_ids,
    }
}

/// A stored secret that `Debug` never prints: a password hash, or an
/// authenticator key still sealed as the store keeps it.
#[derive(Clone, Default, PartialEq, Eq)]
pub struct Hidden(pub String);

impl std::fmt::Debug for Hidden {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(if self.0.is_empty() { "\"\"" } else { "…" })
    }
}

/// An account.
#[derive(Clone, Debug, Default)]
pub struct User {
    pub id: String,
    pub email: String,
    pub name: String,
    pub access: Access,
    pub disabled: bool,
    pub created: DateTime<Utc>,
    pub last_sign_in: Option<DateTime<Utc>>,
    /// Whether sign-in needs a code from an authenticator.
    pub two_factor: bool,
    pub team_id: String,
    pub password_hash: Hidden,
    /// The confirmed authenticator key, sealed.
    pub totp_secret: Hidden,
    /// A key shown but not yet confirmed, sealed.
    pub totp_pending: Hidden,
}

/// One signed-in browser.
#[derive(Clone, Debug)]
pub struct Session {
    pub id: String,
    pub user_id: String,
    pub device: String,
    pub ip: String,
    /// Waiting for the second factor.
    pub pending: bool,
    pub created: DateTime<Utc>,
    pub last_seen: DateTime<Utc>,
    pub expires: DateTime<Utc>,
}

/// A credential for apps, owned by a user.
#[derive(Clone, Debug)]
pub struct ApiKey {
    pub id: String,
    pub user_id: String,
    pub name: String,
    pub prefix: String,
    pub access: Access,
    pub created: DateTime<Utc>,
    pub last_used: Option<DateTime<Utc>>,
}

/// Who is calling and what they may do.
#[derive(Clone, Debug)]
pub struct Principal {
    pub user: User,
    /// Set when the caller used an API key.
    pub key: Option<ApiKey>,
    /// Set when the caller used a browser session.
    pub session: Option<Session>,
    /// The key's access capped by the user's, or the user's.
    pub access: Access,
    /// Whether they must set up two-step verification before anything
    /// else.
    pub must_enroll: bool,
    /// The name of their team, once something has asked for it.
    pub team_name: OnceCell<Option<String>>,
}

impl Principal {
    pub fn new(
        user: User,
        key: Option<ApiKey>,
        session: Option<Session>,
        access: Access,
    ) -> Principal {
        Principal {
            user,
            key,
            session,
            access,
            must_enroll: false,
            team_name: OnceCell::new(),
        }
    }

    /// Whether the caller has `perm`.
    pub fn can(&self, perm: &str) -> bool {
        may(self.access.role, perm)
    }

    /// The team the caller acts in.
    pub fn team(&self) -> &str {
        &self.user.team_id
    }
}

/// The caller of the call `ctx` belongs to, once [`Guard`] let it in.
pub fn principal(ctx: &Ctx) -> Option<&Principal> {
    kakarot::auth::from::<Rc<Principal>>(ctx).map(|p| &**p)
}

/// The hash the store keeps for a secret, before it is written out.
pub fn token_hash(secret: &str) -> TokenHash {
    Sha256::digest(secret.as_bytes()).into()
}

/// The hash the store keeps for a secret.
pub fn hash_token(secret: &str) -> String {
    hex(&token_hash(secret))
}

/// What binds a session to one browser: the first 8 bytes of the
/// device's SHA-256, in hex.
pub fn agent_hash(device: &str) -> String {
    hex(&Sha256::digest(device.as_bytes())[..8])
}

pub(crate) fn hex(bytes: &[u8]) -> String {
    const DIGITS: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        out.push(char::from(DIGITS[usize::from(b >> 4)]));
        out.push(char::from(DIGITS[usize::from(b & 15)]));
    }
    out
}

/// A User-Agent as a short, stable description like "Chrome on Windows".
/// Sessions are tied to it, so only the family and the system count.
pub fn device(ua: &str) -> String {
    let browser = if ua.contains("Edg/") {
        "Edge"
    } else if ua.contains("OPR/") {
        "Opera"
    } else if ua.contains("SamsungBrowser/") {
        "Samsung Internet"
    } else if ua.contains("Firefox/") {
        "Firefox"
    } else if ua.contains("Chrome/") || ua.contains("CriOS/") {
        "Chrome"
    } else if ua.contains("Safari/") {
        "Safari"
    } else if ua.contains("curl/") {
        "curl"
    } else if ua.is_empty() {
        "Unknown app"
    } else {
        "A browser"
    };
    let os = if ua.contains("iPhone") {
        "iPhone"
    } else if ua.contains("iPad") {
        "iPad"
    } else if ua.contains("Android") {
        "Android"
    } else if ua.contains("Windows") {
        "Windows"
    } else if ua.contains("Mac OS X") || ua.contains("Macintosh") {
        "Mac"
    } else if ua.contains("CrOS") {
        "ChromeOS"
    } else if ua.contains("Linux") {
        "Linux"
    } else {
        return browser.to_owned();
    };
    format!("{browser} on {os}")
}

/// The value of cookie `name` in `req`, or "".
pub fn cookie<'a>(req: &'a Request<'_>, name: &str) -> &'a str {
    req.headers()
        .iter()
        .filter(|h| h.name.eq_ignore_ascii_case("cookie"))
        .filter_map(|h| std::str::from_utf8(h.value).ok())
        .flat_map(|v| v.split(';'))
        .find_map(|part| {
            let part = part.trim();
            let (k, v) = part.split_once('=').unwrap_or((part, ""));
            (k == name).then_some(v)
        })
        .unwrap_or("")
}

/// Whether the browser reached the server over HTTPS.
pub fn https(req: &Request<'_>, proxies: &Proxies) -> bool {
    proxies.https(req.peer().map(|p| p.ip()), req.header("x-forwarded-proto"))
}

/// Where a call came from: what the guard read from the request for the
/// calls that need it.
#[derive(Clone, Debug, Default)]
pub struct Caller {
    /// The client's address, through trusted proxies.
    pub ip: String,
    /// Whether the browser reached the server over HTTPS.
    pub https: bool,
    pub user_agent: String,
    /// The session cookie, whichever name it has, for ending the session the
    /// browser still names.
    pub any_session_token: String,
}

impl Caller {
    /// Reads it from the request, believing `proxies`.
    pub fn of(req: &Request<'_>, proxies: &Proxies) -> Caller {
        let xff = req
            .headers()
            .iter()
            .filter(|h| h.name.eq_ignore_ascii_case("x-forwarded-for"))
            .filter_map(|h| std::str::from_utf8(h.value).ok());
        let secure = cookie(req, SECURE_SESSION_COOKIE);
        Caller {
            ip: proxies.client_ip(req.peer().map(|p| p.ip()), xff),
            https: https(req, proxies),
            user_agent: req.header("user-agent").unwrap_or("").to_owned(),
            any_session_token: if secure.is_empty() {
                cookie(req, SESSION_COOKIE)
            } else {
                secure
            }
            .to_owned(),
        }
    }

    /// Where the call came from, for the audit log.
    pub fn whence(&self) -> String {
        format!("{}, {}", self.ip, device(&self.user_agent).to_lowercase())
    }
}

/// Where the call `ctx` belongs to came from.
pub fn caller(ctx: &Ctx) -> Caller {
    ctx.value::<Caller>().cloned().unwrap_or_default()
}

/// What a sign-in that still needs its code may call.
const PENDING_ALLOWED: [&str; 2] = [
    "/mimir.v1.AuthService/VerifySecondFactor",
    "/mimir.v1.AuthService/SignOut",
];

/// What a person who must still set up two-step verification may call.
const ENROLL_ALLOWED: [&str; 4] = [
    "/mimir.v1.AuthService/WhoAmI",
    "/mimir.v1.AuthService/StartTwoFactor",
    "/mimir.v1.AuthService/EnableTwoFactor",
    "/mimir.v1.AuthService/SignOut",
];

/// What anyone may call without signing in. None of them needs more than a few
/// lines of text: [`crate::limits::OPEN`] holds them to that.
pub(crate) const PUBLIC: [&str; 6] = [
    "/mimir.v1.AuthService/GetSetupState",
    "/mimir.v1.AuthService/CheckDatabase",
    "/mimir.v1.AuthService/Setup",
    "/mimir.v1.AuthService/SignIn",
    "/mimir.v1.AuthService/SignOut",
    "/mimir.v1.SignInService/ListSignInOptions",
];

/// The permission each procedure needs, for every service. "" is any
/// signed-in caller; a procedure missing here is refused.
const REQUIRED: &[(&str, &str)] = &[
    ("/mimir.v1.ModelService/ListArchitectures", MODELS_READ),
    ("/mimir.v1.ModelService/SaveArchitecture", MODELS_WRITE),
    ("/mimir.v1.ModelService/DeleteArchitecture", MODELS_WRITE),
    ("/mimir.v1.ModelService/GetDeviceModel", MODELS_PREDICT),
    ("/mimir.v1.ModelService/ListModels", MODELS_READ),
    ("/mimir.v1.ModelService/GetModel", MODELS_READ),
    ("/mimir.v1.ModelService/CreateModel", MODELS_WRITE),
    ("/mimir.v1.ModelService/UpdateModel", MODELS_WRITE),
    ("/mimir.v1.ModelService/DeleteModel", MODELS_WRITE),
    ("/mimir.v1.ModelService/ListModelVersions", MODELS_READ),
    ("/mimir.v1.ModelService/UseModelVersion", MODELS_WRITE),
    ("/mimir.v1.ModelService/DeleteModelVersion", MODELS_WRITE),
    ("/mimir.v1.ModelService/GetModelQuality", MODELS_READ),
    ("/mimir.v1.ModelService/GetModelExample", MODELS_WRITE),
    ("/mimir.v1.ModelService/StartModelTrial", MODELS_WRITE),
    ("/mimir.v1.ModelService/StopModelTrial", MODELS_WRITE),
    ("/mimir.v1.ModelService/GetModelTrial", MODELS_READ),
    ("/mimir.v1.ModelService/SetNewVersionShare", MODELS_WRITE),
    ("/mimir.v1.ModelService/SetModelCutoff", MODELS_WRITE),
    ("/mimir.v1.ModelService/ListKnownAnswers", MODELS_READ),
    ("/mimir.v1.ModelService/SaveKnownAnswer", MODELS_WRITE),
    ("/mimir.v1.ModelService/DeleteKnownAnswer", MODELS_WRITE),
    ("/mimir.v1.ModelService/ListTestQuestions", MODELS_READ),
    ("/mimir.v1.ModelService/SaveTestQuestion", MODELS_WRITE),
    ("/mimir.v1.ModelService/DeleteTestQuestion", MODELS_WRITE),
    ("/mimir.v1.ModelService/RunTestQuestions", MODELS_WRITE),
    ("/mimir.v1.ModelService/CheckGroups", MODELS_PREDICT),
    ("/mimir.v1.ModelService/SetReviewBelow", MODELS_WRITE),
    ("/mimir.v1.ModelService/SetRetrainOnAlert", MODELS_WRITE),
    ("/mimir.v1.ModelService/ListReviews", MODELS_PREDICT),
    ("/mimir.v1.ModelService/TeachAgain", MODELS_WRITE),
    ("/mimir.v1.PredictService/SendFeedback", MODELS_PREDICT),
    ("/mimir.v1.PredictService/Predict", MODELS_PREDICT),
    ("/mimir.v1.VisitService/PlanVisits", MODELS_PREDICT),
    ("/mimir.v1.VisitService/SimulateVisitPlan", MODELS_WRITE),
    ("/mimir.v1.VisitService/CreateVisitPlan", MODELS_WRITE),
    ("/mimir.v1.VisitService/ListVisitPlans", MODELS_READ),
    ("/mimir.v1.VisitService/GetVisitPlan", MODELS_READ),
    ("/mimir.v1.VisitService/ListPlanSalespeople", MODELS_READ),
    ("/mimir.v1.VisitService/GetSalespersonPlan", MODELS_READ),
    ("/mimir.v1.VisitService/RunVisitPlan", MODELS_WRITE),
    ("/mimir.v1.VisitService/CancelVisitPlan", MODELS_WRITE),
    ("/mimir.v1.VisitService/SetVisitPlanRepeat", MODELS_WRITE),
    ("/mimir.v1.VisitService/GetVisitPlanExample", MODELS_READ),
    ("/mimir.v1.VisitService/DeleteVisitPlan", MODELS_WRITE),
    ("/mimir.v1.VisitService/CreateVisitForecast", MODELS_WRITE),
    ("/mimir.v1.VisitService/ListVisitForecasts", MODELS_READ),
    ("/mimir.v1.VisitService/GetVisitForecast", MODELS_READ),
    ("/mimir.v1.VisitService/TeachVisitForecast", MODELS_WRITE),
    (
        "/mimir.v1.VisitService/SetVisitForecastRepeat",
        MODELS_WRITE,
    ),
    (
        "/mimir.v1.VisitService/SetVisitForecastHistory",
        MODELS_WRITE,
    ),
    ("/mimir.v1.VisitService/RenewVisitForecast", MODELS_WRITE),
    (
        "/mimir.v1.VisitService/SetVisitForecastQuery",
        DATABASE_QUERY,
    ),
    ("/mimir.v1.VisitService/GetVisitForecastProof", MODELS_READ),
    ("/mimir.v1.VisitService/GetForecastCustomer", MODELS_READ),
    ("/mimir.v1.VisitService/GetVisitPlanResults", MODELS_READ),
    ("/mimir.v1.VisitService/DeleteVisitForecast", MODELS_WRITE),
    (
        "/mimir.v1.VisitService/GetVisitForecastExample",
        MODELS_READ,
    ),
    ("/mimir.v1.VisitService/GetHistoryExample", MODELS_READ),
    ("/mimir.v1.VisitService/PeekHistory", MODELS_WRITE),
    ("/mimir.v1.VisitService/CheckHistory", MODELS_WRITE),
    ("/mimir.v1.PredictService/Generate", MODELS_PREDICT),
    ("/mimir.v1.PredictService/GenerateStream", MODELS_PREDICT),
    ("/mimir.v1.PredictService/Chat", MODELS_PREDICT),
    ("/mimir.v1.PredictService/Explain", MODELS_PREDICT),
    ("/mimir.v1.PredictService/ExplainModel", MODELS_PREDICT),
    ("/mimir.v1.PredictService/FindFlips", MODELS_PREDICT),
    ("/mimir.v1.MediaService/Transcribe", MODELS_PREDICT),
    ("/mimir.v1.MediaService/MatchPhotos", MODELS_PREDICT),
    ("/mimir.v1.DatasetService/ListDatasets", MODELS_WRITE),
    ("/mimir.v1.DatasetService/GetDataset", MODELS_WRITE),
    ("/mimir.v1.DatasetService/ProfileDataset", MODELS_WRITE),
    ("/mimir.v1.DatasetService/ProfileData", MODELS_WRITE),
    ("/mimir.v1.DatasetService/ListModelData", MODELS_WRITE),
    ("/mimir.v1.DatasetService/CreateDataset", MODELS_WRITE),
    ("/mimir.v1.DatasetService/DeleteDataset", MODELS_WRITE),
    ("/mimir.v1.DatasetService/DeleteDatasets", MODELS_WRITE),
    ("/mimir.v1.DatasetService/ListDatasetRows", MODELS_WRITE),
    ("/mimir.v1.DatasetService/CheckDataset", MODELS_WRITE),
    ("/mimir.v1.DatasetService/MakeRows", MODELS_WRITE),
    ("/mimir.v1.DatasetService/RenewExamples", MODELS_WRITE),
    ("/mimir.v1.DatasetService/TeachCheckedAnswers", MODELS_WRITE),
    ("/mimir.v1.DatasetService/ListExampleFiles", MODELS_READ),
    ("/mimir.v1.DatasetService/SetRenewal", MODELS_WRITE),
    ("/mimir.v1.TemplateService/ListTemplates", MODELS_READ),
    ("/mimir.v1.TemplateService/GetTemplateExample", MODELS_READ),
    ("/mimir.v1.TemplateService/CreateTemplate", MODELS_WRITE),
    ("/mimir.v1.TemplateService/UpdateTemplate", MODELS_WRITE),
    ("/mimir.v1.TemplateService/DeleteTemplate", MODELS_WRITE),
    ("/mimir.v1.TemplateService/DraftTemplate", MODELS_READ),
    ("/mimir.v1.TrainingService/ListJobs", MODELS_WRITE),
    ("/mimir.v1.TrainingService/GetJob", MODELS_WRITE),
    ("/mimir.v1.TrainingService/CreateJob", MODELS_WRITE),
    ("/mimir.v1.TrainingService/EstimateJob", MODELS_WRITE),
    ("/mimir.v1.TrainingService/AdviseKind", MODELS_WRITE),
    ("/mimir.v1.TrainingService/QuickTest", MODELS_WRITE),
    ("/mimir.v1.TrainingService/CancelJob", MODELS_WRITE),
    ("/mimir.v1.TrainingService/ResumeJob", MODELS_WRITE),
    ("/mimir.v1.TrainingService/DeleteJob", MODELS_WRITE),
    ("/mimir.v1.AuthService/WhoAmI", ""),
    ("/mimir.v1.AuthService/ChangePassword", ""),
    ("/mimir.v1.AuthService/VerifySecondFactor", ""),
    ("/mimir.v1.AuthService/StartTwoFactor", ""),
    ("/mimir.v1.AuthService/EnableTwoFactor", ""),
    ("/mimir.v1.AuthService/DisableTwoFactor", ""),
    ("/mimir.v1.AuthService/ListSessions", ""),
    ("/mimir.v1.AuthService/RevokeSessions", ""),
    ("/mimir.v1.UserService/ListUsers", USERS_READ),
    ("/mimir.v1.UserService/CreateUser", USERS_WRITE),
    ("/mimir.v1.UserService/UpdateUser", USERS_WRITE),
    ("/mimir.v1.UserService/DeleteUser", USERS_WRITE),
    ("/mimir.v1.ApiKeyService/ListApiKeys", KEYS_MANAGE),
    ("/mimir.v1.ApiKeyService/CreateApiKey", KEYS_MANAGE),
    ("/mimir.v1.ApiKeyService/RevokeApiKey", KEYS_MANAGE),
    ("/mimir.v1.AuditService/ListAuditEvents", AUDIT_READ),
    ("/mimir.v1.WebhookService/ListWebhooks", WEBHOOKS_MANAGE),
    ("/mimir.v1.WebhookService/CreateWebhook", WEBHOOKS_MANAGE),
    ("/mimir.v1.WebhookService/UpdateWebhook", WEBHOOKS_MANAGE),
    ("/mimir.v1.WebhookService/DeleteWebhook", WEBHOOKS_MANAGE),
    ("/mimir.v1.WebhookService/SendTestEvent", WEBHOOKS_MANAGE),
    ("/mimir.v1.WebhookService/ListDeliveries", WEBHOOKS_MANAGE),
    ("/mimir.v1.WebhookService/Redeliver", WEBHOOKS_MANAGE),
    ("/mimir.v1.SettingsService/GetSettings", SETTINGS_MANAGE),
    ("/mimir.v1.SettingsService/UpdateAlerts", SETTINGS_MANAGE),
    ("/mimir.v1.SettingsService/SendTestAlert", SETTINGS_MANAGE),
    ("/mimir.v1.SettingsService/UpdateRetention", SETTINGS_MANAGE),
    ("/mimir.v1.SettingsService/UpdateSecurity", SETTINGS_MANAGE),
    ("/mimir.v1.SettingsService/GetDatabaseInfo", SETTINGS_MANAGE),
    ("/mimir.v1.SettingsService/UpdateLimits", SETTINGS_MANAGE),
    ("/mimir.v1.SettingsService/UpdateTraining", SETTINGS_MANAGE),
    ("/mimir.v1.SettingsService/GetUpdates", SETTINGS_MANAGE),
    ("/mimir.v1.SettingsService/CheckForUpdates", SETTINGS_MANAGE),
    ("/mimir.v1.SettingsService/InstallUpdate", SETTINGS_MANAGE),
    (
        "/mimir.v1.SettingsService/UpdateAutoUpdates",
        SETTINGS_MANAGE,
    ),
    ("/mimir.v1.SettingsService/GetUsage", MODELS_READ),
    ("/mimir.v1.SettingsService/GetAbout", ""),
    ("/mimir.v1.SettingsService/GetCompanyDaysOff", MODELS_READ),
    (
        "/mimir.v1.SettingsService/UpdateCompanyDaysOff",
        SETTINGS_MANAGE,
    ),
    ("/mimir.v1.DatasetService/TestQuery", DATABASE_QUERY),
    ("/mimir.v1.DatasetService/TestBucket", DATABASE_QUERY),
    (
        "/mimir.v1.ConnectionService/ListConnections",
        DATABASE_QUERY,
    ),
    ("/mimir.v1.ConnectionService/GetConnection", DATABASE_QUERY),
    (
        "/mimir.v1.ConnectionService/CreateConnection",
        DATABASE_QUERY,
    ),
    (
        "/mimir.v1.ConnectionService/UpdateConnection",
        DATABASE_QUERY,
    ),
    (
        "/mimir.v1.ConnectionService/DeleteConnection",
        DATABASE_QUERY,
    ),
    ("/mimir.v1.ConnectionService/TestConnection", DATABASE_QUERY),
    (
        "/mimir.v1.ConnectionService/ParseConnectionString",
        DATABASE_QUERY,
    ),
    ("/mimir.v1.ConnectionService/ListTables", DATABASE_QUERY),
    ("/mimir.v1.ConnectionService/BuildQuery", DATABASE_QUERY),
    ("/mimir.v1.ConnectionService/CheckQuery", DATABASE_QUERY),
    ("/mimir.v1.ConnectionService/PreviewQuery", DATABASE_QUERY),
    ("/mimir.v1.DatasetService/RefreshDataset", MODELS_WRITE),
    ("/mimir.v1.DatasetService/FixDataset", MODELS_WRITE),
    ("/mimir.v1.DatasetService/ListMedia", MODELS_WRITE),
    ("/mimir.v1.DatasetService/MoveMedia", MODELS_WRITE),
    ("/mimir.v1.DatasetService/AddMedia", MODELS_WRITE),
    ("/mimir.v1.DatasetService/FetchExamples", MODELS_WRITE),
    ("/mimir.v1.DatasetService/GetFetch", MODELS_WRITE),
    ("/mimir.v1.DatasetService/StopFetch", MODELS_WRITE),
    ("/mimir.v1.DatasetService/FindAlike", MODELS_WRITE),
    ("/mimir.v1.DatasetService/FindMisplaced", MODELS_WRITE),
    ("/mimir.v1.DatasetService/SortMedia", MODELS_WRITE),
    ("/mimir.v1.TrainingService/SetRepeat", MODELS_WRITE),
    ("/mimir.v1.TrainingService/CompareJobs", MODELS_WRITE),
    ("/mimir.v1.TrainingService/StartStudy", MODELS_WRITE),
    ("/mimir.v1.TrainingService/GetStudy", MODELS_WRITE),
    ("/mimir.v1.BenchmarkService/ListBenchmarks", MODELS_WRITE),
    ("/mimir.v1.BenchmarkService/GetBenchmark", MODELS_WRITE),
    ("/mimir.v1.BenchmarkService/CreateBenchmark", MODELS_WRITE),
    ("/mimir.v1.BenchmarkService/DeleteBenchmark", MODELS_WRITE),
    ("/mimir.v1.BenchmarkService/ScoreModels", MODELS_WRITE),
    ("/mimir.v1.ScoringService/ListScorings", MODELS_WRITE),
    ("/mimir.v1.ScoringService/GetScoring", MODELS_WRITE),
    ("/mimir.v1.ScoringService/CreateScoring", MODELS_WRITE),
    ("/mimir.v1.ScoringService/RunScoring", MODELS_WRITE),
    ("/mimir.v1.ScoringService/CancelScoring", MODELS_WRITE),
    ("/mimir.v1.ScoringService/SetScoringRepeat", MODELS_WRITE),
    ("/mimir.v1.ScoringService/DeleteScoring", MODELS_WRITE),
    ("/mimir.v1.DocumentService/ListCollections", MODELS_READ),
    ("/mimir.v1.SolutionService/ListSolutions", MODELS_READ),
    ("/mimir.v1.SolutionService/GetSolution", MODELS_READ),
    ("/mimir.v1.SolutionService/CheckSolution", MODELS_WRITE),
    ("/mimir.v1.SolutionService/TrySolution", MODELS_WRITE),
    ("/mimir.v1.SolutionService/CreateSolution", MODELS_WRITE),
    ("/mimir.v1.SolutionService/UpdateSolution", MODELS_WRITE),
    ("/mimir.v1.SolutionService/RunSolution", MODELS_WRITE),
    ("/mimir.v1.SolutionService/CancelSolution", MODELS_WRITE),
    ("/mimir.v1.SolutionService/DeleteSolution", MODELS_WRITE),
    ("/mimir.v1.SolutionService/AnswerSolution", MODELS_PREDICT),
    ("/mimir.v1.SolutionService/ListSolutionRuns", MODELS_READ),
    ("/mimir.v1.SolutionService/StartSolutionRun", MODELS_PREDICT),
    ("/mimir.v1.SolutionService/GetSolutionRun", MODELS_PREDICT),
    ("/mimir.v1.SolutionService/LookupSolution", MODELS_PREDICT),
    ("/mimir.v1.SolutionService/ListSolutionPins", MODELS_READ),
    ("/mimir.v1.SolutionService/PinSolution", MODELS_READ),
    ("/mimir.v1.SolutionService/UnpinSolution", MODELS_READ),
    ("/mimir.v1.DocumentService/GetCollection", MODELS_READ),
    ("/mimir.v1.DocumentService/CreateCollection", MODELS_WRITE),
    ("/mimir.v1.DocumentService/UpdateCollection", MODELS_WRITE),
    ("/mimir.v1.DocumentService/DeleteCollection", MODELS_WRITE),
    ("/mimir.v1.DocumentService/AddDocument", MODELS_WRITE),
    ("/mimir.v1.DocumentService/GetDocument", MODELS_READ),
    ("/mimir.v1.DocumentService/GetDocumentFile", MODELS_READ),
    ("/mimir.v1.DocumentService/GetThumbnails", MODELS_READ),
    ("/mimir.v1.DocumentService/DeleteDocument", MODELS_WRITE),
    ("/mimir.v1.DocumentService/Search", MODELS_PREDICT),
    ("/mimir.v1.DocumentService/Ask", MODELS_PREDICT),
    ("/mimir.v1.DocumentService/SortPhotos", MODELS_PREDICT),
    ("/mimir.v1.WorkerService/ListWorkers", WORKERS_MANAGE),
    ("/mimir.v1.WorkerService/GetWorker", WORKERS_MANAGE),
    ("/mimir.v1.WorkerService/ReplaceWorkerToken", WORKERS_MANAGE),
    ("/mimir.v1.WorkerService/SetWorkerTasks", WORKERS_MANAGE),
    ("/mimir.v1.WorkerService/SetWorkerReadData", WORKERS_MANAGE),
    ("/mimir.v1.WorkerService/ListWorkerChoices", MODELS_WRITE),
    ("/mimir.v1.ModelService/SetModelWorker", MODELS_WRITE),
    ("/mimir.v1.WorkerService/CreateWorker", WORKERS_MANAGE),
    ("/mimir.v1.WorkerService/DeleteWorker", WORKERS_MANAGE),
    ("/mimir.v1.WorkerService/GetCloudGpu", WORKERS_MANAGE),
    ("/mimir.v1.WorkerService/UpdateCloudGpu", WORKERS_MANAGE),
    ("/mimir.v1.WorkerService/StopCloudGpu", WORKERS_MANAGE),
    ("/mimir.v1.TeamService/ListTeams", TEAMS_MANAGE),
    ("/mimir.v1.TeamService/CreateTeam", TEAMS_MANAGE),
    ("/mimir.v1.TeamService/UpdateTeam", TEAMS_MANAGE),
    ("/mimir.v1.TeamService/DeleteTeam", TEAMS_MANAGE),
    (
        "/mimir.v1.SignInService/ListSignInProviders",
        SETTINGS_MANAGE,
    ),
    (
        "/mimir.v1.SignInService/SaveSignInProvider",
        SETTINGS_MANAGE,
    ),
    (
        "/mimir.v1.SignInService/DeleteSignInProvider",
        SETTINGS_MANAGE,
    ),
];

/// The FailedPrecondition code, such as for a caller who must set up
/// two-step verification first.
pub fn must_enroll_code() -> Code {
    let code = Code::new("failed_precondition");
    kakarot::grpcx::register_code(code, kinetio_http::grpc::Code::FailedPrecondition);
    code
}

/// The FailedPrecondition code, for a change the state doesn't allow yet.
pub fn failed_precondition() -> Code {
    must_enroll_code()
}

/// The ResourceExhausted code, for too many tries.
pub fn rate_limited() -> Code {
    Code::new("rate_limited")
}

/// The answer to a failure of the server's own: the cause is logged,
/// never shown.
pub fn internal(what: &str, cause: impl std::fmt::Display) -> Error {
    let error = format!("{what}: {cause}");
    crate::log::error("request failed", &[("error", error.into())]);
    Error::new(
        Code::INTERNAL,
        "Something went wrong on the server. Please try again.",
    )
}

fn signed_out() -> Error {
    Error::new(Code::UNAUTHORIZED, "Sign in to continue.")
}

pub fn forbidden() -> Error {
    Error::new(Code::FORBIDDEN, "You don't have permission to do that.")
}

/// Signs in the caller of every call served here and checks they may make it.
#[derive(Clone)]
pub struct Guard {
    db: Database,
    proxies: Rc<Proxies>,
    /// The callers this core has just seen.
    seen: Seen,
    /// [`REQUIRED`], by procedure.
    required: Rc<HashMap<&'static str, &'static str>>,
}

impl Guard {
    pub fn new(db: Database, proxies: Rc<Proxies>, changes: Arc<Changes>) -> Guard {
        Guard {
            db,
            proxies,
            seen: Seen::new(changes),
            required: Rc::new(REQUIRED.iter().copied().collect()),
        }
    }

    /// An interceptor for a gRPC service built on this guard.
    pub fn interceptor(&self) -> kakarot::grpcx::Interceptor {
        let guard = self.clone();
        kakarot::grpcx::Interceptor::new(async move |ctx: Ctx, req: &Request<'_>| {
            guard.check(ctx, req).await
        })
    }

    /// The caller signed in and allowed to call `req`'s procedure, or why
    /// not.
    pub async fn check(&self, ctx: Ctx, req: &Request<'_>) -> Result<Ctx, Error> {
        self.check_as(ctx, req, req.path()).await
    }

    /// The caller of `req`, a plain HTTP call, signed in and allowed to
    /// call `proc`, which does the same.
    pub async fn check_as(&self, ctx: Ctx, req: &Request<'_>, proc: &str) -> Result<Ctx, Error> {
        // Only calls that change something say where they came from.
        let ctx = if seen::change(proc) == Change::Nothing {
            ctx
        } else {
            ctx.with_value(Caller::of(req, &self.proxies))
        };
        let mut p = self.caller(req).await?;
        if p.as_ref()
            .is_some_and(|p| p.session.as_ref().is_some_and(|s| s.pending))
            && !PENDING_ALLOWED.contains(&proc)
        {
            p = None; // half signed in: only the second factor counts
        }
        let ctx = match &p {
            Some(p) => kakarot::auth::with(&ctx, p.clone()),
            None => ctx,
        };
        if PUBLIC.contains(&proc) {
            return Ok(ctx);
        }
        let Some(perm) = self.required.get(proc).copied() else {
            return Err(forbidden());
        };
        let Some(p) = p else {
            return Err(signed_out());
        };
        if !perm.is_empty() && !p.can(perm) {
            return Err(forbidden());
        }
        if p.must_enroll && !ENROLL_ALLOWED.contains(&proc) {
            return Err(Error::new(
                must_enroll_code(),
                "Set up two-step verification to continue.",
            ));
        }
        Ok(ctx)
    }

    /// The caller, `None` when anonymous, or an error when credentials were
    /// offered but are wrong.
    pub async fn caller(&self, req: &Request<'_>) -> Result<Option<Rc<Principal>>, Error> {
        match self.recall(req)? {
            Known::Caller(p) => Ok(p),
            // Boxed: this is rare and large, and every call makes room for
            // what it awaits.
            Known::Ask(ask) => Box::pin(self.look_up(ask)).await,
        }
    }

    /// The caller, `None` when anonymous, if that can be told without
    /// asking the store, or an error when credentials were offered but are
    /// wrong.
    fn recall<'a>(&self, req: &'a Request<'_>) -> Result<Known<'a>, Error> {
        let (token, agent, is_key) =
            if let Some(a) = req.header("authorization").filter(|a| !a.is_empty()) {
                match a.strip_prefix("Bearer ") {
                    // A key works from anywhere, so the app it came from
                    // says nothing.
                    Some(s) if s.starts_with(KEY_PREFIX) => (s, "", true),
                    _ => {
                        return Err(Error::new(
                            Code::UNAUTHORIZED,
                            "Use an API key: Authorization: Bearer mimir_...",
                        ))
                    }
                }
            } else {
                let name = if https(req, &self.proxies) {
                    SECURE_SESSION_COOKIE
                } else {
                    SESSION_COOKIE
                };
                let token = cookie(req, name);
                if token.is_empty() {
                    return Ok(Known::Caller(None));
                }
                (token, req.header("user-agent").unwrap_or(""), false)
            };
        let hash = token_hash(token);
        if let Some(p) = self.seen.get(&hash, agent) {
            return Ok(Known::Caller(Some(p)));
        }
        Ok(Known::Ask(Ask {
            hash,
            agent,
            is_key,
            ticket: self.seen.ticket(),
        }))
    }

    /// The caller the store knows by a token. A session counts only from
    /// the browser that started it: a token replayed elsewhere ends the
    /// session.
    async fn look_up(&self, ask: Ask<'_>) -> Result<Option<Rc<Principal>>, Error> {
        let db = self.db.get().await.map_err(|e| internal("database", e))?;
        let hash = hex(&ask.hash);
        let p = if ask.is_key {
            let Some((key, user)) = store::key_user(&db, &hash).await? else {
                return Err(Error::new(
                    Code::UNAUTHORIZED,
                    "That API key isn't valid. It may have been revoked.",
                ));
            };
            if user.disabled {
                return Err(Error::new(Code::UNAUTHORIZED, "This account is disabled."));
            }
            let access = effective(&user.access, &key.access);
            Principal::new(user, Some(key), None, access)
        } else {
            let found = match store::lookup_session(&db, &hash, &device(ask.agent)).await? {
                Lookup::Found(found) if !found.1.disabled => found,
                _ => return Ok(None),
            };
            let (session, user) = *found;
            let access = user.access.clone();
            let mut p = Principal::new(user, None, Some(session), access);
            if !p.user.two_factor {
                p.must_enroll = store::must_enroll(&db, &p.user).await?;
            }
            p
        };
        let p = Rc::new(p);
        self.seen.keep(ask.ticket, ask.hash, ask.agent, &p);
        Ok(Some(p))
    }
}

/// What a request's credentials say before the store is asked.
enum Known<'a> {
    Caller(Option<Rc<Principal>>),
    Ask(Ask<'a>),
}

/// A token to look up in the store.
struct Ask<'a> {
    hash: TokenHash,
    agent: &'a str,
    is_key: bool,
    /// Taken before the store is asked.
    ticket: seen::Ticket,
}

/// What a procedure needs, for tests of what names one.
#[cfg(test)]
pub(crate) fn needed_by(procedure: &str) -> Option<&'static str> {
    let found = REQUIRED.iter().find(|(name, _)| *name == procedure);
    found.map(|(_, needs)| *needs)
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::panic)]
mod tests {
    use super::*;

    /// Every call of the API has a permission, unless anyone may make it, and
    /// nothing else is listed: a call added to proto/ fails here until it is.
    #[test]
    fn every_call_has_its_permission() {
        let dir = concat!(env!("CARGO_MANIFEST_DIR"), "/../../../proto/mimir/v1");
        let mut calls = Vec::new();
        for file in std::fs::read_dir(dir).unwrap() {
            let text = std::fs::read_to_string(file.unwrap().path()).unwrap();
            let mut service = "";
            for line in text.lines().map(str::trim) {
                if let Some(rest) = line.strip_prefix("service ") {
                    service = rest.trim_end_matches(" {");
                } else if let Some(rest) = line.strip_prefix("rpc ") {
                    let method = rest.split('(').next().unwrap();
                    calls.push(format!("/mimir.v1.{service}/{method}"));
                }
            }
        }
        // A worker signs in with its own token.
        let own = "/mimir.v1.WorkerService/Link";
        calls.retain(|c| !PUBLIC.contains(&c.as_str()) && c != own);
        calls.sort();
        let mut listed: Vec<&str> = REQUIRED.iter().map(|(name, _)| *name).collect();
        listed.sort_unstable();
        assert_eq!(listed, calls);
        let kinds = permissions(OWNER);
        for (name, needs) in REQUIRED {
            assert!(needs.is_empty() || kinds.contains(needs), "{name}: {needs}");
        }
    }

    #[test]
    fn roles_grow() {
        assert_eq!(
            permissions(VIEWER),
            [MODELS_READ, MODELS_PREDICT, KEYS_MANAGE]
        );
        assert_eq!(permissions(OWNER).len(), 13);
        assert!(permissions(0).is_empty());
        assert!(may(ADMIN, USERS_READ) && !may(EDITOR, USERS_READ));
        assert!(!may(OWNER, "nothing.known"));
    }

    #[test]
    fn keys_are_capped_by_their_owner() {
        let user = Access {
            role: EDITOR,
            all_models: false,
            model_ids: vec!["a".into(), "b".into()],
        };
        let key = Access {
            role: OWNER,
            all_models: false,
            model_ids: vec!["b".into(), "c".into()],
        };
        let e = effective(&user, &key);
        assert_eq!(e.role, EDITOR);
        assert!(!e.all_models);
        assert_eq!(e.model_ids, ["b"]);
        let all = Access {
            role: VIEWER,
            all_models: true,
            model_ids: vec![],
        };
        assert_eq!(effective(&all, &key).model_ids, ["b", "c"]);
    }

    #[test]
    fn devices_and_hashes_match_go() {
        assert_eq!(
            device("Mozilla/5.0 (Windows NT 10.0) AppleWebKit/537.36 Chrome/120.0 Safari/537.36"),
            "Chrome on Windows"
        );
        assert_eq!(device("curl/8.5.0"), "curl");
        assert_eq!(device(""), "Unknown app");
        // sha256("abc")
        assert_eq!(
            hash_token("abc"),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
        assert_eq!(agent_hash("abc"), "ba7816bf8f01cfea");
    }
}
