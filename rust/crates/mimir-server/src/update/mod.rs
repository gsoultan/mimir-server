// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! Keeping mimir-server up to date: it asks GitHub for the newest release,
//! downloads the file for this machine, checks it against the release's
//! SHA256SUMS, makes sure it runs here, and restarts the server on it.
//! internal/update.
//!
//! The new program is kept in the data folder, under `updates/`, and never
//! written over the installed one. The data folder is the one place the
//! server can always write, whether it was installed from an archive, a
//! Linux package or a container image, and the installed program stays as
//! it was. Each start, [`launch::launch`] looks there and switches to a
//! newer version kept in it. A newer installed program, from a package
//! upgrade or a new image, wins over an older kept one, which is then
//! deleted. A kept version that fails to start three times in a row is set
//! aside, and the installed program runs again.

mod github;
pub mod launch;
mod unpack;
mod unzip;
pub mod version;

use std::path::Path;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use chrono::{DateTime, Utc};
use kinetio_http_tls::ClientConfig;

use crate::config::plain;
use crate::log;
use github::GitHub;
use launch::Manifest;
use unpack::Temporary;
use version::{bare, is_release, newer};

pub use github::Release;

/// GitHub's API. A test build can point it at a copy of GitHub, by
/// building with `MIMIR_UPDATE_API` set.
const API: &str = match option_env!("MIMIR_UPDATE_API") {
    Some(api) => api,
    None => "https://api.github.com",
};

/// How long downloading and trying a new version may take.
const INSTALL: Duration = Duration::from_secs(30 * 60);

/// What the updater is doing.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum State {
    #[default]
    Idle,
    Checking,
    Installing,
    /// The new version is ready and the server is stopping to start again
    /// on it.
    Restarting,
}

/// Why this server can't update itself.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Block {
    /// A development build has no release to compare with.
    DevBuild,
    /// The release has no file for this machine.
    NoDownload,
}

/// What the updater knows.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Status {
    pub current: String,
    /// The newest release, once a check found one.
    pub latest: Option<Arc<Release>>,
    pub checked: Option<DateTime<Utc>>,
    pub check_error: String,
    pub state: State,
    /// Why the last install failed, until the next starts.
    pub install_error: String,
    /// Whether `latest` is newer than `current`.
    pub available: bool,
    pub blocked: Option<Block>,
}

/// Why a check or an install didn't happen.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Error {
    /// Another is under way.
    Busy,
    /// Nothing newer is out.
    UpToDate,
    Failed(String),
}

impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Error::Busy => f.write_str("an update is already under way"),
            Error::UpToDate => f.write_str("this is already the newest version"),
            Error::Failed(why) => f.write_str(why),
        }
    }
}

/// The machine a release's file is for, in Go's words.
#[derive(Clone, Debug)]
struct Machine {
    os: &'static str,
    arch: &'static str,
    /// Whether this is the static build.
    fixed: bool,
}

impl Machine {
    fn this() -> Machine {
        Machine {
            os: match std::env::consts::OS {
                "macos" => "darwin",
                os => os,
            },
            arch: match std::env::consts::ARCH {
                "x86_64" => "amd64",
                "aarch64" => "arm64",
                arch => arch,
            },
            fixed: unpack::is_static(),
        }
    }

    fn windows(&self) -> bool {
        self.os == "windows"
    }

    /// The release file for this machine: the archive, or for a static
    /// build on Linux (the container image and Alpine package) the static
    /// one, since the usual Linux build needs glibc.
    fn asset(&self, tag: &str) -> String {
        let fixed = if self.fixed { "_static" } else { "" };
        let kind = if self.windows() { "zip" } else { "tar.gz" };
        format!("mimir-server_{tag}_{}_{}{fixed}.{kind}", self.os, self.arch)
    }

    /// What the program of a version is called in the updates folder.
    fn program(&self, version: &str) -> String {
        let end = if self.windows() { ".exe" } else { "" };
        format!("{}{version}{end}", launch::BINARY_PREFIX)
    }
}

/// What a check or an install changes.
#[derive(Default)]
struct Known {
    latest: Option<Arc<Release>>,
    checked: Option<DateTime<Utc>>,
    check_error: String,
    state: State,
    install_error: String,
}

