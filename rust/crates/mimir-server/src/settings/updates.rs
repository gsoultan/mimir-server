// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! The update calls of `SettingsService` and automatic updates:
//! internal/api/updates.go. They are served by a server that stands alone;
//! in front of a Go server that one updates itself.

use std::rc::Rc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use kakarot::grpcx;
use kakarot::{Code, Ctx, Error, Result};
use kinetio::sync::mpsc;
use kinetio_http::Shutdown;
use mimir_api::mimir::v1 as pb;

use super::service::{caller, endpoint, Settings};
use super::store;
use crate::accounts::service::{timestamp, SettingsService};
use crate::auth;
use crate::log;
use crate::start::boot::Ready;
use crate::update::version::bare;
use crate::update::{self, launch, Block, State, Updater};

/// The settings key for automatic updates.
pub const KEY_UPDATES: &str = "updates";

/// How long after its start the server first looks for a new version.
const FIRST_LOOK: Duration = Duration::from_secs(2 * 60);

/// How long a new version serves before it is kept for good.
const CONFIRM: Duration = Duration::from_secs(60);

/// Reads the stored setting: whether a newer version is installed on its
/// own when one is out. Off until someone turns it on.
pub fn read(raw: &str) -> std::result::Result<bool, String> {
    if raw.is_empty() {
        return Ok(false);
    }
    let v: serde_json::Value = serde_json::from_str(raw).map_err(|e| e.to_string())?;
    match v.get("auto") {
        None | Some(serde_json::Value::Null) => Ok(false),
        Some(auto) => auto
            .as_bool()
            .ok_or_else(|| "auto isn't true or false".to_owned()),
    }
}

/// What the server knows of its own updates, shared by every core.
pub struct Upkeep {
    /// `None` with `-updates=false`.
    updater: Option<Arc<Updater>>,
    auto: AtomicBool,
    /// Asks [`Settings::run_updates`] to look now.
    kick: mpsc::Sender<()>,
    kicked: Mutex<Option<mpsc::Receiver<()>>>,
    /// Set when the server is to start again on a new version.
    restart: Arc<AtomicBool>,
}

/// The kicks while one loop hears them. Another can after it ended, even by
/// a panic.
struct Kicked<'a> {
    upkeep: &'a Upkeep,
    /// None when another loop has them.
    kicks: Option<mpsc::Receiver<()>>,
}

impl Kicked<'_> {
    fn taken(upkeep: &Upkeep) -> Kicked<'_> {
        let kicks = upkeep.kicked().take();
        Kicked { upkeep, kicks }
    }
}

impl Drop for Kicked<'_> {
    fn drop(&mut self) {
        if let Some(kicks) = self.kicks.take() {
            *self.upkeep.kicked() = Some(kicks);
        }
    }
}

impl Upkeep {
    /// The updates of a server that got ready. One that is to start again
    /// on a new version is stopped with `stop`, the way a signal stops it.
    pub fn of(ready: &Ready, stop: Shutdown) -> Arc<Upkeep> {
        let restart = Arc::new(AtomicBool::new(false));
        let again = restart.clone();
        let updater = Updater::new(crate::VERSION, &ready.cfg.data, move || {
            log::info("shutting down", &[]);
            again.store(true, Ordering::Relaxed);
            stop.shutdown();
        });
        let updater = ready.cfg.updates.then_some(updater);
        Arc::new(Upkeep::new(updater, ready.auto_updates, restart))
    }

    fn new(updater: Option<Updater>, auto: bool, restart: Arc<AtomicBool>) -> Upkeep {
        let (kick, kicked) = mpsc::channel(1);
        Upkeep {
            updater: updater.map(Arc::new),
            auto: AtomicBool::new(auto),
            kick,
            kicked: Mutex::new(Some(kicked)),
            restart,
        }
    }

    fn kicked(&self) -> MutexGuard<'_, Option<mpsc::Receiver<()>>> {
        self.kicked.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Whether the server stopped to start again on a new version.
    pub fn restarting(&self) -> bool {
        self.restart.load(Ordering::Relaxed)
    }

