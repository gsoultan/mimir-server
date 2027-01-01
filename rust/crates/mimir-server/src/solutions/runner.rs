// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! Queued solution runs, one at a time in the background. Each answers every
//! row of its list into a file, shapes those into the result its team
//! downloads, and notes where each id's rows are in it, for apps that look
//! them up.

use crate::log;
use std::collections::HashMap;
use std::io::{self, Write as _};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use crate::text::go_quote;
use kakarot::Error;
use mimir_runtime::Cancel;
use mimir_store::SolutionRun;
use stormbreaker::driver::postgres::AsyncPgDb;

use super::answer::{Asking, Row};
use super::lookup::cell;
use super::making::{empty, Checked};
use super::queue::{self, Results, UPLOAD};
use super::schedule;
use super::service::Solutions;
use super::shape::{Shape, Shaped, Stream};
use super::sources::AllSent;
use super::store::{self, Solution};
use crate::app::{Core, Shared};
use crate::asking::Stopping;
use crate::background::insist::end;
use crate::background::runs::{remove, Ended, Runs, BROKE, CHECK, PAGE};
use crate::background::{caught, tries, Every, Queue, Stop};
use crate::models::event::Json;
use crate::rows::{Held, Out};
use crate::{csv, files};

/// How often the queue is looked at without being kicked.
const LOOK: Duration = Duration::from_secs(30);

/// How long after the database couldn't be reached it is tried again.
const AGAIN: Duration = Duration::from_secs(5);

/// How often schedules are looked at, at most.
const SCHEDULES: Duration = Duration::from_secs(30);

/// How much of a file is written at a time.
const PIECE: usize = 64 << 10;

/// Said by work that was cancelled, which no one reads.
const STOPPED: &str = "stopped";
const NOT_WRITTEN: &str = "The results couldn't be written.";

/// The runner as the server starts it, on a thread of its own. What a
/// stopped server left half done goes back in the queue first.
pub async fn serve(shared: Shared, stop: Stop) {
    let core = Core::new(&shared);
    let runs = Runs::of(&core);
    let mut again = Every::new(AGAIN);
    loop {
        let back = async { queue::reset(&runs.db().await?).await };
        match stop.or(back).await {
            Some(Ok(_)) => {
                let queue = shared.solutions.clone();
                return run(core.solutions(), runs, queue, stop, LOOK).await;
            }
            Some(Err(e)) => log::error("solution: database", &[("error", (&e.message).into())]),
            None => return,
        }
        if !again.beat(&stop).await {
            return;
        }
    }
}

/// Runs queued solution runs until it is time to stop, looking every
/// `every` and on each kick of `queue`, and queues those with a schedule
/// when they are due. One cut short goes back in the queue at the next
/// start ([`queue::reset`]).
pub async fn run(solutions: Solutions, runs: Runs, queue: Queue, stop: Stop, every: Duration) {
    let runner = Runner {
        solutions,
        runs,
        queue,
        stop,
    };
    let mut every = Every::new(every);
    let mut looked: Option<Instant> = None;
    let mut lost = false;
    loop {
        if looked.is_none_or(|t| t.elapsed() >= SCHEDULES) {
            looked = Some(Instant::now());
            if let Err(e) = runner.start_due().await {
                log::error("solution: schedules", &[("error", (&e.message).into())]);
            }
        }
        let worked = runner.run_waiting(lost).await;
        lost = worked.is_err();
        if let Err(e) = worked {
            log::error("solution: claim", &[("error", (&e.message).into())]);
            every.within(AGAIN);
        }
        if !runner.queue.wait(&mut every, &runner.stop).await {
            return;
        }
    }
}

struct Runner {
    solutions: Solutions,
    runs: Runs,
    queue: Queue,
    stop: Stop,
}

fn not_written(e: &dyn std::fmt::Display) -> String {
    log::error("solution: results file", &[("error", e.to_string().into())]);
    NOT_WRITTEN.into()
}

