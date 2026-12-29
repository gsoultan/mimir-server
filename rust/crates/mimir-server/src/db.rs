// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! One core's way to a database, connected on first use.
//!
//! What bounds it: how many connections a pool holds, and how long one of
//! them may stay silent, go by what the pool is for ([`Purpose`]). A call
//! waits 30 seconds at most for one that is free.

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::time::Duration;

use dbio_postgres::kinetio::{Manager, Pool};
use dbio_postgres::{Config, PoolError};
use kinetio::sync::Semaphore;
use stormbreaker::driver::postgres::AsyncPgDb;
use stormbreaker::Error;

use crate::dburl::Target;

/// How long a statement that takes long may say nothing: trimming a year of
/// history is a single one, silent until all of it is gone.
pub(crate) const LONG: Duration = Duration::from_secs(60 * 60);

/// What a pool is for.
#[derive(Clone, Copy, Debug)]
enum Purpose {
    /// The calls of one core, which shares the server's connections with
    /// the other cores.
    Calls,
    /// A thread that works beside them, for which two connections do.
    Beside,
    /// Statements that take up to [`LONG`], for which two do as well.
    Long,
}

/// A database this core reaches, through its own pool: a kinetio
/// connection stays on the core that opened it. Clones share the pool.
#[derive(Clone)]
pub struct Database {
    url: Option<Rc<str>>,
    purpose: Purpose,
    opening: Rc<Opening>,
}

/// A pool, and how it comes to be opened: by one call, while the others
/// that need it wait.
struct Opening {
    pool: RefCell<Option<AsyncPgDb>>,
    /// Held by the call that opens it. One that is given up lets go, and
    /// the next in line tries.
    turn: Semaphore,
    /// How often it couldn't be opened, and why the last time.
    failures: Cell<u64>,
    why: RefCell<String>,
}

impl Database {
    /// For a thread that works beside the calls, or for a few questions.
    pub fn new(url: Option<String>) -> Database {
        Database::with(url.map(Rc::from), Purpose::Beside)
    }

    /// For a core that answers calls.
    pub fn serving(url: Option<String>) -> Database {
        Database::with(url.map(Rc::from), Purpose::Calls)
    }

    /// The same database for statements that may take long, through a pool
    /// of its own that closes with the last clone of what this gives.
    pub fn patient(&self) -> Database {
        Database::with(self.url.clone(), Purpose::Long)
    }

    fn with(url: Option<Rc<str>>, purpose: Purpose) -> Database {
        Database {
            url,
            purpose,
            opening: Rc::new(Opening {
                pool: RefCell::default(),
                turn: Semaphore::new(1),
                failures: Cell::default(),
                why: RefCell::default(),
            }),
        }
    }

    /// The URL it connects with.
    pub fn url(&self) -> Option<&str> {
        self.url.as_deref()
    }

    /// Whether a URL was given at all.
    pub fn configured(&self) -> bool {
        self.url.is_some()
    }

    /// Whether both go through one pool.
    pub fn is_same(&self, other: &Database) -> bool {
        Rc::ptr_eq(&self.opening, &other.opening)
    }

    /// The pool, connecting it the first time.
    pub async fn get(&self) -> Result<AsyncPgDb, String> {
        match self.opened() {
            Some(db) => Ok(db),
            // Boxed: this is once for each core and large, and every call
            // that asks the database would make room for it.
            None => Box::pin(self.open()).await,
        }
    }

    fn opened(&self) -> Option<AsyncPgDb> {
        self.opening.pool.borrow().clone()
    }

    /// Opens the pool, or waits for the call that does and shares what
    /// comes of it: at a start under load, hundreds of calls ask at once.
    async fn open(&self) -> Result<AsyncPgDb, String> {
        let Some(url) = self.url.as_deref() else {
            return Err("no database configured".into());
        };
        let o = &*self.opening;
        let failures = o.failures.get();
        let _turn = o.turn.acquire().await.map_err(|e| e.to_string())?;
        if let Some(db) = self.opened() {
            return Ok(db);
        }
        if o.failures.get() != failures {
            return Err(o.why.borrow().clone());
        }
        let opened = connect(url, self.purpose).await;
        match &opened {
            Ok(db) => *o.pool.borrow_mut() = Some(db.clone()),
            Err(why) => {
                o.failures.set(failures.wrapping_add(1));
                why.clone_into(&mut o.why.borrow_mut());
            }
        }
        opened
    }

    /// Whether the database answers when it is asked something: a pooled
    /// connection may have died long ago without a word.
    pub async fn ping(&self) -> Result<(), String> {
        let db = self.get().await?;
        let mut conn = db.pool().get().await.map_err(|e| e.to_string())?;
        conn.ping().await.map_err(|e| e.to_string())
    }
}

