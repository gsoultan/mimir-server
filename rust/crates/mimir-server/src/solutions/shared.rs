// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! The other lists that solutions read, each read once and shared by all
//! cores. An app may ask a solution about every order as it comes in, and to
//! read a list of 100,000 rows each time would take all the server has.
//!
//! A list is known by what it is read from ([`Key`]). A file is read again
//! once another is in its place. A query is asked again a minute after it gave
//! its rows ([`FRESH`]), so an answer may be made with the rows of a minute
//! ago. Whoever tries, keeps or runs a solution asks it there and then, for
//! the rows of now, and it ends when they leave.
//!
//! Any other reading of a list is for all who wait for it, and goes on to its
//! end when they leave. As many go on at once as there are CPUs.
//!
//! The lists stay in a [`Room`] of an eighth of the server's memory, with what
//! lookups make of them: those nobody used for the longest make way for others,
//! those nobody used for [`UNUSED`] go by themselves, and all that nobody uses
//! go when memory runs short ([`let_go`]). Whoever wants one there is no room
//! for reads it for itself, into as much memory again that one call has at a
//! time. A run holds its lists for as long as it takes, which may be hours, so
//! it reads them for itself too, as far as they fit there, and leaves the room
//! to the calls.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, LazyLock, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use kinetio::sync::oneshot;
use kinetio::time::{sleep, timeout};
use mimir_os::cpus;
use sha2::{Digest as _, Sha256};

use super::heads::{self, Version};
use super::join::{is_ready, make_ready};
use super::plan::Join;
use super::room::Room;
use super::table::{Making, Table, Unread};
use crate::connections::fetch::{self, Most, Sink};
use crate::connections::own::OwnDatabase;
use crate::connections::source;
use crate::csv;
use crate::files;
use crate::memguard;
use crate::predict::places::Places;

/// How long a call waits for its files to be read, all of them together,
/// before its caller is told to try again. A query has [`source::TIMEOUT`] on
/// top of that.
const PATIENCE: Duration = Duration::from_secs(2 * 60);
/// How long a run waits for each list. Nobody sits and waits for a run, and
/// whatever it waits for comes to an end.
const PATIENCE_OF_A_RUN: Duration = Duration::from_secs(60 * 60);
/// How old the rows of a query may be for an answer.
const FRESH: Duration = Duration::from_secs(60);
/// How long a list stays that nobody asks for.
const UNUSED: Duration = Duration::from_secs(5 * 60);

/// A query on an outside database, or a path of a web API.
pub(super) struct Query {
    /// Where the server keeps its own records, which it is refused.
    pub own: Option<String>,
    pub driver: String,
    /// This holds a secret, so a query is never printed.
    pub dsn: String,
    pub query: String,
}

/// What a list is read from.
#[derive(Clone)]
pub(super) enum ReadFrom {
    /// A CSV file, which is only ever replaced by another.
    File(PathBuf),
    Query(Arc<Query>),
}

/// What a list is known by among the others. A query may be long and holds a
/// secret, so nothing stays of it but a digest.
#[derive(Clone, PartialEq, Eq, Hash)]
enum Key {
    File(PathBuf),
    Query([u8; 32]),
}

impl ReadFrom {
    /// This takes a while for a long query.
    fn key(&self) -> Key {
        let query = match self {
            ReadFrom::File(path) => return Key::File(path.clone()),
            ReadFrom::Query(query) => query,
        };
        let own = query.own.as_deref().unwrap_or_default();
        let mut digest = Sha256::new();
        for part in [own, &query.driver, &query.dsn, &query.query] {
            // With where each ends, so that only the same ones come out the same.
            digest.update(part.len().to_le_bytes());
            digest.update(part);
        }
        Key::Query(digest.finalize().into())
    }

    /// How many bytes go into its key.
    fn size(&self) -> usize {
        match self {
            ReadFrom::File(_) => 0,
            ReadFrom::Query(query) => query.dsn.len() + query.query.len(),
        }
    }
}

/// Why there is no list.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum NotRead {
    List(Unread),
    /// The query gives more than a table may hold.
    TooMuch,
    /// The query failed, for people.
    Failed(String),
    /// Others were reading theirs all the time that a call waits.
    Busy,
}

type Came = Result<Arc<Table>, NotRead>;

/// What came of reading a list.
#[derive(Clone)]
struct Read {
    /// Which file it was; none for a query.
    file: Option<Version>,
    began: Instant,
    ended: Instant,
    came: Came,
}

impl Read {
    /// Whether it would come out the same now that `file` is there; for a
    /// query, whether its rows aren't older than may be.
    fn is_still(&self, file: Option<Version>, old: Duration) -> bool {
        self.file == file && (file.is_some() || self.ended.elapsed() < old)
    }

    /// What is wrong with the list, when that is known for good: `most` bytes
    /// is all it may take.
    fn is_wrong(&self, most: usize) -> bool {
        match &self.came {
            Err(NotRead::List(Unread::TooLarge(bytes))) => *bytes > most,
            Err(NotRead::List(why)) => *why != Unread::Gone,
            _ => false,
        }
    }
}

/// Who wants lists.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum By {
    /// An app that wants answers, or a plan that is ranked.
    #[default]
    Answer,
    /// Someone who tries a solution or keeps it.
    Check,
    Run,
}

/// A call or a run, as to the lists it wants.
#[derive(Debug, Default)]
pub(super) struct Call {
    by: By,
    /// Whether all it wants of them is their columns.
    pub columns: bool,
    /// Whether it gave up waiting for others.
    pub busy: bool,
    /// How long it waited for files.
    waited: Duration,
    /// The room it has for those that don't fit among the shared ones. It
    /// keeps it, and with it the turn, for the next that doesn't fit.
    own: Option<Room>,
}

impl Call {
    /// Of someone who tries a solution or keeps it.
    pub fn check() -> Call {
        Call {
            by: By::Check,
            ..Call::default()
        }
    }