impl Runner {
    async fn start_due(&self) -> Result<(), Error> {
        let db = self.runs.db().await?;
        schedule::run_due(&db, &self.runs.data, chrono::Utc::now()).await
    }

    /// Runs what waits. After a failure one may have been claimed and
    /// `lost`, the answer never having come: it waits again.
    async fn run_waiting(&self, lost: bool) -> Result<(), Error> {
        if lost {
            queue::reset(&self.runs.db().await?).await?;
        }
        while !self.stop.stopped() {
            let db = self.runs.db().await?;
            let Some(run) = queue::claim(&db).await? else {
                break;
            };
            self.run_one(&db, &run).await;
        }
        Ok(())
    }

    /// Runs one claimed run to its end and records how it went.
    async fn run_one(&self, db: &AsyncPgDb, run: &SolutionRun) {
        let began = Instant::now();
        let (id, data) = (&run.id, &self.runs.data);
        let what = format!("solution run {id}");
        let of = || ("run_id", log::Value::from(id));
        let secrets = self.runs.secrets.as_ref();
        let going = self.queue.list(id);
        let ended = match store::get(db, secrets, &run.solution_id).await {
            // Deleted meanwhile; its runs went with it.
            Ok(None) => return,
            Err(e) => {
                log::error("solution: read", &[of(), ("error", (&e.message).into())]);
                (None, Err(BROKE.to_owned()))
            }
            Ok(Some(sol)) => {
                let tries = store::tries_path(data, run);
                let tried = tries::another(&tries).await;
                let work = caught(&what, async {
                    tried?;
                    self.solve(db, &sol, run).await
                });
                let done = self.stop.or(going.unless_cut(work)).await.flatten();
                tries::end(tries).await;
                let Some(done) = done else {
                    // Cancelled, or the server is stopping.
                    return remove_parts(data, run).await;
                };
                (Some(sol), done.unwrap_or_else(|| Err(BROKE.to_owned())))
            }
        };
        let (sol, mut ended) = ended;
        if ended.is_ok() {
            if let Err(e) = place(data, run).await {
                log::error(
                    "solution: keep results",
                    &[of(), ("error", e.to_string().into())],
                );
                ended = Err("The results couldn't be kept.".into());
            }
        }
        let write = async |db: &AsyncPgDb, ended: &_| queue::finish(db, data, run, ended).await;
        let stored = going.unless_cut(end(&self.runs.db, &self.stop, &mut ended, write));
        let stored = stored.await;
        // Not known when the server stops while the database is away. The
        // next start does it again or finds that it was stored, so what it
        // made stays. Else it was cancelled meanwhile.
        let known = stored != Some(None);
        let stored = stored.flatten() == Some(true);
        remove_parts(data, run).await;
        if known && !(stored && ended.is_ok()) {
            for at in store::made(data, run) {
                remove(&at).await;
            }
        }
        if !stored {
            return;
        }
        if run.source == UPLOAD {
            // Its answers keep its rows.
            remove(&store::input_path(data, run)).await;
        }
        match &ended {
            Ok(r) => log::info(
                "solution finished",
                &[
                    ("solution_id", (&run.solution_id).into()),
                    of(),
                    ("rows", r.rows.into()),
                    ("took", format!("{:?}", began.elapsed()).into()),
                ],
            ),
            Err(why) => log::warn(
                "solution failed",
                &[
                    ("solution_id", (&run.solution_id).into()),
                    of(),
                    ("error", why.into()),
                ],
            ),
        }
        let Some(sol) = sol else {
            return;
        };
        self.tell(db, &sol, run, &ended).await;
        if ended.is_ok() {
            let after = schedule::run_after(db, data, sol.team(), &sol.row.id).await;
            if let Err(e) = after {
                log::error(
                    "solution: run after",
                    &[
                        ("solution_id", (&sol.row.id).into()),
                        ("error", (&e.message).into()),
                    ],
                );
            }
        }
    }