/// Checks for and installs new versions. One is shared by every core.
pub struct Updater {
    /// The running version, such as "0.4.0"; anything else, such as "dev",
    /// can check but never installs.
    current: String,
    data: String,
    api: String,
    machine: Machine,
    trust: Option<ClientConfig>,
    /// Called once a new version is kept and checked: it stops the server
    /// and starts it again, which [`launch::launch`] then switches to the
    /// new version.
    restart: Box<dyn Fn() + Send + Sync>,
    known: Mutex<Known>,
}

impl Updater {
    /// The updater of a server at version `current` with the data folder
    /// `data`.
    pub fn new(current: &str, data: &str, restart: impl Fn() + Send + Sync + 'static) -> Updater {
        Updater {
            current: current.to_owned(),
            data: data.to_owned(),
            api: API.to_owned(),
            machine: Machine::this(),
            trust: None,
            restart: Box::new(restart),
            known: Mutex::default(),
        }
    }

    fn known(&self) -> MutexGuard<'_, Known> {
        self.known.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// What the updater knows now.
    pub fn status(&self) -> Status {
        let known = self.known();
        let latest = known.latest.clone();
        let available = latest
            .as_ref()
            .is_some_and(|l| newer(&l.version, &self.current));
        let lacking = latest
            .as_ref()
            .is_some_and(|l| !l.assets.contains_key(&self.machine.asset(&l.tag)));
        Status {
            current: bare(&self.current).to_owned(),
            checked: known.checked,
            check_error: known.check_error.clone(),
            state: known.state,
            install_error: known.install_error.clone(),
            available,
            blocked: if !is_release(&self.current) {
                Some(Block::DevBuild)
            } else {
                (available && lacking).then_some(Block::NoDownload)
            },
            latest,
        }
    }

    /// Moves from idle to `state`, or says the updater is busy.
    fn begin(&self, state: State) -> Result<Working<'_>, Error> {
        let mut known = self.known();
        if known.state != State::Idle {
            return Err(Error::Busy);
        }
        known.state = state;
        Ok(Working {
            updater: self,
            then: State::Idle,
        })
    }

    fn github(&self) -> GitHub {
        GitHub::new(&self.api, &self.current, self.trust.clone())
    }

    /// Asks GitHub for the newest release now.
    pub async fn check(&self) -> Result<(), Error> {
        let _working = self.begin(State::Checking)?;
        self.look().await
    }

    async fn look(&self) -> Result<(), Error> {
        let found = self.github().latest().await;
        let mut known = self.known();
        known.checked = Some(Utc::now());
        match found {
            Ok(release) => {
                known.latest = Some(Arc::new(release));
                known.check_error.clear();
                Ok(())
            }
            Err(why) => {
                known.check_error.clone_from(&why);
                Err(Error::Failed(why))
            }
        }
    }

    /// Looks for the newest release, and when it is newer, downloads and
    /// checks it in the background, then restarts the server. It returns
    /// once the download has started; [`Updater::status`] follows it.
    pub async fn install(self: &Arc<Updater>) -> Result<(), Error> {
        let (working, release) = self.start().await?;
        // The download goes on even when the request that asked for it ends.
        drop(working.handed_over());
        let updater = self.clone();
        kinetio::spawn(async move {
            let _ = updater.finish(&release).await;
        });
        Ok(())
    }

    /// Does what [`Updater::install`] does and waits for it, for automatic
    /// updates.
    pub async fn install_now(&self) -> Result<(), Error> {
        let (working, release) = self.start().await?;
        drop(working.handed_over());
        self.finish(&release).await
    }

    /// Finds the release to install, the updater then being at it.
    async fn start(&self) -> Result<(Working<'_>, Arc<Release>), Error> {
        let working = self.begin(State::Installing)?;
        self.known().install_error.clear();
        self.look().await?;
        let status = self.status();
        let failed = |why: String| Err(Error::Failed(why));
        match (status.latest, status.blocked) {
            (_, Some(Block::DevBuild)) => {
                failed("a development build can't update itself".to_owned())
            }
            (Some(latest), Some(Block::NoDownload)) => failed(format!(
                "version {} has no download for this machine ({})",
                latest.version,
                self.machine.asset(&latest.tag)
            )),
            (Some(latest), None) if status.available => Ok((working, latest)),
            _ => Err(Error::UpToDate),
        }
    }

    /// Installs `release` and restarts the server on it.
    async fn finish(&self, release: &Release) -> Result<(), Error> {
        let mut working = Working {
            updater: self,
            then: State::Idle,
        };
        let versions = [
            ("from", self.current.as_str().into()),
            ("to", release.version.as_str().into()),
        ];
        log::info("update: downloading", &versions);
        let staged = kinetio::time::timeout(INSTALL, self.stage(release))
            .await
            .unwrap_or_else(|_| Err("the download stopped: context deadline exceeded".to_owned()));
        if let Err(why) = staged {
            let [from, to] = versions;
            log::error("update: failed", &[from, to, ("error", (&why).into())]);
            self.known().install_error.clone_from(&why);
            return Err(Error::Failed(why));
        }
        log::info("update: ready; restarting on the new version", &versions);
        working.then = State::Restarting;
        drop(working);
        (self.restart)();
        Ok(())
    }

    /// Downloads a release, checks it, and keeps it as the version
    /// [`launch::launch`] switches to.
    async fn stage(&self, release: &Release) -> Result<(), String> {
        let name = self.machine.asset(&release.tag);
        let Some(sums) = release.assets.get("SHA256SUMS") else {
            return Err(format!(
                "version {} has no SHA256SUMS to check its download against",
                release.version
            ));
        };
        let github = self.github();
        let want = github.expected_sum(sums, &name).await?;
        let dir = launch::folder(&self.data);
        let (archive, file) = fresh(&dir)?;
        let url = release.assets.get(&name).map_or("", String::as_str);
        let to = file
            .try_clone()
            .map_err(|e| format!("couldn't save the download: {}", plain(&e)))?;
        if github.download(url, to).await? != want {
            return Err(format!(
                "the download of {name} doesn't match its SHA256SUMS, so it wasn't used"
            ));
        }
        let manifest = Manifest {
            version: release.version.clone(),
            file: self.machine.program(&release.version),
            from: bare(&self.current).to_owned(),
            ..Manifest::default()
        };
        let unpack = if self.machine.windows() {
            unzip::unpack
        } else {
            unpack::unpack
        };
        kinetio::spawn_blocking(move || {
            let kept = keep(&dir, file, unpack, manifest);
            drop(archive);
            kept
        })
        .await
    }
}

