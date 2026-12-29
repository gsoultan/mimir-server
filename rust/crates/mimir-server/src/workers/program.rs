// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! Handing this server's own program to a worker that shows its token, so that
//! a rented GPU runs the server's version: at `GET /api/workers/program`.
//!
//! The file goes out in pieces, so a download holds one piece in memory
//! however large the program is. It is always sent whole: the machines
//! fetch it with curl, which asks for no parts.

use crate::log;
use std::io;
use std::path::PathBuf;
use std::time::Duration;

use chrono::{DateTime, Utc};
use kinetio::fs::File;
use kinetio::time::timeout;
use kinetio_http::stream::{BodyReader, ResponseWriter};
use kinetio_http::{HeaderList, Method, Request, Response, Service, StatusCode};
use mimir_cluster::gpu::PROGRAM_PATH;

use super::gpu::{SERVES_PROGRAM, STATIC};
use super::{shown_token, store, Workers};
use crate::auth::hash_token;

/// The program this process runs, on Linux, where alone it is handed out.
/// An upgrade puts another file in the program's place while this process
/// goes on; this still opens the one that runs, which is the version the
/// machine has to have.
const OWN: &str = "/proc/self/exe";

/// How much of the file is read and sent at a time.
const PIECE: usize = 256 << 10;

/// How long one piece may take to be sent before the machine is taken to
/// be gone.
const PATIENCE: Duration = Duration::from_secs(60);

/// Why a request isn't answered with the program.
struct Refused(StatusCode, &'static str);

/// The program, open for reading, and when it was last changed.
struct Program {
    file: File,
    changed: Option<DateTime<Utc>>,
}

impl Workers {
    /// `rest` with the program served in front of it.
    pub fn program_before<L>(&self, rest: L) -> Before<L> {
        Before {
            workers: self.clone(),
            path: None,
            rest,
        }
    }

    /// Checks the token a request shows.
    async fn may_download(&self, req: &Request<'_>) -> Result<(), Refused> {
        let secret = shown_token(req).ok_or(Refused(
            StatusCode::UNAUTHORIZED,
            "Show a worker token: Authorization: Bearer mimirw_...",
        ))?;
        let invalid = Refused(StatusCode::UNAUTHORIZED, "That worker token isn't valid.");
        let Ok(db) = self.db().await else {
            return Err(invalid);
        };
        match store::by_token(&db, &hash_token(secret)).await {
            Ok(Some(_)) => Ok(()),
            _ => Err(invalid),
        }
    }
}

/// A service with the program in front of it: see
/// [`Workers::program_before`].
pub struct Before<L> {
    workers: Workers,
    /// The file handed out, when not this process's own.
    path: Option<PathBuf>,
    rest: L,
}

impl<L> Before<L> {
    /// Hands out the file at `path` rather than this process's own.
    #[must_use]
    pub fn with_file(mut self, path: PathBuf) -> Before<L> {
        self.path = Some(path);
        self
    }

    /// The program, for a caller that may have it.
    async fn open(&self, req: &Request<'_>) -> Result<Program, Refused> {
        self.workers.may_download(req).await?;
        if !SERVES_PROGRAM {
            return Err(Refused(StatusCode::NOT_FOUND, not_served(STATIC)));
        }
        let unread = |_: io::Error| {
            let why = "The console can't read its own program.";
            Refused(StatusCode::INTERNAL_SERVER_ERROR, why)
        };
        let file = match &self.path {
            Some(path) => File::open(path).await,
            None => own(),
        };
        let file = file.map_err(unread)?;
        let about = file.metadata().await.map_err(unread)?;
        Ok(Program {
            file,
            changed: about.modified().ok().map(DateTime::from),
        })
    }

    async fn answer(&self, req: &Request<'_>, mut to: ResponseWriter) {
        let program = match self.open(req).await {
            Ok(program) => program,
            Err(Refused(status, why)) => return refuse(to, status, why).await,
        };
        let mut headers = HeaderList::new();
        // Valid headers, so inserting them can't fail.
        let _ = headers.insert("content-type", "application/octet-stream");
        if let Some(t) = program.changed {
            let _ = headers.insert(
                "last-modified",
                t.format("%a, %d %b %Y %H:%M:%S GMT").to_string(),
            );
        }
        to.send_head(StatusCode::OK, headers);
        if req.method() == Method::Head {
            return to.finish(None);
        }
        match send(&program.file, &mut to).await {
            Ok(()) => to.finish(None),
            // Left unfinished, so the machine sees that it isn't whole.
            Err(why) => log::warn(
                "workers: handing out the program",
                &[("error", why.to_string().into())],
            ),
        }
    }
}

/// Opens the program this process runs. That waits for no disk, so it isn't
/// left to the ring, which can't follow this link on Linux before 5.12.
fn own() -> io::Result<File> {
    std::fs::File::open(OWN).map(File::from)
}

/// Why this program isn't handed to a machine.
fn not_served(is_static: bool) -> &'static str {
    match is_static {
        true => "This console runs the static build of mimir-server, which can't use a GPU; download the ordinary build for linux/amd64 elsewhere.",
        false => "This console doesn't run on linux/amd64; download mimir-server for linux/amd64 elsewhere.",
    }
}