    /// Tells the team's log and webhooks, and the owners of one that
    /// failed.
    async fn tell(
        &self,
        db: &AsyncPgDb,
        sol: &Solution,
        run: &SolutionRun,
        ended: &Result<Results, String>,
    ) {
        let none = Results::default();
        let (made, failure) = match ended {
            Ok(made) => (made, None),
            Err(why) => (&none, Some(why.as_str())),
        };
        let mut event = vec![
            ("id", Json::str(&sol.row.id)),
            ("name", Json::str(&sol.row.name)),
            ("run_id", Json::str(&run.id)),
            ("source", Json::str(&run.source)),
            ("rows", Json::Int(made.rows)),
            ("failed", Json::Int(made.failed)),
            ("results", Json::Int(made.results)),
            ("error", Json::str(failure.unwrap_or(""))),
        ];
        if failure.is_none() {
            let at = format!("/api/solutions/{}/runs/{}/results", sol.row.id, run.id);
            event.push(("download", Json::str(&at)));
        }
        let detail = format!(
            "{} rows, {} with a question not answered",
            made.done, made.failed
        );
        let ended = Ended {
            team: sol.team(),
            what: "solution",
            name: &sol.row.name,
            failure,
            detail,
            event,
        };
        self.runs.tell(db, ended).await;
    }

    /// The rows of one run: what an app sent for it, or the solution's
    /// saved rows.
    async fn rows_of(&self, sol: &Solution, run: &SolutionRun) -> Result<Vec<u8>, String> {
        if run.source == UPLOAD {
            return files::read(&store::input_path(&self.runs.data, run))
                .await
                .map_err(|_| "The list sent for this run is gone. Send it again.".into());
        }
        self.solutions.stored_rows(sol).await
    }

    /// Answers every row of a run into its "all" file, then shapes them
    /// into its result file, both still to be put in place.
    async fn solve(
        &self,
        db: &AsyncPgDb,
        sol: &Solution,
        run: &SolutionRun,
    ) -> Result<Results, String> {
        if empty(sol.steps()) {
            return Err("Add a question first.".into());
        }
        let rows = self.rows_of(sol, run).await?;
        let (id, team) = (&sol.row.id, sol.team());
        let none = AllSent::new();
        let ready = self
            .solutions
            .ready(rows, sol.steps(), &none, id, team, true);
        let Checked { rows, plan, shape } = ready.await?;
        // Whoever cancels this drops it, which stops what it asked for.
        let stopping = Stopping(Cancel::new());
        let word = &stopping.0;
        // When every answer is about the row's id alone, a list with an id
        // on several rows (a log of orders) would give the same answers
        // again and again: each id is asked about once, on its last row.
        let once = shape.key().is_some_and(|k| plan.id_only().contains(&k));
        let (shape, mut list) = if shape.periods().is_empty() {
            let ids = if once { plan.id_only() } else { &[] };
            (shape, List::of(rows, ids.to_vec()).await)
        } else {
            List::timeline(rows, shape, word).await?
        };
        let data = &self.runs.data;
        let dir = store::dir(data, id);
        let made = files::aside(move || std::fs::create_dir_all(dir)).await;
        made.map_err(|e| not_written(&e))?;
        let all = store::part(&store::all_path(data, run));
        let mut out = Out::create(&all).await.map_err(|e| not_written(&e))?;
        let header = vec![plan.columns.clone()];
        out.add(header).await.map_err(|e| not_written(&e))?;
        let mut going = Going {
            db,
            run: &run.id,
            total: list.total,
            looked: Instant::now(),
            made: Results::default(),
        };
        let by = Asking {
            db,
            shelf: &self.runs.shelf,
            stop: word,
        };
        let mut held = Vec::new();
        loop {
            let page = list.page().await?;
            if page.is_empty() {
                break;
            }
            going.made.rows += count(&page);
            let rows = plan.answer(&by, page, None).await;
            if plan.list_wide() {
                // Steps over the whole list need every row answered.
                held.extend(rows);
                let answered = going.made.rows;
                going.look(answered).await?;
            } else {
                let rows = going.count(rows);
                out.add(rows).await.map_err(|e| not_written(&e))?;
                going.look(going.made.done).await?;
            }
        }
        if going.made.rows == 0 {
            return Err("There were no rows to answer.".into());
        }
        if let Some(rest) = plan.rest() {
            let (rows, _) = rest.finish_aside(held, None).await;
            let mut rows = going.count(rows).into_iter();
            loop {
                let page: Vec<Row> = rows.by_ref().take(PAGE).collect();
                if page.is_empty() {
                    break;
                }
                out.add(page).await.map_err(|e| not_written(&e))?;
            }
        }
        out.finish().await.map_err(|e| not_written(&e))?;
        let result = store::part(&store::result_path(data, run));
        let keys = store::part(&store::keys_path(data, run));
        let word = word.clone();
        let made = files::aside(move || shaped(&shape, &all, &result, &keys, &word)).await?;
        Ok(Results {
            rows: going.made.rows,
            done: going.made.done,
            failed: going.made.failed,
            ..made
        })
    }
}