    /// Of a run. One goes at a time and may take hours, so it takes neither
    /// the turn from the calls nor, unless it has to, the room they share.
    pub fn run() -> Call {
        Call {
            by: By::Run,
            own: Some(Room::own(most_beside())),
            ..Call::default()
        }
    }

    pub fn is_run(&self) -> bool {
        self.by == By::Run
    }

    pub fn is_check(&self) -> bool {
        self.by == By::Check
    }

    /// Of someone who only wants to know which columns lists have.
    pub fn columns() -> Call {
        Call {
            columns: true,
            ..Call::default()
        }
    }
}

/// What a call wants of one list.
#[derive(Clone)]
struct Asked {
    from: ReadFrom,
    key: Key,
    at: Instant,
    /// The file that was there then; none for a query.
    file: Option<Version>,
    /// How old the rows of a query may be.
    old: Duration,
    /// The lookups that it is made ready for.
    joins: Arc<[Join]>,
}

impl Asked {
    /// Whether what came of a reading for others is what this call wants.
    fn takes(&self, read: &Read) -> bool {
        let new = read.began >= self.at || read.is_still(self.file, self.old);
        new && match &read.came {
            Ok(table) => is_ready(table, &self.joins),
            // What they look up in it took too much, not the list.
            Err(why) => *why != NotRead::List(Unread::TooLarge(0)),
        }
    }

    /// Whether only the rows that a query gives from now on will do.
    fn is_for_now(&self) -> bool {
        self.file.is_none() && self.old.is_zero()
    }
}

/// How much memory lists may take, and how long they stay.
#[derive(Clone, Copy, Debug)]
struct Limits {
    /// For all that are shared.
    room: usize,
    /// For those of one call that don't fit there. The longest list that
    /// people may send takes 64 MB as a file, and about half this.
    beside: usize,
    patience: Duration,
    fresh: Duration,
    unused: Duration,
}

impl Limits {
    /// Those of a server with so many bytes of memory, 0 when nobody knows.
    fn of(memory: i64) -> Limits {
        let memory = usize::try_from(memory).ok().filter(|bytes| *bytes > 0);
        let part = memory.unwrap_or(2 << 30) / 8;
        Limits {
            room: part.clamp(64 << 20, 1 << 30),
            beside: part.max(256 << 20),
            patience: PATIENCE,
            fresh: FRESH,
            unused: UNUSED,
        }
    }
}

struct Kept {
    read: Read,
    used: Instant,
}

impl Kept {
    /// How many bytes go with it, when nobody uses it.
    fn unused_bytes(&self) -> Option<usize> {
        let table = self.read.came.as_ref().ok()?;
        (Arc::strong_count(table) == 1).then(|| table.bytes())
    }

    fn is_used(&self) -> bool {
        self.read.came.is_ok() && self.unused_bytes().is_none()
    }
}

#[derive(Default)]
struct Lists {
    /// What came of reading each last.
    kept: HashMap<Key, Kept>,
    /// Who waits for those being read.
    going: HashMap<Key, Vec<oneshot::Sender<Read>>>,
}

pub(super) struct All {
    lists: Mutex<Lists>,
    limits: Limits,
    room: Room,
    /// Whose turn it is to read a list, and whose to have room for one beside
    /// the shared ones.
    reading: Places,
    beside: Places,
}

impl All {
    fn lock(&self) -> MutexGuard<'_, Lists> {
        // Every change under the lock is complete in itself.
        self.lists.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Frees lists nobody uses, those not used for the longest first, until
    /// they come to `bytes`, and says how many they took. Not on a core.
    pub fn make_way(&self, bytes: usize) -> usize {
        let free = |table: Table| {
            let took = table.bytes();
            table.free();
            took
        };
        self.take_out(bytes).into_iter().map(free).sum()
    }

    fn take_out(&self, bytes: usize) -> Vec<Table> {
        let mut lists = self.lock();
        let unused = |kept: &Kept| Some((kept.used, kept.unused_bytes()?));
        let mut all: Vec<_> = lists.kept.values().filter_map(unused).collect();
        all.sort_unstable();
        let (mut sum, mut last) = (0, None);
        for (used, took) in all {
            if sum >= bytes {
                break;
            }
            sum += took;
            last = Some(used);
        }
        let goes = |kept: &Kept| Some(kept.used) <= last && kept.unused_bytes().is_some();
        let gone = lists.kept.extract_if(|_, kept| goes(kept));
        gone.filter_map(|(_, kept)| Arc::into_inner(kept.read.came.ok()?))
            .collect()
    }
}

/// The lists. See the top of this file.
#[derive(Clone)]
pub(super) struct Shared(Arc<All>);

pub(super) static SHARED: LazyLock<Shared> =
    LazyLock::new(|| Shared::new(Limits::of(memguard::budget())));

/// Lets go of the lists nobody uses, as memory runs short: they are read again
/// when they are asked for. Says how many bytes they took. Not on a core.
pub fn let_go() -> usize {
    SHARED.0.make_way(usize::MAX)
}

/// How many bytes [`let_go`] would free now.
pub fn unused() -> usize {
    let lists = SHARED.0.lock();
    lists.kept.values().filter_map(Kept::unused_bytes).sum()
}

/// The most memory one call may have for lists beside what is shared.
pub(super) fn most_beside() -> usize {
    SHARED.0.limits.beside
}

impl Shared {
    fn new(limits: Limits) -> Shared {
        Shared(Arc::new_cyclic(|all| All {
            lists: Mutex::default(),
            limits,
            room: Room::of(limits.room, all.clone()),
            reading: Places::new(cpus::count()),
            beside: Places::new(1),
        }))
    }

