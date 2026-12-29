// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! Queued scorings run in the background, a few at a time: Go's
//! `RunScorings`. Each answers every row of its table with a model, into a
//! file its team downloads.

use std::rc::Rc;
use std::time::{Duration, Instant};

use kinetio::JoinSet;
use mimir_runtime::Cancel;
use stormbreaker::driver::postgres::AsyncPgDb;

use super::queue::{self, Results};
use super::store::{self, Scoring};
use crate::app::{Core, Shared};
use crate::asking::{problem, Engine, RowAsker};
use crate::background::runs::{remove, Ended, Runs, BROKE, CHECK, PAGE};
use crate::background::{caught, Every, Queue, Stop};
use crate::connections::fetch;
use crate::models::event::Json;
use crate::rows::{Held, Out};
use crate::solutions::plan::unique;
use crate::solutions::sources::MAX_CSV_BYTES;
use crate::{datasets, files, log, storage};

/// How many scorings run at a time, so a big table doesn't crowd out
/// predictions.
pub const AT_ONCE: usize = 2;

/// Said by work that was cancelled, which no one reads.
const STOPPED: &str = "stopped";
const NOT_WRITTEN: &str = "The results couldn't be written.";

/// What a row that broke the server says: Go's `rowPanic`.
const ROW_BROKE: &str = "something went wrong answering this row";

/// How often the queue is looked at without being kicked: Go's
/// `scoringPoll`.
const LOOK: Duration = Duration::from_secs(30);

/// How long after the database couldn't be reached it is tried again.
const AGAIN: Duration = Duration::from_secs(5);

/// The runner as the server starts it, on a thread of its own. What a
/// stopped server left half done goes back in the queue first.
pub async fn serve(shared: Shared, stop: Stop) {
    let runs = Runs::of(&Core::new(&shared));
    let mut again = Every::new(AGAIN);
    loop {
        let back = async { queue::reset(&runs.db().await?).await };
        match stop.or(back).await {
            Some(Ok(_)) => return run(runs, shared.scorings.clone(), stop, LOOK).await,
            Some(Err(e)) => log::warn(
                "couldn't queue unfinished scorings again",
                &[("error", e.message.as_str().into())],
            ),
            None => return,
        }
        if !again.beat(&stop).await {
            return;
        }
    }
}

/// Runs queued scorings until it is time to stop, looking every `every`
/// and on each kick of `queue`, and queues repeating ones when they are
/// due. It ends once those it started have; one cut short goes back in
/// the queue at the next start ([`queue::reset`]).
pub async fn run(runs: Runs, queue: Queue, stop: Stop, every: Duration) {
    let runs = Rc::new(runs);
    let mut every = Every::new(every);
    let mut going: JoinSet<()> = JoinSet::new();
    loop {
        if let Err(e) = start_waiting(&runs, &queue, &stop, &mut going).await {
            log::error("scoring: queue", &[("error", e.message.as_str().into())]);
        }
        let look = queue.wait(&mut every, &stop);
        if going.is_empty() {
            if !look.await {
                return;
            }
            continue;
        }
        // One that ends makes room for the next.
        let ended = going.join_next();
        let both = kinetio::future::select(std::pin::pin!(look), std::pin::pin!(ended)).await;
        if matches!(both, kinetio::future::Either::Left(false)) {
            break;
        }
    }
    going.join_all().await;
}

/// Starts waiting scorings while there is room.
async fn start_waiting(
    runs: &Rc<Runs>,
    queue: &Queue,
    stop: &Stop,
    going: &mut JoinSet<()>,
) -> Result<(), kakarot::Error> {
    let db = runs.db().await?;
    queue::queue_due(&db, chrono::Utc::now()).await?;
    while going.len() < AT_ONCE && !stop.stopped() {
        let claimed = queue::claim(&db, runs.secrets.as_ref(), queue.ids()).await?;
        let Some(sc) = claimed else {
            break;
        };
        let (runs, queue, stop) = (runs.clone(), queue.clone(), stop.clone());
        going.spawn(async move { run_one(&runs, &queue, &stop, sc).await });
        // Listed as going before the next is claimed.
        kinetio::yield_now().await;
    }
    Ok(())
}

/// Runs one claimed scoring to its end and records how it went: Go's
/// `runScoring`.
async fn run_one(runs: &Rc<Runs>, queue: &Queue, stop: &Stop, sc: Scoring) {
    let began = Instant::now();
    let id = sc.row.id.clone();
    let temp = store::temp_path(&runs.data, &id);
    let what = format!("scoring {id}");
    let work = caught(&what, score(runs, &sc));
    let Some(done) = queue.work(&id, stop, work).await else {
        // Cancelled, or the server is stopping.
        remove(&temp).await;
        return;
    };
    let ended = done.unwrap_or_else(|| Err(BROKE.to_owned()));
    let kept = keep(runs, &id, &ended).await;
    let of = ("scoring_id", (&id).into());
    remove(&temp).await;
    match kept {
        Ok(true) => {}
        Ok(false) => return,
        Err(e) => {
            return log::error(
                "scoring: finish",
                &[of, ("error", e.message.as_str().into())],
            )
        }
    }
    match &ended {
        Ok(r) => log::info(
            "scoring finished",
            &[
                of,
                ("rows", r.rows.into()),
                ("failed", r.failed.into()),
                ("took", took(began).into()),
            ],
        ),
        Err(why) => log::warn("scoring failed", &[of, ("error", why.into())]),
    }
    tell(runs, &id, ended.err().as_deref()).await;
}