fn count<T>(rows: &[T]) -> i64 {
    i64::try_from(rows.len()).unwrap_or(i64::MAX)
}

/// How far a run is.
struct Going<'a> {
    db: &'a AsyncPgDb,
    run: &'a str,
    total: i64,
    looked: Instant,
    /// Rows read, kept, and kept with a question not answered.
    made: Results,
}

impl Going<'_> {
    /// The rows no step left out, counted.
    fn count(&mut self, rows: Vec<Option<Row>>) -> Vec<Row> {
        let rows: Vec<Row> = rows.into_iter().flatten().collect();
        let bad = |r: &&Row| r.last().is_some_and(|why| !why.is_empty());
        self.made.done += count(&rows);
        self.made.failed += i64::try_from(rows.iter().filter(bad).count()).unwrap_or(0);
        rows
    }

    /// Now and then, writes the progress, and stops a run cancelled
    /// through another server.
    async fn look(&mut self, done: i64) -> Result<(), String> {
        if self.looked.elapsed() < CHECK {
            return Ok(());
        }
        self.looked = Instant::now();
        if let Ok(false) = queue::still_running(self.db, self.run).await {
            return Err(STOPPED.into());
        }
        let written = queue::progress(self.db, self.run, self.total, done, self.made.failed).await;
        if let Err(e) = written {
            log::warn(
                "solution: progress",
                &[("run_id", self.run.into()), ("error", (&e.message).into())],
            );
        }
        Ok(())
    }
}

/// The rows a run asks about, a page at a time.
struct List {
    /// None while a page is being read, and after an error.
    rows: Option<Stream<'static>>,
    total: i64,
}

impl List {
    /// A table's rows. With `ids`, of the rows that share an id in those
    /// columns only the last; rows missing one all stay.
    async fn of(rows: Held, ids: Vec<usize>) -> List {
        if ids.is_empty() {
            let total = rows.count().await;
            let mut rows = rows.each();
            return List {
                rows: Some(Box::new(move || Ok(rows.next()))),
                total,
            };
        }
        files::aside(move || {
            let mut last = HashMap::new();
            let mut total = 0;
            for (i, row) in rows.clone().each().enumerate() {
                let known = key_of(&row, &ids).is_some_and(|k| last.insert(k, i).is_some());
                total += i64::from(!known);
            }
            let stays = move |(i, row): &(usize, Row)| {
                key_of(row, &ids).is_none_or(|k| last.get(&k) == Some(i))
            };
            let mut rows = rows.each().enumerate().filter(stays);
            List {
                rows: Some(Box::new(move || Ok(rows.next().map(|(_, row)| row)))),
                total,
            }
        })
        .await
    }

    /// The rows a timeline makes of a list's, for each id one for each
    /// period.
    async fn timeline(rows: Held, shape: Shape, stop: &Cancel) -> Result<(Shape, List), String> {
        let stop = stop.clone();
        files::aside(move || {
            let mut rows = rows.each();
            let rows = Box::new(move || Ok(rows.next()));
            let made = shape.expand(rows, &|| stop.is_cancelled())?;
            let list = List {
                rows: Some(made.rows),
                total: i64::try_from(made.total).unwrap_or(i64::MAX),
            };
            Ok((shape, list))
        })
        .await
    }