    /// Does `work`, which reads a list, on another thread once it is its turn.
    /// It keeps the turn to its end, even when its caller has left.
    pub async fn aside<T: Send + 'static>(&self, work: impl FnOnce() -> T + Send + 'static) -> T {
        let turn = self.0.reading.take().await;
        files::aside(move || {
            let _turn = turn;
            work()
        })
        .await
    }

    /// The list read from `from`, made ready for `joins`, all of them lookups
    /// in it.
    pub async fn get(&self, from: &ReadFrom, joins: Vec<Join>, call: &mut Call) -> Came {
        let (limits, at) = (&self.0.limits, Instant::now());
        let mut wait = match call.by {
            By::Run => PATIENCE_OF_A_RUN,
            By::Answer | By::Check => limits.patience.saturating_sub(call.waited),
        };
        let query = matches!(from, ReadFrom::Query(_));
        if query {
            wait += source::TIMEOUT;
        }
        let of = from.clone();
        let asked = Asked {
            from: from.clone(),
            key: files::work(from.size(), move || of.key()).await,
            at,
            file: None,
            old: match call.by {
                By::Answer => limits.fresh,
                By::Check | By::Run => Duration::ZERO,
            },
            joins: joins.into(),
        };
        let run = call.is_run();
        let came = timeout(wait, self.wait_for(asked, &mut call.own, run)).await;
        if !query {
            call.waited += at.elapsed();
        }
        came.unwrap_or_else(|_| {
            call.busy = true;
            Err(NotRead::Busy)
        })
    }

    async fn wait_for(&self, mut asked: Asked, own: &mut Option<Room>, run: bool) -> Came {
        if let ReadFrom::File(path) = &asked.from {
            let file = Version::of(path).await;
            asked.file = Some(file.ok_or(NotRead::List(Unread::Gone))?);
        }
        if run {
            match self.beside(&asked, own).await {
                Err(NotRead::List(Unread::TooLarge(_))) => {}
                came => return came,
            }
        }
        let came = match asked.is_for_now() {
            true => self.read(&asked).await.came,
            false => self.with_others(&asked).await,
        };
        match came {
            Err(NotRead::List(Unread::TooLarge(bytes)))
                if !run && bytes <= self.0.limits.beside =>
            {
                self.beside(&asked, own).await
            }
            came => came,
        }
    }

    async fn with_others(&self, asked: &Asked) -> Came {
        loop {
            let last = self.last(&asked.key);
            if let Some(read) = last.filter(|read| asked.takes(read)) {
                return read.came;
            }
            let (reading, mine) = self.join(asked);
            // Without a word from it, whoever read it is gone, as a core that
            // ended.
            let Ok(read) = reading.await else { continue };
            if mine || asked.takes(&read) {
                return read.came;
            }
        }
    }

    fn last(&self, key: &Key) -> Option<Read> {
        let mut lists = self.0.lock();
        let kept = lists.kept.get_mut(key)?;
        kept.used = Instant::now();
        Some(kept.read.clone())
    }

    /// Waits for the list that is being read, or has it read when it isn't,
    /// which is then this call's own reading.
    fn join(&self, asked: &Asked) -> (oneshot::Receiver<Read>, bool) {
        let (tx, rx) = oneshot::channel();
        let mut lists = self.0.lock();
        if let Some(waiting) = lists.going.get_mut(&asked.key) {
            waiting.retain(|one| !one.is_closed());
            waiting.push(tx);
            return (rx, false);
        }
        lists.going.insert(asked.key.clone(), vec![tx]);
        drop(lists);
        let reading = Reading {
            all: self.clone(),
            asked: asked.clone(),
            told: false,
        };
        drop(kinetio::spawn(reading.go()));
        (rx, true)
    }

    /// Reads a list to be shared, or makes ready what there is of it.
    async fn read(&self, asked: &Asked) -> Read {
        let room = &self.0.room;
        // Another call may have had it read just before this one.
        let last = self.last(&asked.key);
        if let Some(last) = last.filter(|read| read.is_still(asked.file, asked.old)) {
            let Ok(table) = &last.came else { return last };
            let (table, joins, room) = (table.clone(), asked.joins.clone(), room.clone());
            let make = move || make_ready(&table, &joins, &room).map(|()| table);
            let made = self.aside(make).await;
            // It stays as it is for those who look up less in it.
            let too_large = |_| NotRead::List(Unread::TooLarge(0));
            let came = made.map_err(too_large);
            return Read { came, ..last };
        }
        let read = self.read_into(room, asked).await;
        if read.came.is_ok() || read.is_wrong(room.most()) {
            self.keep(&asked.key, &read);
        }
        read
    }

    /// Reads a list for one call alone, that has room for it once it is its
    /// turn.
    async fn beside(&self, asked: &Asked, own: &mut Option<Room>) -> Came {
        let most = self.0.limits.beside;
        let room = match own {
            Some(room) => room.clone(),
            None => {
                let turn = self.0.beside.take().await;
                own.insert(Room::in_turn(most, turn)).clone()
            }
        };
        let read = self.read_into(&room, asked).await;
        if read.is_wrong(most) {
            self.keep(&asked.key, &read);
        }
        read.came
    }

    async fn read_into(&self, room: &Room, asked: &Asked) -> Read {
        let began = Instant::now();
        let (room, joins, file) = (room.clone(), asked.joins.clone(), asked.file);
        let came = match &asked.from {
            ReadFrom::File(path) => {
                let path = path.clone();
                let read = self.aside(move || {
                    let table = Table::open(&path, &room)?;
                    if let Some(file) = file {
                        heads::remember(&path, file, &table);
                    }
                    ready(table, &joins, &room)
                });
                read.await.map_err(NotRead::List)
            }
            ReadFrom::Query(query) => self.ask(query, room, joins).await,
        };
        Read {
            file,
            began,
            ended: Instant::now(),
            came,
        }
    }

    async fn ask(&self, query: &Query, room: Room, joins: Arc<[Join]>) -> Came {
        let own = query.own.as_deref().and_then(OwnDatabase::new);
        let (driver, dsn) = (&query.driver, &query.dsn);
        let mut rows = Coming::new(room.clone());
        let (query, wait) = (&query.query, source::TIMEOUT);
        fetch::each(driver, dsn, own.as_ref(), query, 2, wait, &mut rows)
            .await
            .map_err(|why| NotRead::Failed(why.of_query()))?;
        if rows.too_much() {
            return Err(NotRead::TooMuch);
        }
        let table = rows.table.unwrap_or(Err(Unread::NoHeader));
        let made = self.aside(move || ready(table?.done()?, &joins, &room));
        made.await.map_err(NotRead::List)
    }

    /// Keeps what came of a reading until nobody uses it any more, unless one
    /// that began after it is there already.
    fn keep(&self, key: &Key, read: &Read) {
        let kept = Kept {
            read: read.clone(),
            used: Instant::now(),
        };
        let mut lists = self.0.lock();
        let there = lists.kept.get(key);
        if there.is_some_and(|there| there.read.began > read.began) {
            return;
        }
        let before = lists.kept.insert(key.clone(), kept);
        drop(lists);
        drop(before);
        let (all, key, began) = (self.clone(), key.clone(), read.began);
        drop(kinetio::spawn(async move {
            while let Some(left) = all.stays(&key, began) {
                sleep(left).await;
            }
        }));
    }

    /// How long what was read at `began` stays from now on; none when it went,
    /// or goes now, or was read again since.
    fn stays(&self, key: &Key, began: Instant) -> Option<Duration> {
        let limits = &self.0.limits;
        let mut lists = self.0.lock();
        let kept = lists.kept.get(key)?;
        if kept.read.began != began {
            return None;
        }
        let left = match key {
            // Its rows are too old for anyone then.
            Key::Query(_) => limits.fresh.checked_sub(kept.read.ended.elapsed()),
            Key::File(_) if kept.is_used() => Some(limits.unused),
            Key::File(_) => limits.unused.checked_sub(kept.used.elapsed()),
        };
        if left.is_none() {
            let gone = lists.kept.remove(key);
            drop(lists);
            drop(gone);
        }
        left
    }
}