/// Makes a pool and opens its first connection, so that a database that
/// can't be reached shows here.
async fn connect(url: &str, purpose: Purpose) -> Result<AsyncPgDb, String> {
    let target = Target::parse(url)?;
    let (limits, silence) = match purpose {
        Purpose::Calls => {
            let cores = mimir_os::serve::cores();
            (target.per_core(cores), target.io_timeout)
        }
        Purpose::Beside => (target.beside(), target.io_timeout),
        Purpose::Long => (target.beside(), target.io_timeout.max(LONG)),
    };
    let mut config: Config = target.url.parse().map_err(driver)?;
    config.io_timeout(Some(silence));
    let pool = Pool::new(Manager::new(config), limits);
    pool.get().await.map_err(refused)?;
    Ok(AsyncPgDb::from_pool(pool))
}

/// Why a pool has no connection to give.
pub(crate) fn refused(e: PoolError<dbio_postgres::Error>) -> String {
    match e {
        PoolError::Connect(e) => driver(e),
        e => driver(e),
    }
}

/// What the driver said, worded as stormbreaker words it elsewhere.
pub(crate) fn driver(e: impl std::error::Error + Send + Sync + 'static) -> String {
    Error::Driver(Box::new(e)).to_string()
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
pub(crate) mod tests {
    use std::io::{Read, Result as IoResult, Write};
    use std::net::{SocketAddr, TcpListener, TcpStream};
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering::SeqCst};
    use std::sync::{Arc, Mutex};

    use kinetio::time::{sleep, timeout};
    use kinetio::JoinHandle;
    use mimir_store as tables;
    use stormbreaker::prelude::*;

    use super::Database;
    use super::*;
    use crate::app::{Core, Shared};

    /// How a [`Fake`] takes whoever comes.
    #[derive(Clone, Copy, Debug, PartialEq)]
    pub(crate) enum Mood {
        /// Lets them in, and answers when asked whether it is there.
        Well,
        /// Lets them in, and never says a word again.
        Deaf,
        /// Takes the connection and says nothing at all.
        Silent,
        /// Turns them away.
        Starting,
    }

    /// As much of a PostgreSQL as it takes to see how it is asked. Each
    /// connection has a thread, which ends with it.
    pub(crate) struct Fake {
        at: SocketAddr,
        seen: Arc<Seen>,
    }

    struct Seen {
        mood: Mutex<Mood>,
        came: AtomicUsize,
        asked: AtomicUsize,
        over: AtomicBool,
    }

    impl Fake {
        pub(crate) fn new(mood: Mood) -> Fake {
            let door = TcpListener::bind("127.0.0.1:0").unwrap();
            let at = door.local_addr().unwrap();
            let seen = Arc::new(Seen {
                mood: Mutex::new(mood),
                came: AtomicUsize::new(0),
                asked: AtomicUsize::new(0),
                over: AtomicBool::new(false),
            });
            let by = seen.clone();
            std::thread::spawn(move || {
                for who in door.incoming().flatten() {
                    if by.over.load(SeqCst) {
                        return;
                    }
                    let by = by.clone();
                    // A client that hangs up ends it with an error.
                    std::thread::spawn(move || by.serve(who));
                }
            });
            Fake { at, seen }
        }

        pub(crate) fn url(&self, more: &str) -> String {
            format!("postgres://u:p@{}/m?sslmode=disable{more}", self.at)
        }

        pub(crate) fn is_now(&self, mood: Mood) {
            *self.seen.mood.lock().unwrap() = mood;
        }

        /// How many connections were made to it.
        pub(crate) fn came(&self) -> usize {
            self.seen.came.load(SeqCst)
        }

        /// How often it was asked whether it is there.
        pub(crate) fn asked(&self) -> usize {
            self.seen.asked.load(SeqCst)
        }
    }

    impl Drop for Fake {
        fn drop(&mut self) {
            self.seen.over.store(true, SeqCst);
            let _ = TcpStream::connect(self.at);
        }
    }

    impl Seen {
        fn mood(&self) -> Mood {
            *self.mood.lock().unwrap()
        }

        fn serve(&self, mut who: TcpStream) -> IoResult<()> {
            let mut size = [0; 4];
            who.read_exact(&mut size)?;
            message(&mut who, size)?;
            let mood = self.mood();
            self.came.fetch_add(1, SeqCst);
            match mood {
                Mood::Silent => return who.read_exact(&mut size),
                Mood::Starting => {
                    let why = b"SFATAL\0VFATAL\0C57P03\0Mthe database is starting up\0\0";
                    return say(&mut who, b'E', why);
                }
                Mood::Well | Mood::Deaf => {}
            }
            // Let in, and ready.
            say(&mut who, b'R', &[0; 4])?;
            say(&mut who, b'Z', b"I")?;
            loop {
                let mut tag = [0; 1];
                who.read_exact(&mut tag)?;
                who.read_exact(&mut size)?;
                message(&mut who, size)?;
                if self.mood() == Mood::Well && tag == *b"Q" {
                    self.asked.fetch_add(1, SeqCst);
                    say(&mut who, b'I', &[])?;
                    say(&mut who, b'Z', b"I")?;
                }
            }
        }
    }

    /// The rest of a message whose length, which counts itself, is `size`.
    fn message(from: &mut TcpStream, size: [u8; 4]) -> IoResult<Vec<u8>> {
        let mut rest = vec![0; u32::from_be_bytes(size) as usize - 4];
        from.read_exact(&mut rest)?;
        Ok(rest)
    }

    fn say(to: &mut TcpStream, tag: u8, what: &[u8]) -> IoResult<()> {
        let size = (what.len() as u32 + 4).to_be_bytes();
        to.write_all(&[&[tag], &size[..], what].concat())
    }

    /// `n` calls that need the database at once.
    fn at_once(db: &Database, n: usize) -> Vec<JoinHandle<Result<(), String>>> {
        let ask = |db: Database| async move { db.get().await.map(drop) };
        (0..n).map(|_| kinetio::spawn(ask(db.clone()))).collect()
    }

    /// Longer than anything here takes, and shorter than for good.
    const PATIENCE: Duration = Duration::from_secs(8);

    #[test]
    fn one_call_opens_the_pool_and_the_rest_wait_for_it() {
        let pg = Fake::new(Mood::Well);
        kinetio::block_on(async {
            let db = Database::serving(Some(pg.url("")));
            for one in at_once(&db, 50) {
                assert_eq!(one.await.unwrap(), Ok(()));
            }
            assert_eq!(pg.came(), 1);
            assert_eq!(db.get().await.unwrap().pool().state(), (1, 1));
        });
    }

    #[test]
    fn all_who_waited_hear_why_it_cannot_be_opened() {
        let pg = Fake::new(Mood::Starting);
        kinetio::block_on(async {
            let db = Database::serving(Some(pg.url("")));
            let why = "stormbreaker: driver: FATAL: the database is starting up (SQLSTATE 57P03)";
            for one in at_once(&db, 50) {
                assert_eq!(one.await.unwrap(), Err(why.to_owned()));
            }
            assert_eq!(pg.came(), 1);
            // Whoever comes later tries again.
            pg.is_now(Mood::Well);
            assert!(db.get().await.is_ok());
            assert_eq!(pg.came(), 2);
        });
        let nowhere = Database::new(None);
        let why = kinetio::block_on(nowhere.get()).unwrap_err();
        assert_eq!(why, "no database configured");
    }

    #[test]
    fn an_opening_given_up_is_the_next_ones_to_do() {
        let pg = Fake::new(Mood::Silent);
        kinetio::block_on(async {
            let db = Database::serving(Some(pg.url("")));
            let first = at_once(&db, 1).remove(0);
            while pg.came() == 0 {
                sleep(Duration::from_millis(1)).await;
            }
            let rest = at_once(&db, 5);
            // All five are in line by the time it is told to stop.
            sleep(Duration::from_millis(1)).await;
            pg.is_now(Mood::Well);
            first.abort();
            for one in rest {
                let got = timeout(PATIENCE, one).await.expect("left waiting");
                assert_eq!(got.unwrap(), Ok(()));
            }
            assert_eq!(pg.came(), 2);
        });
    }

    #[test]
    fn a_database_gone_silent_is_not_waited_for_for_good() {
        let pg = Fake::new(Mood::Deaf);
        kinetio::block_on(async {
            let db = Database::new(Some(pg.url("&pool_io_timeout=1s")));
            let count = async |db: &Database| {
                let db = db.get().await.unwrap();
                tables::Team::query().count_async(&db).await
            };
            // Long work is given longer, and ends with whoever waits for it.
            let long = db.patient();
            let long = kinetio::spawn(async move { count(&long).await.is_ok() });
            let asked = timeout(PATIENCE, count(&db)).await;
            let why = asked.expect("waited for good").unwrap_err();
            assert!(why.to_string().contains("i/o"), "{why}");
            assert!(!long.is_finished());
            long.abort();
        });
    }

    #[test]
    fn a_ping_wants_an_answer() {
        let pg = Fake::new(Mood::Well);
        kinetio::block_on(async {
            let db = Database::new(Some(pg.url("")));
            assert_eq!(db.ping().await, Ok(()));
            assert_eq!(pg.asked(), 1);
            // Its connection is still in the pool, and as good as dead.
            pg.is_now(Mood::Deaf);
            let asked = timeout(Duration::from_millis(100), db.ping());
            assert!(asked.await.is_err());
            // That one is gone from the pool now.
            pg.is_now(Mood::Well);
            assert_eq!(db.ping().await, Ok(()));
            assert_eq!(pg.came(), 2);
        });
    }

    #[test]
    fn clones_share_a_pool_and_long_work_has_its_own() {
        let db = Database::serving(Some("postgres://db/m".to_owned()));
        assert!(db.is_same(&db.clone()));
        assert!(!db.is_same(&db.patient()));
        assert_eq!(db.patient().url(), db.url());
    }

    #[test]
    fn a_core_has_one_pool_unless_the_audit_log_is_kept_elsewhere() {
        let mut shared = Shared::new(Some("postgres://db/m".to_owned()), "/nonexistent");
        for core in [Core::new(&shared), Core::serving(&shared)] {
            assert!(core.log.is_same(&core.db));
        }
        shared.log_database_url = Some("postgres://logs/m".to_owned());
        for core in [Core::new(&shared), Core::serving(&shared)] {
            assert!(!core.log.is_same(&core.db));
            assert_eq!(core.log.url(), Some("postgres://logs/m"));
        }
    }
}
