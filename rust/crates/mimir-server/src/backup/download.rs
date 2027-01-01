// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! `GET /api/backup`: an admin's download of the main database, as pg_dump's
//! custom format (restore it with pg_restore). A plain download rather than an
//! API call, so that the browser can save it. The dump goes to a temporary
//! file first, so one that fails half way is an error and not a cut-off
//! download, and so that the browser is told how large it is.

use std::fs::File;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use chrono::Utc;
use kinetio_http::stream::ResponseWriter;
use kinetio_http::{HeaderList, Request, StatusCode};
use mimir_os::cpus;

use super::pgtools::{self, Error};
use crate::auth::{Guard, SETTINGS_MANAGE};
use crate::config::plain;
use crate::downloads::reply::{Body, Reply};
use crate::{config_file, log};

const SIGN_IN: &str = "Sign in as an admin to download a backup.";
const FAILED: &str = "Couldn't make the backup.";
const NO_TOOL: &str = "This server can't make backups because pg_dump isn't installed where it runs. Back up the database with pg_dump --format=custom instead, or install the PostgreSQL client tools on the server.";

/// Answers the downloads.
#[derive(Clone)]
pub struct Download {
    guard: Guard,
    database_url: String,
}

/// Tells the dump to stop once nobody waits for it.
struct Gone(Arc<AtomicBool>);

impl Drop for Gone {
    fn drop(&mut self) {
        self.0.store(true, Ordering::Relaxed);
    }
}

impl Download {
    pub fn new(guard: Guard, database_url: String) -> Download {
        Download {
            guard,
            database_url,
        }
    }

    pub async fn serve(&self, req: &Request<'_>, response: ResponseWriter) {
        if !self.may(req).await {
            return refuse(response, StatusCode::FORBIDDEN, SIGN_IN).await;
        }
        let gone = Gone(Arc::default());
        let (url, stopped) = (self.database_url.clone(), gone.0.clone());
        let made = cpus::aside(move || dump(&url, || stopped.load(Ordering::Relaxed))).await;
        match made {
            Ok((file, size)) => reply(file, size).send(req, response, "backup").await,
            Err(Error::Missing(_)) => {
                refuse(response, StatusCode::NOT_IMPLEMENTED, NO_TOOL).await;
            }
            Err(Error::Failed(why)) => {
                log::error("backup", &[("error", why.into())]);
                refuse(response, StatusCode::INTERNAL_SERVER_ERROR, FAILED).await;
            }
        }
    }

    /// Whether an admin signed in in the browser asks: an API key doesn't
    /// do, nor a sign-in that still waits for its second step.
    async fn may(&self, req: &Request<'_>) -> bool {
        let Ok(Some(p)) = self.guard.caller(req).await else {
            return false;
        };
        p.session.as_ref().is_some_and(|s| !s.pending) && p.can(SETTINGS_MANAGE)
    }
}

/// The dump and its size. Its name is gone from the disk already, so
/// nothing is left behind however the download ends.
fn dump(url: &str, stopped: impl Fn() -> bool) -> Result<(File, u64), Error> {
    let failed = |e: std::io::Error| Error::Failed(plain(&e));
    let dir = std::env::temp_dir().join(format!("mimir-backup-{}", uuid::Uuid::new_v4().simple()));
    config_file::private_dir(&dir).map_err(failed)?;
    let path = dir.join("mimir.dump");
    let made = pgtools::dump(url, &path.to_string_lossy(), stopped).and_then(|()| {
        let file = File::open(&path).map_err(failed)?;
        let size = file.metadata().map_err(failed)?.len();
        Ok((file, size))
    });
    let _ = std::fs::remove_dir_all(&dir);
    made
}

/// The dump as a file to save, named after the time.
fn reply(file: File, size: u64) -> Reply {
    let name = format!("mimir-{}.dump", Utc::now().format("%Y-%m-%d-%H%M%S"));
    let body = Body::File {
        file: file.into(),
        from: 0,
        len: size,
    };
    Reply::download("application/octet-stream", &name, body)
}

async fn refuse(mut response: ResponseWriter, status: StatusCode, why: &str) {
    let mut headers = HeaderList::new();
    let _ = headers.insert("content-type", "text/plain; charset=utf-8");
    response.send_head(status, headers);
    let _ = response.write(format!("{why}\n").as_bytes()).await;
    response.finish(None);
}