/// A list that was just read, made ready for `joins`. That these take too much
/// says nothing of the list: others may look up less in it.
fn ready(table: Table, joins: &[Join], room: &Room) -> Result<Arc<Table>, Unread> {
    match make_ready(&table, joins, room) {
        Ok(()) => Ok(Arc::new(table)),
        Err(_) => {
            table.free();
            Err(Unread::TooLarge(0))
        }
    }
}

/// A list being read. Whoever waits for it hears what came of it, or looks
/// again when it is given up.
struct Reading {
    all: Shared,
    asked: Asked,
    told: bool,
}

impl Reading {
    async fn go(mut self) {
        let read = self.all.read(&self.asked).await;
        let waiting = self.all.0.lock().going.remove(&self.asked.key);
        self.told = true;
        for one in waiting.into_iter().flatten() {
            let _ = one.send(read.clone());
        }
    }
}

impl Drop for Reading {
    fn drop(&mut self) {
        if !self.told {
            // Dropped, the senders wake whoever waits on them.
            let waiting = self.all.0.lock().going.remove(&self.asked.key);
            drop(waiting);
        }
    }
}

/// The rows of a query, made into a table as they come. They go through CSV a
/// batch at a time, so that a cell reads as it would from a file, and no more
/// is held than a batch and the table.
struct Coming {
    room: Room,
    /// None before the columns came.
    table: Option<Result<Making, Unread>>,
    rows: usize,
    /// How many bytes of CSV they are.
    csv: usize,
}

impl Coming {
    fn new(room: Room) -> Coming {
        Coming {
            room,
            table: None,
            rows: 0,
            csv: 0,
        }
    }

    fn too_much(&self) -> bool {
        self.csv > Most::TABLE.bytes
    }
}

impl Sink for Coming {
    fn begin(&mut self, columns: Vec<String>) {
        let mut csv = String::new();
        csv::write_record(&mut csv, &columns);
        (self.rows, self.csv) = (0, csv.len());
        self.table = Some(Making::begin(csv.as_bytes(), &self.room));
    }

    fn room(&self) -> usize {
        if self.too_much() || matches!(self.table, Some(Err(_))) {
            return 0;
        }
        let left = Most::TABLE.rows.saturating_sub(self.rows);
        left.min(fetch::BATCH_ROWS)
    }