    /// The next rows, none after the last.
    async fn page(&mut self) -> Result<Vec<Row>, String> {
        let Some(mut rows) = self.rows.take() else {
            return Ok(Vec::new());
        };
        let (page, rows) = files::aside(move || {
            let mut page = Vec::with_capacity(PAGE);
            while page.len() < PAGE {
                match rows.next() {
                    Ok(Some(row)) => page.push(row),
                    Ok(None) => break,
                    Err(why) => return (Err(why), rows),
                }
            }
            (Ok(page), rows)
        })
        .await;
        self.rows = Some(rows);
        page
    }
}

/// What a row's cells in the columns `ids` say together, without the spaces
/// around them; none when one of them is missing.
fn key_of(row: &[String], ids: &[usize]) -> Option<String> {
    let cells = ids.iter().map(|i| row.get(*i).map_or("", |c| c.trim()));
    let mut key = String::new();
    for (k, cell) in cells.enumerate() {
        if cell.is_empty() {
            return None;
        }
        if k > 0 {
            key.push('\u{1f}');
        }
        key.push_str(cell);
    }
    Some(key)
}

/// Makes the result of the answered rows in the file `all`, and writes it to
/// `result`, with where each id is in it to `keys`.
fn shaped(
    shape: &Shape,
    all: &Path,
    result: &Path,
    keys: &Path,
    stop: &Cancel,
) -> Result<Results, String> {
    let stop = || stop.is_cancelled();
    let Shaped {
        header,
        mut rows,
        key,
        notes,
    } = shape.apply_file(all, &stop)?;
    let broke = |e: io::Error| not_written(&e);
    let mut file = std::fs::File::create(result).map_err(broke)?;
    let mut written = 0;
    let mut text = String::new();
    let mut ids: Vec<(String, u64)> = Vec::new();
    let mut made = Results::default();
    csv::write_record(&mut text, &header);
    while let Some(row) = rows.next().map_err(|e| not_written(&e))? {
        if let Some(key) = key {
            let at = written + length(&text);
            // Trimmed, as the ids asked for are.
            ids.push((cell(&row, key), at));
        }
        csv::write_record(&mut text, &row);
        made.results += 1;
        if text.len() >= PIECE {
            file.write_all(text.as_bytes()).map_err(broke)?;
            written += length(&text);
            text.clear();
        }
    }
    drop(rows);
    file.write_all(text.as_bytes()).map_err(broke)?;
    file.sync_all().map_err(broke)?;
    written += length(&text);
    if key.is_some() {
        // Rows of one id stay in the result's order.
        ids.sort_by(|a, b| a.0.cmp(&b.0));
        made.keys = write_keys(keys, &ids).map_err(broke)?;
    }
    (made.columns, made.notes) = (header, notes);
    made.bytes = i64::try_from(written).unwrap_or(i64::MAX);
    Ok(made)
}

fn length(text: &str) -> u64 {
    u64::try_from(text.len()).unwrap_or(u64::MAX)
}

/// Writes ids with where their rows begin, a line each, and says how many
/// different ones there are.
fn write_keys(path: &Path, ids: &[(String, u64)]) -> io::Result<i64> {
    let mut file = io::BufWriter::with_capacity(PIECE, std::fs::File::create(path)?);
    let mut different = 0;
    let mut last: Option<&str> = None;
    for (id, at) in ids {
        different += i64::from(last != Some(id));
        last = Some(id);
        writeln!(file, "{at}\t{}", go_quote(id))?;
    }
    file.flush()?;
    Ok(different)
}