    /// Whether automatic updates are on.
    pub fn auto(&self) -> bool {
        self.updater.is_some() && self.auto.load(Ordering::Relaxed)
    }

    fn updater(&self) -> Result<&Arc<Updater>> {
        self.updater.as_ref().ok_or_else(|| {
            Error::new(
                auth::failed_precondition(),
                "Updates are turned off on this server (-updates=false).",
            )
        })
    }

    fn proto(&self) -> pb::Updates {
        let Some(updater) = &self.updater else {
            return pb::Updates {
                current_version: version().to_owned(),
                state: pb::UpdateState::Idle,
                blocked: pb::UpdateBlock::TurnedOff,
                ..Default::default()
            };
        };
        let now = updater.status();
        let latest = now.latest.as_deref();
        pb::Updates {
            current_version: or_dev(&now.current).to_owned(),
            latest_version: latest.map(|l| l.version.clone()).unwrap_or_default(),
            release_url: latest.map(|l| l.url.clone()).unwrap_or_default(),
            published: latest.and_then(|l| l.published).map(timestamp),
            available: now.available,
            checked: now.checked.map(timestamp),
            check_error: sentence(&now.check_error),
            auto: self.auto.load(Ordering::Relaxed),
            state: match now.state {
                State::Idle => pb::UpdateState::Idle,
                State::Checking => pb::UpdateState::Checking,
                State::Installing => pb::UpdateState::Installing,
                State::Restarting => pb::UpdateState::Restarting,
            },
            install_error: sentence(&now.install_error),
            blocked: match now.blocked {
                None => pb::UpdateBlock::Unspecified,
                Some(Block::DevBuild) => pb::UpdateBlock::DevBuild,
                Some(Block::NoDownload) => pb::UpdateBlock::NoDownload,
            },
        }
    }
}

/// This server's version as people are told it.
pub(super) fn version() -> &'static str {
    or_dev(bare(crate::VERSION))
}

fn or_dev(version: &str) -> &str {
    if version.is_empty() {
        "dev"
    } else {
        version
    }
}

/// Another change is under way.
fn aborted(msg: String) -> Error {
    let code = Code::new("aborted");
    grpcx::register_code(code, kinetio_http::grpc::Code::Aborted);
    Error::new(code, msg)
}

/// Makes an updater's message read as a sentence: a capital first and a
/// full stop last.
fn sentence(msg: &str) -> String {
    let mut letters = msg.trim().chars();
    let Some(first) = letters.next() else {
        return String::new();
    };
    let mut out: String = first.to_uppercase().chain(letters).collect();
    if !out.ends_with('.') {
        out.push('.');
    }
    out
}

/// Adds the calls to `settings`.
pub(super) fn serve(
    s: &Rc<Settings>,
    upkeep: &Arc<Upkeep>,
    settings: &grpcx::Service<SettingsService>,
) {
    let u = upkeep.clone();
    let get = async move |_: &Settings, _: Ctx, _: pb::GetUpdatesRequest| {
        Ok(pb::GetUpdatesResponse {
            updates: Some(u.proto()),
        })
    };
    settings.unary("GetUpdates", endpoint(s, get));
    let u = upkeep.clone();
    let check = async move |_: &Settings, _: Ctx, _: pb::CheckForUpdatesRequest| check(&u).await;
    settings.unary("CheckForUpdates", endpoint(s, check));
    let u = upkeep.clone();
    let install = async move |s: &Settings, ctx: Ctx, _: pb::InstallUpdateRequest| {
        s.install_update(&u, &ctx).await
    };
    settings.unary("InstallUpdate", endpoint(s, install));
    let u = upkeep.clone();
    let auto = async move |s: &Settings, ctx: Ctx, req: pb::UpdateAutoUpdatesRequest| {
        s.update_auto_updates(&u, &ctx, req.auto).await
    };
    settings.unary("UpdateAutoUpdates", endpoint(s, auto));
}