    async fn add(&mut self, rows: Vec<Vec<String>>) {
        self.rows += rows.len();
        let mut table = match self.table.take() {
            Some(Ok(table)) => table,
            none => {
                self.table = none;
                return;
            }
        };
        let added = files::aside(move || {
            let mut csv = String::new();
            for row in &rows {
                csv::write_record(&mut csv, row);
            }
            let added = table.add_csv(csv.as_bytes());
            (added.map(|()| table), csv.len())
        });
        let (table, csv) = added.await;
        self.table = Some(table);
        self.csv += csv;
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
pub(crate) mod tests {
    use std::future::Future;
    use std::io::{BufRead as _, BufReader, ErrorKind, Write as _};
    use std::net::{TcpListener, TcpStream};
    use std::path::Path;
    use std::sync::{mpsc, Barrier};

    use kinetio::future::{join, select, Either};

    use super::*;
    use crate::predict::places::Place;
    use crate::solutions::heads::tests::rewrite;
    use crate::solutions::lookup::tests::Folder;
    use crate::solutions::table::tests::cells;

    /// Long enough to see that something doesn't happen.
    const MOMENT: Duration = Duration::from_millis(30);
    /// Long enough for what does, however busy the machine is.
    const LONG: Duration = Duration::from_secs(20);

    /// How many rows the list at `path` has, read as a call reads it.
    pub(crate) fn count(path: &Path) -> usize {
        let (from, mut call) = (ReadFrom::File(path.to_owned()), Call::default());
        let read = kinetio::block_on(SHARED.get(&from, Vec::new(), &mut call));
        read.unwrap().count()
    }

    /// A list kept as a file.
    struct Listed {
        from: ReadFrom,
        path: PathBuf,
        _folder: Folder,
    }

    impl Listed {
        fn new(csv: &str) -> Listed {
            let folder = Folder::new();
            let path = Path::new(folder.data()).join("list.csv");
            std::fs::write(&path, csv).unwrap();
            Listed {
                from: ReadFrom::File(path.clone()),
                path,
                _folder: folder,
            }
        }

        /// Puts another file in its place, as when someone uploads one.
        fn replace(&self, csv: &str) {
            let other = self.path.with_extension("new");
            std::fs::write(&other, csv).unwrap();
            std::fs::rename(other, &self.path).unwrap();
        }
    }

    impl Shared {
        async fn read_for(&self, from: &ReadFrom, mut call: Call) -> Came {
            let read = self.get(from, Vec::new(), &mut call);
            timeout(LONG, read).await.unwrap()
        }

        async fn answer(&self, from: &ReadFrom) -> Came {
            self.read_for(from, Call::default()).await
        }

        fn has(&self, from: &ReadFrom) -> bool {
            self.0.lock().kept.contains_key(&from.key())
        }

        /// How many wait for a list that is being read.
        fn waiting(&self, from: &ReadFrom) -> usize {
            self.0.lock().going.get(&from.key()).map_or(0, Vec::len)
        }

        /// Every turn to read, so that nobody else has one.
        async fn all_turns(&self) -> Place {
            self.0.reading.take_many(usize::MAX).await
        }
    }

    async fn until(there: impl Fn() -> bool) {
        let wait = async {
            while !there() {
                sleep(Duration::from_millis(1)).await;
            }
        };
        timeout(LONG, wait).await.unwrap();
    }

    /// A lookup by `column` that brings the name.
    fn by(column: &str) -> Join {
        Join {
            column: column.to_owned(),
            bring: vec!["name".to_owned()],
            ..Join::default()
        }
    }

    #[test]
    fn a_list_is_read_once_and_indexed_once_for_all_cores() {
        let list = Listed::new("shop,name\nA1,North\nb2,South\n");
        let shared = Shared::new(Limits::of(0));
        let ask = |joins: &[Join]| {
            let mut call = Call::default();
            kinetio::block_on(shared.get(&list.from, joins.to_vec(), &mut call)).unwrap()
        };
        let start = Barrier::new(8);
        let read: Vec<_> = std::thread::scope(|cores| {
            let core = || {
                start.wait();
                ask(&[by("shop")])
            };
            let asked: Vec<_> = (0..8).map(|_| cores.spawn(core)).collect();
            asked.into_iter().map(|one| one.join().unwrap()).collect()
        });
        let table = &read[0];
        assert!(read.iter().all(|other| Arc::ptr_eq(other, table)));
        assert_eq!(cells(table), [["A1", "North"], ["b2", "South"]]);
        assert!(is_ready(table, &[by("shop")]) && !is_ready(table, &[by("name")]));

        // For whoever looks something else up only that is made.
        rewrite(&list.path, "shop,name\nA1,NORTH\nb2,SOUTH\n");
        let bytes = table.bytes();
        assert!(Arc::ptr_eq(&ask(&[by("shop")]), table) && table.bytes() == bytes);
        let both = [by("shop"), by("name")];
        assert!(Arc::ptr_eq(&ask(&both), table) && table.bytes() > bytes);
        assert!(is_ready(table, &both));

        // Another file in its place is another list.
        list.replace("shop,name\nA1,East\n");
        let other = ask(&both);
        assert_eq!(cells(&other), [["A1", "East"]]);
        assert!(is_ready(&other, &both));
    }

    #[test]
    fn a_list_is_read_to_its_end_when_its_caller_leaves() {
        kinetio::block_on(async {
            let list = Listed::new("a,b\n1,2\n");
            let shared = Shared::new(Limits::of(0));
            let turns = shared.all_turns().await;
            let left = timeout(MOMENT, shared.answer(&list.from)).await;
            assert!(left.is_err() && shared.waiting(&list.from) == 1);
            drop(turns);
            until(|| shared.has(&list.from) && shared.waiting(&list.from) == 0).await;
            rewrite(&list.path, "a,b\n3,4\n");
            let table = shared.answer(&list.from).await.unwrap();
            assert_eq!(cells(&table), [["1", "2"]]);
        });
    }

    #[test]
    fn a_reading_keeps_its_turn_when_its_caller_leaves() {
        kinetio::block_on(async {
            let shared = Shared::new(Limits::of(0));
            let turns = &shared.0.reading;
            let _others = turns.take_many(cpus::count() - 1).await;
            let (begin, began) = mpsc::channel();
            let (end, ended) = mpsc::channel::<()>();
            let reading = shared.aside(move || {
                begin.send(()).unwrap();
                ended.recv()
            });
            assert!(timeout(MOMENT, reading).await.is_err());
            began.recv_timeout(LONG).unwrap();
            assert!(timeout(MOMENT, turns.take()).await.is_err());
            drop(end);
            timeout(LONG, turns.take()).await.unwrap();
        });
    }

    #[test]
    fn a_reading_that_ends_with_its_core_is_begun_again() {
        let list = Listed::new("a,b\n1,2\n");
        let shared = Shared::new(Limits::of(0));
        let turns = kinetio::block_on(shared.all_turns());
        let (all, from) = (&shared, &list.from);
        let waiting = |n: usize| until(move || all.waiting(from) == n);
        std::thread::scope(|cores| {
            let first = cores.spawn(|| {
                kinetio::block_on(async {
                    let (shared, from) = (shared.clone(), list.from.clone());
                    drop(kinetio::spawn(async move { shared.answer(&from).await }));
                    waiting(2).await;
                });
            });
            let other = cores.spawn(|| {
                kinetio::block_on(async {
                    waiting(1).await;
                    shared.answer(&list.from).await
                })
            });
            first.join().unwrap();
            drop(turns);
            let table = other.join().unwrap().unwrap();
            assert_eq!(cells(&table), [["1", "2"]]);
        });
    }

    #[test]
    fn a_call_waits_so_long_for_files_and_a_run_longer() {
        kinetio::block_on(async {
            let list = Listed::new("a,b\n1,2\n");
            let shared = Shared::new(Limits {
                patience: MOMENT,
                ..Limits::of(0)
            });
            let turns = shared.all_turns().await;
            let mut call = Call::default();
            let read = shared.get(&list.from, Vec::new(), &mut call).await;
            assert_eq!(read.err(), Some(NotRead::Busy));
            // It has less time for the next one.
            assert!(call.busy && call.waited >= MOMENT);

            let mut run = Call::run();
            let read = shared.get(&list.from, Vec::new(), &mut run);
            let give = async {
                sleep(2 * MOMENT).await;
                drop(turns);
            };
            let (read, ()) = join(read, give).await;
            assert!(read.is_ok() && !run.busy);
        });
    }

    #[test]
    fn a_list_too_large_to_be_shared_is_read_for_one_call_at_a_time() {
        kinetio::block_on(async {
            // A thousand rows take 14 KB.
            let csv = |rows: usize| "shop,name\n".to_owned() + &"A,B\n".repeat(rows);
            let (list, other) = (Listed::new(&csv(1000)), Listed::new(&csv(1000)));
            let (room, beside) = (8 << 10, 64 << 10);
            let shared = Shared::new(Limits {
                room,
                beside,
                ..Limits::of(0)
            });
            let mut call = Call::default();
            for list in [&list, &other] {
                let read = shared.get(&list.from, vec![by("shop")], &mut call);
                let table = timeout(LONG, read).await.unwrap().unwrap();
                assert!(table.count() == 1000 && is_ready(&table, &[by("shop")]));
                // Whoever wants it next doesn't look for room among the others.
                assert!(shared.last(&list.from.key()).unwrap().is_wrong(room));
            }
            // The turn is that call's until it ends.
            let turn = shared.0.beside.take();
            assert!(timeout(MOMENT, turn).await.is_err());
            let next = shared.answer(&list.from);
            assert!(timeout(MOMENT, next).await.is_err());
            // A run may take hours, so it has room without one.
            shared.read_for(&list.from, Call::run()).await.unwrap();
            drop(call);
            assert_eq!(shared.answer(&list.from).await.unwrap().count(), 1000);

            // One that is too large for a call too isn't read again to say so.
            list.replace(&csv(10_000));
            let too_large = |read: Came| match read {
                Err(NotRead::List(Unread::TooLarge(bytes))) => bytes > beside,
                _ => false,
            };
            assert!(too_large(shared.answer(&list.from).await));
            let fits = format!("shop,name\nA,{}\n", "B".repeat(4 * 10_000 - 3));
            rewrite(&list.path, &fits);
            assert!(too_large(shared.answer(&list.from).await));
            list.replace(&fits);
            assert_eq!(shared.answer(&list.from).await.unwrap().count(), 1);
        });
    }

    #[test]
    fn a_list_stays_for_others_when_too_much_is_looked_up_in_it() {
        kinetio::block_on(async {
            let row = |i: usize| format!("A{i},B{i},C{i},{i}\n");
            let rows: String = (0..1000).map(row).collect();
            let list = Listed::new(&format!("a,b,c,name\n{rows}"));
            let all = [by("a"), by("b"), by("c")];
            let ask = async |shared: &Shared, joins: &[Join]| {
                let mut call = Call::default();
                let read = shared.get(&list.from, joins.to_vec(), &mut call);
                timeout(LONG, read).await.unwrap()
            };
            let takes = ask(&Shared::new(Limits::of(0)), &all).await.unwrap();
            let shared = Shared::new(Limits {
                room: takes.bytes() - 1,
                beside: takes.bytes() - 1,
                ..Limits::of(0)
            });
            let table = ask(&shared, &all[..1]).await.unwrap();
            let too_large = |read: Came| match read {
                Err(NotRead::List(why)) => matches!(why, Unread::TooLarge(_)),
                _ => false,
            };
            assert!(too_large(ask(&shared, &all).await));
            assert!(Arc::ptr_eq(&ask(&shared, &all[..1]).await.unwrap(), &table));
            // Neither is it held against one that is read anew.
            list.replace(&format!("a,b,c,name\n{rows}"));
            assert!(too_large(ask(&shared, &all).await));
            assert_eq!(ask(&shared, &all[..1]).await.unwrap().count(), 1000);
        });
    }

    #[test]
    fn a_run_leaves_the_room_to_the_calls() {
        kinetio::block_on(async {
            // A thousand rows take 14 KB, so there is room for one such list.
            let csv = "shop,name\n".to_owned() + &"A,B\n".repeat(1000);
            let lists = [(); 3].map(|()| Listed::new(&csv));
            let shared = Shared::new(Limits {
                room: 20 << 10,
                ..Limits::of(0)
            });
            let has = || lists.each_ref().map(|list| shared.has(&list.from));
            let own = |bytes: usize| Call {
                own: Some(Room::own(bytes)),
                ..Call::run()
            };
            let mut run = own(20 << 10);
            let held = shared.get(&lists[0].from, Vec::new(), &mut run);
            let held = held.await.unwrap();
            assert_eq!(has(), [false; 3]);
            let mut call = Call::default();
            let read = shared.get(&lists[1].from, Vec::new(), &mut call);
            assert_eq!(read.await.unwrap().count(), 1000);
            assert!(has() == [false, true, false] && call.own.is_none());

            // What doesn't fit beside the others it holds goes there.
            let more = shared.get(&lists[2].from, Vec::new(), &mut run);
            assert_eq!(more.await.unwrap().count(), held.count());
            assert_eq!(has(), [false, false, true]);
        });
    }

    #[test]
    fn lists_make_way_when_nobody_uses_them() {
        kinetio::block_on(async {
            // Each takes 1.2 MB, so there is room for three.
            let csv = "a\n".to_owned() + &"1\n".repeat(130_000);
            let lists = [(); 6].map(|()| Listed::new(&csv));
            let room = 4 << 20;
            let shared = Shared::new(Limits {
                room,
                ..Limits::of(0)
            });
            let read = |i: usize| shared.answer(&lists[i].from);
            let kept = || {
                let kept = (0..lists.len()).filter(|i| shared.has(&lists[*i].from));
                kept.collect::<Vec<_>>()
            };
            for i in [0, 1, 2, 0, 3] {
                assert_eq!(read(i).await.unwrap().count(), 130_000);
            }
            assert_eq!(kept(), [0, 2, 3], "not the one asked for longest ago");
            let mut used = vec![read(0).await.unwrap(), read(2).await.unwrap()];
            used.push(read(4).await.unwrap());
            assert_eq!(kept(), [0, 2, 4], "one that is used");
            // Without room among them one is read all the same.
            assert_eq!(read(5).await.unwrap().count(), 130_000);
            assert_eq!(kept(), [0, 2, 4]);

            // As when memory runs short.
            used.truncate(1);
            assert!(shared.0.make_way(usize::MAX) > 2 * 9 * 130_000);
            assert_eq!(kept(), [0]);
            used.clear();
            shared.0.make_way(usize::MAX);
            assert!(kept().is_empty() && shared.0.room.space().fits(room));
        });
    }

    #[test]
    fn a_list_goes_by_itself_once_nobody_uses_it() {
        kinetio::block_on(async {
            let (used, other) = (Listed::new("a,b\n1,2\n"), Listed::new("a,b\n3,4\n"));
            let shared = Shared::new(Limits {
                unused: MOMENT,
                ..Limits::of(0)
            });
            let table = shared.answer(&used.from).await.unwrap();
            shared.answer(&other.from).await.unwrap();
            until(|| !shared.has(&other.from)).await;
            sleep(2 * MOMENT).await;
            assert!(shared.has(&used.from));
            drop(table);
            until(|| !shared.has(&used.from)).await;
        });
    }

    #[test]
    fn what_is_wrong_with_a_list_is_found_out_once() {
        kinetio::block_on(async {
            // More columns than there may be, in as many letters as a list.
            let list = Listed::new(&(",".repeat(20_001) + "\n"));
            let shared = Shared::new(Limits::of(0));
            let why = |read: Came| read.err();
            let no_header = Some(NotRead::List(Unread::NoHeader));
            assert_eq!(why(shared.answer(&list.from).await), no_header);
            rewrite(&list.path, &"a\n".repeat(10_001));
            assert_eq!(why(shared.answer(&list.from).await), no_header);
            // That a file isn't there is seen each time.
            std::fs::remove_file(&list.path).unwrap();
            let gone = Some(NotRead::List(Unread::Gone));
            assert_eq!(why(shared.answer(&list.from).await), gone);
            std::fs::write(&list.path, "a\n1\n").unwrap();
            assert_eq!(shared.answer(&list.from).await.unwrap().count(), 1);
        });
    }

    fn query(own: Option<&str>, [driver, dsn, query]: [&str; 3]) -> ReadFrom {
        ReadFrom::Query(Arc::new(Query {
            own: own.map(str::to_owned),
            driver: driver.to_owned(),
            dsn: dsn.to_owned(),
            query: query.to_owned(),
        }))
    }

    /// A web API with one row, which says how often it was asked. It answers
    /// once it is told to.
    struct Api {
        from: ReadFrom,
        /// Who asked, in order.
        asked: Arc<Mutex<Vec<TcpStream>>>,
    }

    impl Api {
        fn new() -> Api {
            let listener = TcpListener::bind("127.0.0.1:0").unwrap();
            let at = listener.local_addr().unwrap();
            let asked: Arc<Mutex<Vec<TcpStream>>> = Arc::default();
            let all = asked.clone();
            std::thread::spawn(move || {
                for conn in listener.incoming().flatten() {
                    let mut lines = BufReader::new(&conn).lines();
                    while lines.next().is_some_and(|line| !line.unwrap().is_empty()) {}
                    all.lock().unwrap().push(conn);
                }
            });
            let dsn = serde_json::json!({"address": format!("http://{at}/v1"), "auth": "none"});
            Api {
                from: query(None, ["webapi", &dsn.to_string(), "/shops"]),
                asked,
            }
        }

        fn asked(&self) -> usize {
            self.asked.lock().unwrap().len()
        }

        /// Answers the `n`th who asked, from 1.
        fn say(&self, n: usize, status: &str) {
            let row = format!(r#"[{{"asked": {n}, "code": "A1"}}]"#);
            let kind = "content-type: application/json\r\nconnection: close";
            let size = row.len();
            let mut conn = &self.asked.lock().unwrap()[n - 1];
            write!(
                conn,
                "HTTP/1.1 {status}\r\n{kind}\r\ncontent-length: {size}\r\n\r\n{row}"
            )
            .unwrap();
        }

        /// What `read` comes to, which asks once and is told so.
        async fn told(&self, read: impl Future<Output = Came>, status: &str) -> Came {
            let n = self.asked() + 1;
            let say = async {
                until(|| self.asked() == n).await;
                self.say(n, status);
            };
            join(read, say).await.0
        }

        /// Whether the `n`th who asked has hung up.
        fn has_lost(&self, n: usize) -> bool {
            let conn = &self.asked.lock().unwrap()[n - 1];
            conn.set_nonblocking(true).unwrap();
            match conn.peek(&mut [0]) {
                Ok(bytes) => bytes == 0,
                Err(e) => e.kind() != ErrorKind::WouldBlock,
            }
        }
    }

    /// Which time an API was asked for these rows.
    fn time(read: Came) -> String {
        cells(&read.unwrap())[0][0].to_owned()
    }

    #[test]
    fn a_query_is_asked_once_for_the_answers_of_a_minute() {
        kinetio::block_on(async {
            let (api, shared) = (Api::new(), Shared::new(Limits::of(0)));
            let ask = |call: Call| {
                let (shared, from) = (shared.clone(), api.from.clone());
                kinetio::spawn(async move { shared.read_for(&from, call).await })
            };
            let answers = [(); 3].map(|()| ask(Call::default()));
            until(|| api.asked() == 1 && shared.waiting(&api.from) == 3).await;
            // Whoever tries a solution wants the rows of now, and doesn't wait
            // for those of others first.
            let tried = ask(Call::check());
            until(|| api.asked() == 2).await;
            api.say(2, "200 OK");
            assert_eq!(time(tried.await.unwrap()), "2");
            assert_eq!(time(shared.answer(&api.from).await), "2");
            api.say(1, "200 OK");
            for answer in answers {
                assert_eq!(time(answer.await.unwrap()), "1");
            }
            // Rows that were asked for before them don't take their place.
            assert_eq!(time(shared.answer(&api.from).await), "2");
            // A run asks too, for itself alone.
            let run = shared.read_for(&api.from, Call::run());
            assert_eq!(time(api.told(run, "200 OK").await), "3");
            assert_eq!(time(shared.answer(&api.from).await), "2");
            assert_eq!(api.asked(), 3);
        });
    }

    #[test]
    fn a_query_asked_for_now_ends_when_its_caller_leaves() {
        kinetio::block_on(async {
            let (api, shared) = (Api::new(), Shared::new(Limits::of(0)));
            let leave = async |call: Call, n: usize| {
                let read = shared.read_for(&api.from, call);
                let left = select(read, until(|| api.asked() == n)).await;
                assert!(matches!(left, Either::Right(())));
            };
            for (n, call) in [(1, Call::check()), (2, Call::run())] {
                leave(call, n).await;
                until(|| api.has_lost(n)).await;
            }
            // The next one may want what an answer asked for.
            leave(Call::default(), 3).await;
            api.say(3, "200 OK");
            until(|| shared.has(&api.from)).await;
            assert_eq!(time(shared.answer(&api.from).await), "3");
        });
    }

    #[test]
    fn old_rows_of_a_query_go_and_what_failed_isnt_kept() {
        kinetio::block_on(async {
            let api = Api::new();
            let shared = Shared::new(Limits {
                fresh: MOMENT,
                ..Limits::of(0)
            });
            for want in ["1", "2"] {
                let read = api.told(shared.answer(&api.from), "200 OK").await;
                until(|| !shared.has(&api.from)).await;
                assert_eq!(time(read), want);
            }
            let failed = api.told(shared.answer(&api.from), "500 Internal Server Error");
            let why = failed.await.err().unwrap();
            assert!(matches!(why, NotRead::Failed(why) if why.contains("500")));
            let read = api.told(shared.answer(&api.from), "200 OK");
            assert_eq!(time(read.await), "4");
        });
    }

    #[test]
    fn a_query_is_known_by_all_there_is_of_it() {
        let own = Some("postgres://own");
        let queries = [
            query(None, ["mysql", "root@a", "SELECT 1"]),
            query(None, ["mysql", "root@a", "SELECT 2"]),
            query(None, ["mysql", "root@", "aSELECT 1"]),
            query(None, ["postgres", "root@a", "SELECT 1"]),
            query(own, ["mysql", "root@a", "SELECT 1"]),
        ];
        for (i, one) in queries.iter().enumerate() {
            for (j, other) in queries.iter().enumerate() {
                assert_eq!(one.key() == other.key(), i == j, "{i} {j}");
            }
        }
        let same = query(own, ["mysql", "root@a", "SELECT 1"]);
        assert!(same.key() == queries[4].key());
    }

    #[test]
    fn rows_of_a_query_read_as_they_would_from_a_file() {
        let row = |cells: [&str; 2]| cells.map(str::to_owned).to_vec();
        let rows = [
            ["one\r\ntwo", " \"three\" "],
            ["", ""],
            [",", "\\."],
            ["\r", "caf\u{e9}"],
        ];
        let columns = row([" Name", "Note "]);
        let mut csv = String::new();
        csv::write_record(&mut csv, &columns);
        for cells in rows {
            csv::write_record(&mut csv, &row(cells));
        }
        let room = Room::own(usize::MAX);
        let want = Table::read(csv.as_bytes(), &room).unwrap();
        kinetio::block_on(async {
            let mut coming = Coming::new(room);
            // What one gave that stopped half way doesn't count.
            for given in [&rows[..1], &rows] {
                coming.begin(columns.clone());
                for batch in given.chunks(3) {
                    coming
                        .add(batch.iter().map(|cells| row(*cells)).collect())
                        .await;
                }
            }
            assert_eq!(coming.csv, csv.len());
            assert_eq!(coming.room(), fetch::BATCH_ROWS);
            let table = coming.table.unwrap().unwrap().done().unwrap();
            assert_eq!(table.header(), want.header());
            assert_eq!(cells(&table), cells(&want));

            // Nobody goes on asking for what there is no room for.
            let mut coming = Coming::new(Room::own(1 << 11));
            coming.begin(columns);
            assert_eq!(coming.room(), fetch::BATCH_ROWS);
            coming.add(vec![row(["x", "y"]); 1000]).await;
            assert_eq!(coming.room(), 0);
        });
    }
}
