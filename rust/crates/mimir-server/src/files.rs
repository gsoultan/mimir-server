// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! Files and long work, kept from holding up the other calls. A core
//! answers many calls at once on one thread, so nothing on it may wait for
//! a disk or work through a big table: files are read by the kernel while
//! the core goes on, and work on more than [`SMALL`] bytes is done on
//! another thread.

use std::future::Future;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::LazyLock;
use std::time::Duration;

use kakarot::{Code, Error};
use kinetio::time::timeout;
use mimir_os::cpus;
use mimir_runtime::{open_weights, Map};

use crate::auth::internal;
use crate::memguard;
use crate::obs::request_id;
use crate::predict::places::Places;

/// The most bytes worked through on the core itself: a fraction of a
/// millisecond, about what handing the work over and back costs others.
pub const SMALL: usize = 64 << 10;

/// How many megabytes the changes going on may hold, whoever waits for them.
static CHANGING: LazyLock<Places> = LazyLock::new(quarter_of_memory);

/// How long a change waits for those before it to make room.
const PATIENCE: Duration = Duration::from_secs(60);

/// Reads a file whole.
pub async fn read(path: impl AsRef<Path>) -> io::Result<Vec<u8>> {
    kinetio::fs::read(path).await
}

/// At most the first `most` bytes of a file.
pub async fn start(path: impl AsRef<Path>, most: usize) -> io::Result<Vec<u8>> {
    let file = kinetio::fs::File::open(path).await?;
    let mut out = Vec::new();
    while out.len() < most {
        let pos = u64::try_from(out.len()).unwrap_or(u64::MAX);
        let (n, piece) = file
            .read_at(Vec::with_capacity(most - out.len()), pos)
            .await;
        if n? == 0 {
            break;
        }
        out.extend_from_slice(&piece);
    }
    Ok(out)
}

/// A file of examples: a large one is mapped, so that it takes no memory of
/// its own, and a small one read. It is never written to again, as
/// [`open_weights`] asks: new examples are another file, which takes its
/// place.
pub async fn examples(path: impl AsRef<Path>) -> io::Result<Map> {
    let path = path.as_ref().to_owned();
    aside(move || {
        // Says that there is none in the words of the system.
        std::fs::metadata(&path)?;
        open_weights(&path).map_err(io::Error::other)
    })
    .await
}

/// The CSV of a table, read.
pub async fn table(data: &str, id: &str) -> io::Result<Vec<u8>> {
    read(of_dataset(data, id, "csv")).await
}

/// The ZIP of photos or sounds, as [`examples`] gives it.
pub async fn archive(data: &str, id: &str) -> io::Result<Map> {
    examples(of_dataset(data, id, "zip")).await
}

fn of_dataset(data: &str, id: &str, ext: &str) -> PathBuf {
    Path::new(data).join("datasets").join(format!("{id}.{ext}"))
}

/// Does `work` on `size` bytes, aside when that would hold up the core.
pub async fn work<T: Send + 'static>(size: usize, work: impl FnOnce() -> T + Send + 'static) -> T {
    if size <= SMALL {
        work()
    } else {
        aside(work).await
    }
}

/// Does `work` on another thread, such as writing a file to the disk for
/// good.
pub async fn aside<T: Send + 'static>(work: impl FnOnce() -> T + Send + 'static) -> T {
    cpus::aside(work).await
}

/// Frees `what` on another thread. A million small pieces take tens of
/// milliseconds, so a core that lets go of a whole table or index shouldn't do
/// it by itself.
pub fn let_go<T: Send + 'static>(what: T) {
    drop(cpus::aside(move || drop(what)));
}

/// `b` and a copy of it.
pub async fn twice(b: Vec<u8>) -> (Vec<u8>, Vec<u8>) {
    work(b.len(), move || (b.clone(), b)).await
}

/// Deletes files, and folders with all they hold, on another thread: the
/// disk takes its time over a big one. One that is gone already is fine.
pub async fn remove(all: impl IntoIterator<Item = PathBuf>) -> io::Result<()> {
    let all: Vec<PathBuf> = all.into_iter().collect();
    aside(move || all.iter().try_for_each(|path| remove_one(path))).await
}

/// Does a change to its end even when the caller leaves part way, so that a
/// file and its row come and go together. `bytes` is what it holds in memory.
///
/// A caller who left counts nowhere else any more, so what they may leave
/// behind is bounded here: a change begins only once its bytes, a megabyte at
/// least, have room in the quarter of the server's memory there is for all of
/// them. One that waits for room has changed nothing yet and goes with its
/// caller, and after [`PATIENCE`] it is refused.
///
/// A change never waits for another one from within: those before it may have
/// all the room. Nor does anybody wait here with a transaction open.
pub async fn to_its_end<T, E>(
    bytes: usize,
    change: impl Future<Output = Result<T, E>> + 'static,
) -> Result<T, E>
where
    T: 'static,
    E: From<Error> + 'static,
{
    with_room((&CHANGING, PATIENCE), bytes, change).await
}

async fn with_room<T, E>(
    (places, patience): (&Places, Duration),
    bytes: usize,
    change: impl Future<Output = Result<T, E>> + 'static,
) -> Result<T, E>
where
    T: 'static,
    E: From<Error> + 'static,
{
    let room = places.take_many(bytes.div_ceil(1 << 20).max(1));
    let room = timeout(patience, room).await.map_err(|_| busy())?;
    let change = async move {
        let done = change.await;
        drop(room);
        done
    };
    // What it logs and asks the database still belongs to this call.
    let change = mimir_trace::carrying(mimir_trace::current(), change);
    let going = match request_id::current() {
        Some(id) => kinetio::spawn(request_id::carrying(id, change)),
        None => kinetio::spawn(change),
    };
    match going.await {
        Ok(done) => done,
        Err(e) => Err(internal("finish a change", e).into()),
    }
}