/// How long ago `began` was, in nanoseconds to the millisecond, as the Go
/// server logs a time.
fn took(began: Instant) -> i64 {
    let ms = i64::try_from(began.elapsed().as_millis());
    ms.map_or(i64::MAX, |ms| ms.saturating_mul(1_000_000))
}

/// Puts the results in place and ends the scoring; false when it was
/// cancelled meanwhile. The results are there before it reads as
/// finished, so no one sees it finished without them, and the last run's
/// are kept aside until then, to be put back if it was cancelled.
async fn keep(
    runs: &Runs,
    id: &str,
    ended: &Result<Results, String>,
) -> Result<bool, kakarot::Error> {
    let (temp, result) = (
        store::temp_path(&runs.data, id),
        store::result_path(&runs.data, id),
    );
    let mut prev = result.clone().into_os_string();
    prev.push(".prev");
    let prev = std::path::PathBuf::from(prev);
    let mut placed = false;
    if ended.is_ok() {
        let (temp, result, prev) = (temp, result.clone(), prev.clone());
        placed = files::aside(move || {
            let had = std::fs::rename(&result, &prev).is_ok();
            let done = std::fs::rename(&temp, &result);
            if done.is_err() && had {
                let _ = std::fs::rename(&prev, &result);
            }
            done
        })
        .await
        .map_err(|e| {
            log::error(
                "scoring: keep results",
                &[("scoring_id", id.into()), ("error", e.to_string().into())],
            )
        })
        .is_ok();
    }
    let finished = match runs.db().await {
        Ok(db) => queue::finish(&db, id, ended).await,
        Err(e) => Err(e),
    };
    if matches!(finished, Ok(true)) {
        remove(&prev).await;
    } else if placed {
        files::aside(move || {
            let _ = std::fs::remove_file(&result);
            let _ = std::fs::rename(&prev, &result);
        })
        .await;
    }
    finished
}

/// Tells how a scoring ended, as it is kept now.
async fn tell(runs: &Runs, id: &str, failure: Option<&str>) {
    let Ok(db) = runs.db().await else {
        return;
    };
    let Ok(Some(sc)) = store::get(&db, runs.secrets.as_ref(), id).await else {
        return;
    };
    let r = &sc.row;
    let model = match runs.shelf.get(&db, &r.model_id).await {
        Ok(Some(m)) => m.row.name.clone(),
        _ => String::new(),
    };
    let status = if failure.is_some() {
        "failed"
    } else {
        "succeeded"
    };
    let event = vec![
        ("id", Json::str(&r.id)),
        ("name", Json::str(&r.name)),
        ("model_id", Json::str(&r.model_id)),
        ("model", Json::str(&model)),
        ("status", Json::str(status)),
        ("rows", Json::Int(r.rows)),
        ("done", Json::Int(r.done)),
        ("failed", Json::Int(r.failed)),
        ("error", Json::str(&r.error)),
    ];
    let ended = Ended {
        team: r.team_id.as_deref().unwrap_or(""),
        what: "scoring",
        name: &r.name,
        failure,
        detail: format!("{} rows, {} not answered", r.done, r.failed),
        event,
    };
    runs.tell(&db, ended).await;
}

/// Answers every row of a scoring into its temporary results file: Go's
/// `score1`. The error says why it couldn't, for people.
async fn score(runs: &Runs, sc: &Scoring) -> Result<Results, String> {
    let db = runs.db().await.map_err(|e| e.message)?;
    let Ok(Some(model)) = runs.shelf.get(&db, &sc.row.model_id).await else {
        return Err("The model was deleted.".into());
    };
    let csv = rows_of(runs, sc).await?;
    let csv = files::work(csv.len(), move || datasets::tidy::commas(&csv)).await;
    let Some((header, rows)) = Held::open(csv) else {
        return Err("The rows can't be read: they should be a CSV with a header row.".into());
    };
    let ask = RowAsker::new(&model.row.name, model.ready.as_ref(), &header, &[])?;
    ask.check(runs.shelf.engine()).await?;
    let mut columns = header.clone();
    for c in &ask.added {
        let name = unique(&columns, c);
        columns.push(name);
    }
    let dir = store::dir(&runs.data);
    let made = files::aside(move || std::fs::create_dir_all(dir)).await;
    made.map_err(|e| not_written(&e))?;
    let scored = Scored {
        db,
        engine: runs.shelf.engine().clone(),
        id: &sc.row.id,
        ask,
        width: header.len(),
        done: 0,
        failed: 0,
    };
    let temp = store::temp_path(&runs.data, &sc.row.id);
    let mut out = Out::create(&temp).await.map_err(|e| not_written(&e))?;
    let answered = scored.answer(rows, &columns, &mut out).await?;
    let bytes = out.finish().await.map_err(|e| not_written(&e))?;
    if answered.done == 0 {
        return Err("There were no rows to score.".into());
    }
    Ok(Results {
        rows: answered.done,
        done: answered.done,
        failed: answered.failed,
        columns,
        bytes: i64::try_from(bytes).unwrap_or(i64::MAX),
        version_id: model.row.version_id.clone(),
    })
}