/// Asks GitHub for the newest release now. A failed check comes back in
/// `check_error`, so the page can say what went wrong.
async fn check(upkeep: &Upkeep) -> Result<pb::CheckForUpdatesResponse> {
    if upkeep.updater()?.check().await == Err(update::Error::Busy) {
        return Err(aborted("An update is already under way.".to_owned()));
    }
    Ok(pb::CheckForUpdatesResponse {
        updates: Some(upkeep.proto()),
    })
}

fn installing(to: &str, from: &str) -> String {
    format!("installing version {to} over {from}")
}

impl Settings {
    /// Starts installing the newest release.
    async fn install_update(
        &self,
        upkeep: &Upkeep,
        ctx: &Ctx,
    ) -> Result<pb::InstallUpdateResponse> {
        let updater = upkeep.updater()?;
        let p = caller(ctx)?;
        updater.install().await.map_err(|e| {
            let msg = sentence(&e.to_string());
            match e {
                update::Error::Busy => aborted(msg),
                _ => Error::new(auth::failed_precondition(), msg),
            }
        })?;
        let now = updater.status();
        if let Some(latest) = &now.latest {
            let detail = installing(&latest.version, &now.current);
            self.record
                .audit(p, "settings.update", &latest.version, &detail)
                .await;
        }
        Ok(pb::InstallUpdateResponse {
            updates: Some(upkeep.proto()),
        })
    }