/// The updater at work; idle again, or at `then`, when this is dropped, so
/// that a call given up half way doesn't leave it busy for good.
struct Working<'a> {
    updater: &'a Updater,
    then: State,
}

impl Working<'_> {
    /// Stays at work: what follows ends it.
    fn handed_over(mut self) -> Self {
        self.then = State::Installing;
        self
    }
}

impl Drop for Working<'_> {
    fn drop(&mut self) {
        self.updater.known().state = self.then;
    }
}

/// A new file in the updates folder, made now if it isn't there, for the
/// download.
fn fresh(dir: &Path) -> Result<(Temporary, std::fs::File), String> {
    crate::config_file::private_dir(dir)
        .map_err(|e| format!("couldn't make the updates folder: {}", plain(&e)))?;
    let path = dir.join(format!("download-{}", uuid::Uuid::new_v4().simple()));
    let file = mimir_os::files::new_private(&path)
        .map_err(|e| format!("couldn't save the download: {}", plain(&e)))?;
    Ok((Temporary(path), file))
}

/// Takes the program out of the archive, tries it and keeps it.
fn keep(
    dir: &Path,
    archive: std::fs::File,
    unpack: fn(std::fs::File, &Path) -> Result<(), String>,
    mut manifest: Manifest,
) -> Result<(), String> {
    let path = dir.join(&manifest.file);
    let tmp = Temporary(dir.join(format!("{}.tmp", manifest.file)));
    unpack(archive, &tmp.0)?;
    unpack::try_run(&tmp.0)?;
    std::fs::rename(&tmp.0, &path)
        .map_err(|e| format!("couldn't keep the new version: {}", plain(&e)))?;
    manifest.sha256 = launch::file_sha256(&path).map_err(|e| plain(&e))?;
    manifest.write(dir).map_err(|e| plain(&e))
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
mod tests;
