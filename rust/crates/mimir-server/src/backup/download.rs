// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! `GET /api/backup`: an admin's download of the main database, as
//! pg_dump's custom format (restore it with pg_restore). A plain download
//! rather than an API call, so that the browser can save it. The dump goes
//! to a temporary file first, so one that fails half way is an error and
//! not a cut-off download. internal/server/server.go's `backupHandler`.

use std::fs::File;
use std::io::Read as _;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use chrono::Utc;
use kinetio_http::stream::ResponseWriter;
use kinetio_http::{HeaderList, Request, StatusCode};

use super::pgtools::{self, Error};
use crate::auth::{Guard, SETTINGS_MANAGE};
use crate::config::plain;
use crate::{config_file, log};

/// How much of the file is read and sent at a time.
const CHUNK: usize = 256 << 10;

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
        let made =
            kinetio::spawn_blocking(move || dump(&url, || stopped.load(Ordering::Relaxed))).await;
        match made {
            Ok((file, size)) => send(req, response, file, size).await,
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

async fn send(req: &Request<'_>, mut response: ResponseWriter, file: File, size: u64) {
    let name = Utc::now().format("%Y-%m-%d-%H%M%S");
    let mut headers = HeaderList::new();
    for (name, value) in [
        ("content-type", "application/octet-stream".to_owned()),
        (
            "content-disposition",
            format!("attachment; filename=\"mimir-{name}.dump\""),
        ),
        ("cache-control", "no-store".to_owned()),
        ("content-length", size.to_string()),
    ] {
        // Names and values are all valid: insert cannot fail.
        let _ = headers.insert(name, value);
    }
    if req.method() == kinetio_http::Method::Head {
        return response.respond(StatusCode::OK, headers);
    }
    response.send_head(StatusCode::OK, headers);
    let (mut file, mut chunk) = (file, Vec::new());
    loop {
        let read = kinetio::spawn_blocking(move || {
            let read = (&mut file).take(CHUNK as u64).read_to_end(&mut chunk);
            read.map(|n| (file, chunk, n))
        });
        match read.await {
            Ok((_, _, 0)) => return response.finish(None),
            Ok((f, mut c, _)) => {
                // A client that went away ends the download.
                if response.write_vec(&mut c).await.is_err() {
                    return;
                }
                c.clear();
                (file, chunk) = (f, c);
            }
            // Dropped unfinished, so the client sees that it is cut off.
            Err(e) => return log::error("backup", &[("error", plain(&e).into())]),
        }
    }
}

/// Go's `http.Error`.
async fn refuse(mut response: ResponseWriter, status: StatusCode, why: &str) {
    let mut headers = HeaderList::new();
    let _ = headers.insert("content-type", "text/plain; charset=utf-8");
    response.send_head(status, headers);
    let _ = response.write(format!("{why}\n").as_bytes()).await;
    response.finish(None);
}