/// Puts the files a run made in place.
async fn place(data: &str, run: &SolutionRun) -> io::Result<()> {
    let made = store::made(data, run);
    files::aside(move || {
        for at in made {
            match std::fs::rename(store::part(&at), &at) {
                // A result without ids has no file of them.
                Err(e) if e.kind() == io::ErrorKind::NotFound => {}
                done => done?,
            }
        }
        Ok(())
    })
    .await
}

/// Removes what an unfinished run wrote.
async fn remove_parts(data: &str, run: &SolutionRun) {
    let parts: Vec<PathBuf> = store::made(data, run)
        .iter()
        .map(|p| store::part(p))
        .collect();
    files::aside(move || {
        for at in parts {
            let _ = std::fs::remove_file(at);
        }
    })
    .await;
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use std::sync::Arc;

    use super::super::lookup::tests::Folder;
    use super::super::shape::Lists;
    use super::*;

    fn held(csv: &str) -> Held {
        Held::open(csv.as_bytes().to_vec()).unwrap().1
    }

    fn all(mut list: List) -> (i64, Vec<Row>) {
        let mut rows = Vec::new();
        let total = list.total;
        kinetio::block_on(async {
            loop {
                let page = list.page().await.unwrap();
                if page.is_empty() {
                    return (total, rows);
                }
                rows.extend(page);
            }
        })
    }

    #[test]
    fn an_id_is_asked_about_once_on_its_last_row() {
        let list = "id,n\na,1\nb,2\na,3\n,4\n,5\n";
        let (total, rows) = all(kinetio::block_on(List::of(held(list), vec![0])));
        assert_eq!(rows, [["b", "2"], ["a", "3"], ["", "4"], ["", "5"]]);
        assert_eq!(total, 4);
        // Spaces around an id don't make another one of it.
        let spaces = "id,n\na,1\n a ,2\n  ,3\n";
        let (total, rows) = all(kinetio::block_on(List::of(held(spaces), vec![0])));
        assert_eq!(
            (total, rows),
            (2, vec![row(&[" a ", "2"]), row(&["  ", "3"])])
        );
        let (total, rows) = all(kinetio::block_on(List::of(held(list), vec![0, 1])));
        assert_eq!((total, rows.len()), (5, 5));
        let (total, rows) = all(kinetio::block_on(List::of(held(list), Vec::new())));
        assert_eq!((total, rows.len()), (5, 5));
    }

    fn row(cells: &[&str]) -> Row {
        cells.iter().map(|c| (*c).to_owned()).collect()
    }

    /// Ids with spaces around them, as a column of a fixed width gives
    /// them, are found by what they say.
    #[test]
    fn ids_are_kept_without_the_spaces_around_them() {
        let folder = Folder::new();
        let at = |name: &str| Path::new(folder.data()).join(name);
        std::fs::write(at("all"), "id,n\nC2  ,1\nC1  ,2\nC1,3\n").unwrap();
        let header = row(&["id", "n"]);
        let settings = serde_json::json!({"shape": "table", "key": "id"});
        let shape = Shape::new(&settings, &header, 2, "", Arc::new(Lists::default())).unwrap();
        let (all, result, keys) = (at("all"), at("result"), at("keys"));
        let made = shaped(&shape, &all, &result, &keys, &Cancel::new()).unwrap();
        assert_eq!((made.results, made.keys), (3, 2));
        let text = std::fs::read_to_string(&keys).unwrap();
        assert_eq!(text, "12\t\"C1\"\n19\t\"C1\"\n5\t\"C2\"\n");
    }

    #[test]
    fn ids_are_written_with_where_they_are() {
        let at = std::env::temp_dir().join(format!("mimir-keys-{}", std::process::id()));
        let ids = [
            ("a".to_owned(), 5),
            ("a".to_owned(), 9),
            ("b\"".to_owned(), 7),
        ];
        assert_eq!(write_keys(&at, &ids).unwrap(), 2);
        let text = std::fs::read_to_string(&at).unwrap();
        assert_eq!(text, "5\t\"a\"\n9\t\"a\"\n7\t\"b\\\"\"\n");
        std::fs::remove_file(at).unwrap();
    }
}