fn not_written(e: &std::io::Error) -> String {
    log::error("scoring: results file", &[("error", e.to_string().into())]);
    NOT_WRITTEN.to_owned()
}

/// A scoring's rows being answered.
struct Scored<'a> {
    db: AsyncPgDb,
    engine: Engine,
    id: &'a str,
    ask: RowAsker,
    /// How many columns the table has.
    width: usize,
    done: i64,
    failed: i64,
}

impl Scored<'_> {
    async fn answer(
        mut self,
        mut rows: Held,
        columns: &[String],
        out: &mut Out,
    ) -> Result<Self, String> {
        let total = rows.count().await;
        out.add(vec![columns.to_vec()])
            .await
            .map_err(|e| not_written(&e))?;
        let mut checked = Instant::now();
        loop {
            let page = rows.page(PAGE).await;
            if page.is_empty() {
                return Ok(self);
            }
            let answered = self.page(page).await;
            out.add(answered).await.map_err(|e| not_written(&e))?;
            if checked.elapsed() >= CHECK {
                checked = Instant::now();
                self.check(total).await?;
            }
        }
    }

    /// A page of rows, each with its answer after it.
    async fn page(&mut self, mut page: Vec<Vec<String>>) -> Vec<Vec<String>> {
        // Dropped part way, it takes its questions back by itself.
        let stop = Cancel::new();
        let asked = self.ask.ask(&self.engine, &page, &stop);
        let answers = caught("answering rows", asked).await.unwrap_or_else(|| {
            let broke = || problem(self.ask.added.len(), ROW_BROKE);
            page.iter().map(|_| broke()).collect()
        });
        for (row, answer) in page.iter_mut().zip(answers) {
            row.resize(self.width, String::new());
            row.extend(answer.cells);
            self.done += 1;
            self.failed += i64::from(answer.bad);
        }
        page
    }

    /// Writes the progress, and stops one cancelled through another
    /// server.
    async fn check(&self, total: i64) -> Result<(), String> {
        if let Ok(false) = queue::still_running(&self.db, self.id).await {
            return Err(STOPPED.into());
        }
        if let Err(e) = queue::progress(&self.db, self.id, total, self.done, self.failed).await {
            log::warn(
                "scoring: progress",
                &[
                    ("scoring_id", self.id.into()),
                    ("error", e.message.as_str().into()),
                ],
            );
        }
        Ok(())
    }
}

/// A scoring's rows: kept from an upload or from when it was made, a
/// dataset's, or fetched again from its database or storage. Go's
/// `scoringRows`.
async fn rows_of(runs: &Runs, sc: &Scoring) -> Result<Vec<u8>, String> {
    let r = &sc.row;
    let upload = r.driver.is_empty() && r.dataset_id.is_empty();
    let kept = store::input_path(&runs.data, &r.id);
    if let Ok(csv) = files::read(&kept).await {
        if !upload {
            // Fetched once, for the first run.
            remove(&kept).await;
        }
        return Ok(csv);
    }
    if upload {
        return Err("The uploaded rows are gone. Make a new scoring with the file.".into());
    }
    if !r.dataset_id.is_empty() {
        return files::dataset(&runs.data, &r.dataset_id)
            .await
            .map_err(|_| "The dataset these rows came from was deleted.".into());
    }
    if r.driver == storage::DRIVER {
        return stored(&sc.dsn, &r.source_query).await;
    }
    fetch::again(runs.db.url(), &r.driver, &sc.dsn, &r.source_query)
        .await
        .map_err(|why| format!("The query didn't give rows: {why}"))
}

/// The tables at `path` in storage, as one.
async fn stored(dsn: &str, path: &str) -> Result<Vec<u8>, String> {
    let conn =
        storage::parse(dsn).map_err(|_| "The storage connection can't be read.".to_owned())?;
    let client =
        storage::Client::new(&conn).map_err(|e| format!("Storage can't be reached: {e}"))?;
    client
        .table(path, MAX_CSV_BYTES)
        .await
        .map_err(|e| format!("The files in storage couldn't be read: {e}"))
}
