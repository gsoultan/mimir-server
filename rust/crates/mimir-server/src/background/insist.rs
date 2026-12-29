// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! What the database must be told in the end, such as how a run went. It
//! can be away for a while, as when it is restarted. An hour's work isn't
//! lost for that, and nothing stays "running" that isn't.

use std::time::Duration;

use kakarot::Error;
use kinetio::time::{sleep, timeout};
use stormbreaker::driver::postgres::AsyncPgDb;

use super::runs::BROKE;
use super::Stop;
use crate::auth::internal;
use crate::db::Database;

/// How long the wait before the second try is. Each one after it is twice
/// as long as the one before, up to [`LONGEST`].
const FIRST: Duration = Duration::from_secs(1);
const LONGEST: Duration = Duration::from_secs(30);

/// How many times in a row a database that is there may refuse something.
/// More than once, since what comes just as it goes away or comes back
/// fails as well.
const REFUSALS: u32 = 3;

/// How long the database has to say that it is there.
const ANSWER: Duration = Duration::from_secs(5);

/// The tries of one thing.
#[derive(Clone, Copy, Default)]
pub struct Tries {
    waited: u32,
    refused: u32,
}

impl Tries {
    /// For after a try that failed: waits until the next one is due. False
    /// when there is no use in one, as the database is there and has refused
    /// it often enough.
    pub async fn another(&mut self, db: &Database) -> bool {
        let there = matches!(timeout(ANSWER, db.ping()).await, Ok(Ok(())));
        self.refused = if there { self.refused + 1 } else { 0 };
        if self.refused >= REFUSALS {
            return false;
        }
        sleep(self.wait()).await;
        true
    }

    fn wait(&mut self) -> Duration {
        let twice = 1u32.checked_shl(self.waited).unwrap_or(u32::MAX);
        self.waited = self.waited.saturating_add(1);
        FIRST.saturating_mul(twice).min(LONGEST)
    }
}

/// Has `work` done, again and again for as long as the database is away. One
/// that is there and refuses it has the last word. `None` when it is time to
/// stop before it is done; the first try is made even then.
///
/// `work` may be done twice, when the answer to the first try was lost on its
/// way here.
pub async fn insist<T>(
    db: &Database,
    stop: &Stop,
    work: impl AsyncFn(&AsyncPgDb) -> Result<T, Error>,
) -> Option<Result<T, Error>> {
    let mut tries = Tries::default();
    loop {
        let done = match db.get().await {
            Ok(db) => work(&db).await,
            Err(e) => Err(internal("database", e)),
        };
        if done.is_ok() || !stop.or(tries.another(db)).await? {
            return Some(done);
        }
    }
}

/// Has `write` store how a piece of work ended: what it came to, or why it
/// failed, for people. An end the database won't take, such as one with text
/// it can't hold, is stored as a failure of the server's, which `ended` then
/// says too. `None` when it is time to stop first, or the database won't even
/// take that: the next start of the server does the work again.
pub async fn end<R, T>(
    db: &Database,
    stop: &Stop,
    ended: &mut Result<R, String>,
    write: impl AsyncFn(&AsyncPgDb, &Result<R, String>) -> Result<T, Error>,
) -> Option<T> {
    let stored = insist(db, stop, async |db| write(db, ended).await).await?;
    if let Ok(stored) = stored {
        return Some(stored);
    }
    *ended = Err(BROKE.to_owned());
    insist(db, stop, async |db| write(db, ended).await)
        .await?
        .ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_wait_is_twice_as_long_up_to_half_a_minute() {
        let mut tries = Tries::default();
        let waits: Vec<u64> = (0..40).map(|_| tries.wait().as_secs()).collect();
        assert_eq!(waits[..7], [1, 2, 4, 8, 16, 30, 30]);
        assert!(waits[7..].iter().all(|&w| w == 30));
    }

    #[test]
    fn a_stop_ends_the_wait_for_a_database_that_is_away() {
        kinetio::block_on(async {
            // Nothing listens there.
            let away = Database::new(Some("postgres://a:b@127.0.0.1:1/c".into()));
            let stop = Stop::new();
            let told = stop.clone();
            drop(kinetio::spawn(async move {
                sleep(Duration::from_millis(50)).await;
                told.stop();
            }));
            let began = std::time::Instant::now();
            let done = insist(&away, &stop, async |_| Ok(())).await;
            assert!(done.is_none());
            assert!(began.elapsed() < Duration::from_secs(10));
        });
    }
}