    /// Turns automatic updates on or off.
    async fn update_auto_updates(
        &self,
        upkeep: &Upkeep,
        ctx: &Ctx,
        auto: bool,
    ) -> Result<pb::UpdateAutoUpdatesResponse> {
        upkeep.updater()?;
        let p = caller(ctx)?;
        let db = self.db().await?;
        store::set(&db, None, KEY_UPDATES, &format!(r#"{{"auto":{auto}}}"#)).await?;
        drop(db);
        upkeep.auto.store(auto, Ordering::Relaxed);
        let what = if auto {
            // Full when it was asked already and hasn't looked yet.
            let _ = upkeep.kick.try_send(());
            "on: new versions are installed as they come out"
        } else {
            "off: new versions are installed only when someone presses Update"
        };
        self.record
            .audit(p, "settings.auto_updates", "", what)
            .await;
        Ok(pb::UpdateAutoUpdatesResponse {
            updates: Some(upkeep.proto()),
        })
    }

    /// Installs new versions as they come out while automatic updates are
    /// on: it looks soon after start and when they are turned on, then
    /// every `interval`. It ends when the server restarts on a new version,
    /// and at once when another core runs it already.
    pub async fn run_updates(&self, interval: Duration) {
        let Some(upkeep) = &self.upkeep else {
            return;
        };
        let mut kicked = Kicked::taken(upkeep);
        let (Some(updater), Some(kicks)) = (&upkeep.updater, &mut kicked.kicks) else {
            return;
        };
        let mut wait = FIRST_LOOK;
        loop {
            let _ = kinetio::time::timeout(wait, kicks.recv()).await;
            wait = interval;
            if upkeep.auto() && self.update_now(updater).await {
                return;
            }
        }
    }

    /// Looks for a new version and installs it. True when the server is
    /// restarting on it.
    async fn update_now(&self, updater: &Updater) -> bool {
        match updater.check().await {
            Ok(()) => {}
            Err(update::Error::Busy) => return false,
            Err(e) => {
                log::warn("update: check failed", &[("error", e.to_string().into())]);
                return false;
            }
        }
        let now = updater.status();
        let (true, None, Some(latest)) = (now.available, now.blocked, &now.latest) else {
            return false;
        };
        let (from, to) = (&now.current, &latest.version);
        self.record
            .audit_in(
                "",
                "automatic updates",
                "settings.update",
                to,
                &installing(to, from),
            )
            .await;
        let why = match updater.install_now().await {
            Ok(()) => return true,
            Err(update::Error::Failed(why)) => why,
            Err(update::Error::Busy | update::Error::UpToDate) => return false,
        };
        log::error(
            "update: automatic update failed",
            &[("version", to.into()), ("error", (&why).into())],
        );
        let subject = format!("Automatic update to mimir-server {to} failed");
        let body = format!(
            "mimir-server {from} couldn't update itself to {to}: {}\n\nIt keeps running the version it has and tries again later. You can also try now from the About page.",
            sentence(&why)
        );
        self.notifier.notify(&subject, &body).await;
        false
    }

    /// Keeps a version an update brought for good once it has served for a
    /// minute; until then, one that keeps failing to start is set aside.
    pub async fn confirm_update(&self, data: String) {
        kinetio::time::sleep(CONFIRM).await;
        let confirmed =
            kinetio::spawn_blocking(move || launch::confirm(&data, crate::VERSION)).await;
        match confirmed {
            Ok(None) => {}
            Ok(Some(from)) => {
                log::info(
                    "update: now running the new version",
                    &[("version", crate::VERSION.into()), ("from", (&from).into())],
                );
                self.updated(&from).await;
            }
            Err(e) => log::warn(
                "update: couldn't record that this version started",
                &[("error", e.into())],
            ),
        }
    }

    /// Records, once the server serves after an update, which version it
    /// came from.
    async fn updated(&self, from: &str) {
        let now = version();
        let detail = format!("now running version {now}, updated from {from}");
        self.record
            .audit_in("", "mimir-server", "settings.updated", now, &detail)
            .await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn messages_read_as_sentences() {
        assert_eq!(sentence(" couldn't reach it "), "Couldn't reach it.");
        assert_eq!(sentence("Done."), "Done.");
        assert_eq!(sentence("élan"), "Élan.");
        assert_eq!(sentence("  "), "");
    }

    #[test]
    fn the_stored_setting() {
        assert_eq!(read(""), Ok(false));
        assert_eq!(read(r#"{"auto":true}"#), Ok(true));
        assert_eq!(read(r#"{"auto":false}"#), Ok(false));
        assert_eq!(read("{}"), Ok(false));
        assert!(read("nonsense").is_err() && read(r#"{"auto":"yes"}"#).is_err());
    }

    /// Go's `TestUpdates` with updates turned off: nothing to check.
    #[test]
    fn updates_turned_off() {
        let upkeep = Upkeep::new(None, true, Arc::default());
        assert!(!upkeep.auto());
        let told = upkeep.proto();
        assert_eq!(told.blocked, pb::UpdateBlock::TurnedOff);
        assert_eq!(told.current_version, version());
        let refused = kinetio::block_on(check(&upkeep)).err();
        assert_eq!(
            refused.map(|e| (e.code, e.message)),
            Some((
                auth::failed_precondition(),
                "Updates are turned off on this server (-updates=false).".into()
            ))
        );
    }

    #[test]
    fn one_loop_hears_the_kicks_and_the_next_after_it() {
        let upkeep = Upkeep::new(None, true, Arc::default());
        let first = Kicked::taken(&upkeep);
        assert!(first.kicks.is_some());
        drop(Kicked::taken(&upkeep));
        assert!(Kicked::taken(&upkeep).kicks.is_none());
        drop(first);
        assert!(Kicked::taken(&upkeep).kicks.is_some());
    }

    /// Before a check nothing is known, and a development build says why
    /// it can't update itself.
    #[test]
    fn a_development_build() {
        let upkeep = Upkeep::new(Some(Updater::new("dev", "", || {})), true, Arc::default());
        let told = upkeep.proto();
        assert!(upkeep.auto() && told.auto && told.checked.is_none());
        assert_eq!(told.current_version, "dev");
        assert_eq!(told.blocked, pb::UpdateBlock::DevBuild);
        assert_eq!(told.state, pb::UpdateState::Idle);
    }
}