async fn refuse(mut to: ResponseWriter, status: StatusCode, why: &str) {
    let mut headers = HeaderList::new();
    let _ = headers.insert("content-type", "text/plain; charset=utf-8");
    let _ = headers.insert("x-content-type-options", "nosniff");
    to.send_head(status, headers);
    let _ = to.write(format!("{why}\n").as_bytes()).await;
    to.finish(None);
}

async fn send(file: &File, to: &mut ResponseWriter) -> io::Result<()> {
    let gone = || io::Error::from(io::ErrorKind::ConnectionReset);
    let mut at = 0u64;
    let mut piece = Vec::new();
    loop {
        piece.clear();
        piece.reserve(PIECE);
        let (read, mut full) = file.read_at(piece, at).await;
        let n = read?;
        if n == 0 {
            return Ok(());
        }
        at += n as u64;
        timeout(PATIENCE, to.write_vec(&mut full))
            .await
            .map_err(|_| io::Error::from(io::ErrorKind::TimedOut))?
            .map_err(|_| gone())?;
        piece = full;
    }
}

fn is_program(req: &Request<'_>) -> bool {
    req.path() == PROGRAM_PATH
}

impl<L: Service> Service for Before<L> {
    async fn call(&self, req: Request<'_>) -> Response {
        if !is_program(&req) {
            return self.rest.call(req).await;
        }
        // Reads are streams; Go's route takes nothing else.
        Response::text("Method Not Allowed\n")
            .status(StatusCode::METHOD_NOT_ALLOWED)
            .header("allow", "GET, HEAD")
    }

    fn is_stream(&self, req: &Request<'_>) -> bool {
        if is_program(req) {
            matches!(req.method(), Method::Get | Method::Head)
        } else {
            self.rest.is_stream(req)
        }
    }

    async fn call_stream(&self, req: Request<'_>, body: BodyReader, response: ResponseWriter) {
        if is_program(&req) {
            Box::pin(self.answer(&req, response)).await;
        } else {
            self.rest.call_stream(req, body, response).await;
        }
    }
}

#[cfg(all(test, target_os = "linux"))]
#[allow(clippy::unwrap_used)]
mod tests {
    use std::path::Path;
    use std::process::Command;

    use super::*;

    /// Set for the copy of the tests' program that is replaced as it runs.
    const REPLACED: &str = "MIMIR_TEST_REPLACED";

    /// Puts another version in the place of this program, as an upgrade
    /// does, and reads the one that runs.
    fn upgraded(me: &Path) {
        let size = me.metadata().unwrap().len();
        std::fs::remove_file(me).unwrap();
        std::fs::write(me, "the next version").unwrap();
        let (now, start) = kinetio::block_on(async {
            let file = own().unwrap();
            let about = file.metadata().await.unwrap();
            let (read, start) = file.read_at(Vec::with_capacity(4), 0).await;
            read.unwrap();
            (about.len(), start)
        });
        assert_eq!(now, size);
        assert!(start.starts_with(b"\x7fELF"));
    }

    #[test]
    fn the_program_that_runs_is_handed_out_after_an_upgrade() {
        let me = std::env::current_exe().unwrap();
        if std::env::var_os(REPLACED).is_some() {
            return upgraded(&me);
        }
        // The same test in a program that may be replaced.
        let copy = me.with_file_name(format!("replaced-{}", uuid::Uuid::now_v7()));
        std::fs::hard_link(&me, &copy).unwrap();
        let test = "the_program_that_runs_is_handed_out_after_an_upgrade";
        let ran = Command::new(&copy)
            .args(["--exact", &format!("workers::program::tests::{test}")])
            .env(REPLACED, "1")
            .output();
        let _ = std::fs::remove_file(&copy);
        let ran = ran.unwrap();
        let said = String::from_utf8_lossy(&ran.stdout);
        assert!(said.contains("1 passed"), "{said}");
    }
}