fn busy() -> Error {
    Error::new(
        Code::UNAVAILABLE,
        "The server is busy saving other files. Try again in a minute.",
    )
}

/// A place for each megabyte of a quarter of the server's memory.
pub(crate) fn quarter_of_memory() -> Places {
    let mb = usize::try_from(memguard::budget() >> 20).unwrap_or(0);
    Places::new(match mb {
        0 => usize::MAX >> 1,
        mb => (mb / 4).max(1),
    })
}

fn remove_one(path: &Path) -> io::Result<()> {
    let done = std::fs::symlink_metadata(path).and_then(|m| {
        if m.is_dir() {
            std::fs::remove_dir_all(path)
        } else {
            std::fs::remove_file(path)
        }
    });
    done.or_else(|e| match e.kind() {
        io::ErrorKind::NotFound => Ok(()),
        _ => Err(e),
    })
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use std::cell::Cell;
    use std::pin::pin;
    use std::rc::Rc;

    use kinetio::sync::oneshot;
    use kinetio::time::sleep;

    use super::*;

    const SOON: Duration = Duration::from_millis(5);
    const LONG: Duration = Duration::from_secs(20);

    #[test]
    fn big_work_leaves_the_core() {
        kinetio::block_on(async {
            let here = std::thread::current().id();
            let at = || std::thread::current().id();
            assert_eq!(work(SMALL, at).await, here);
            assert_ne!(work(SMALL + 1, at).await, here);
        });
    }

    /// Waits for `go`, and then says so.
    async fn slowly(go: oneshot::Receiver<()>, done: Rc<Cell<usize>>) -> Result<usize, Error> {
        let _ = go.await;
        kinetio::yield_now().await;
        done.set(done.get() + 1);
        Ok(done.get())
    }

    #[test]
    fn a_change_goes_on_when_its_caller_leaves() {
        kinetio::block_on(async {
            let done = Rc::new(Cell::new(0));
            let (go, wait) = oneshot::channel();
            {
                let mut left = pin!(to_its_end(1, slowly(wait, done.clone())));
                assert!(timeout(SOON, left.as_mut()).await.is_err());
            }
            go.send(()).unwrap();
            timeout(LONG, async {
                while done.get() == 0 {
                    sleep(SOON).await;
                }
            })
            .await
            .unwrap();
            // Whoever stays hears what came of it.
            let (go, wait) = oneshot::channel();
            go.send(()).unwrap();
            assert_eq!(to_its_end(1, slowly(wait, done)).await.unwrap(), 2);
            let e = to_its_end(1, async { Err::<(), _>(internal("no", "no")) }).await;
            assert_eq!(e.unwrap_err().code, Code::INTERNAL);
        });
    }

    /// Changes whose callers left hold what they hold until they are done, and
    /// the next one doesn't begin before there is room for it.
    #[test]
    fn changes_left_behind_dont_pile_up() {
        const MB: usize = 1 << 20;
        kinetio::block_on(async {
            let places = Places::new(4);
            let done = Rc::new(Cell::new(0));
            let mut all = Vec::new();
            for bytes in [3 * MB, 0] {
                let (go, wait) = oneshot::channel();
                let left = with_room((&places, LONG), bytes, slowly(wait, done.clone()));
                assert!(timeout(SOON, left).await.is_err());
                all.push(go);
            }
            let begun = Rc::new(Cell::new(false));
            let next = |patience| {
                let begun = begun.clone();
                with_room((&places, patience), MB + 1, async move {
                    begun.set(true);
                    Ok::<_, Error>(())
                })
            };
            let e = next(SOON).await.unwrap_err();
            assert_eq!(e.code, Code::UNAVAILABLE);
            assert!(!begun.get());
            // The first one ends.
            all.remove(0).send(()).unwrap();
            next(LONG).await.unwrap();
            assert!(begun.get());
            assert_eq!(done.get(), 1);
        });
    }

    #[test]
    fn reads_a_table_and_a_zip() {
        let dir = std::env::temp_dir().join(format!("mimir-files-{}", std::process::id()));
        let data = dir.to_str().unwrap().to_owned();
        std::fs::create_dir_all(dir.join("datasets")).unwrap();
        std::fs::write(dir.join("datasets/a.csv"), "table").unwrap();
        std::fs::write(dir.join("datasets/b.zip"), "photos").unwrap();
        kinetio::block_on(async {
            assert_eq!(table(&data, "a").await.unwrap(), b"table");
            assert_eq!(archive(&data, "b").await.unwrap().bytes(), b"photos");
            let gone = [
                table(&data, "b").await.unwrap_err(),
                archive(&data, "a").await.unwrap_err(),
            ];
            assert!(gone.iter().all(|e| e.kind() == io::ErrorKind::NotFound));
            // A file, one that isn't there and a folder with a file in it.
            let all = ["datasets/a.csv", "datasets/a.zip", "datasets", "gone/a"];
            remove(all.map(|p| dir.join(p))).await.unwrap();
            assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 0);
            // What is in the way is said.
            #[cfg(unix)]
            {
                std::fs::write(dir.join("a"), "").unwrap();
                assert!(remove([dir.join("a/b")]).await.is_err());
            }
        });
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
