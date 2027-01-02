// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! Queries read for a forecast or a history: every row when they fit,
//! else the ones internal/sample picks to stand for them, the tables of
//! one history lined up afterwards. Go's `fetchOrders`, `fetchSample` and
//! `sampleHistory`.
//!
//! A table keeps at most [`MAX_ROWS`] rows in memory, however many its
//! query gives, and rows are worked through away from the core.

use kakarot::Result;
use mimir_visits::forecast::Sampled;
use mimir_visits::sample::{self, Columns, Part, Plan, Report, Sampler};

use super::forecast::{order_columns, visit_columns};
use super::history::Spec;
use super::places::{self, read_of, Opened, Read};
use super::service::Visits;
use crate::connections::{fetch, own, source};
use crate::datasets;
use crate::files;

/// Go's `training.MaxRows`: the most rows a query keeps.
pub const MAX_ROWS: usize = 1_000_000;
/// A query's rows as they were kept.
pub struct Table {
    pub columns: Vec<String>,
    pub rows: Vec<Vec<String>>,
    pub report: Report,
    /// The columns it was sampled by, "" for none.
    pub who: String,
    pub when: String,
}

/// Where a query is run.
#[derive(Clone, Copy)]
pub struct Source<'a> {
    pub driver: &'a str,
    pub dsn: &'a str,
}

/// An answer, or for people why there is none.
pub type Told<T> = std::result::Result<T, String>;

/// A forecast's tables as CSV.
pub struct Orders {
    pub orders: Vec<u8>,
    pub visits: Vec<u8>,
    /// What was kept, when it isn't every row.
    pub sampled: Option<Sampled>,
}

/// Hands a query's rows to a sampler, which works away from the core.
struct Sampling {
    plan: Option<Plan>,
    sampler: Option<Sampler>,
    columns: Vec<String>,
}

impl fetch::Sink for Sampling {
    fn begin(&mut self, columns: Vec<String>) {
        let plan = self.plan.take().unwrap_or_default();
        self.sampler = Some(Sampler::new(columns.clone(), plan));
        self.columns = columns;
    }

    fn room(&self) -> usize {
        match &self.sampler {
            Some(s) if !s.full() => fetch::BATCH_ROWS,
            _ => 0,
        }
    }

    async fn add(&mut self, rows: Vec<Vec<String>>) {
        let Some(mut sampler) = self.sampler.take() else {
            return;
        };
        let cells = rows.len() * self.columns.len();
        let taken = files::work(cells * 16, move || {
            for row in rows {
                if sampler.full() {
                    break;
                }
                sampler.add(row);
            }
            sampler
        });
        self.sampler = Some(taken.await);
    }
}

/// Lines up tables that were sampled one by one, and writes each as CSV.
fn line_up(mut tables: Vec<Table>) -> Vec<(Vec<u8>, Report)> {
    let mut parts: Vec<Part> = tables
        .iter_mut()
        .map(|t| Part {
            columns: &t.columns,
            rows: &mut t.rows,
            report: &mut t.report,
            who: &t.who,
            when: &t.when,
        })
        .collect();
    sample::align(&mut parts, sample::SEED);
    tables
        .into_iter()
        .map(|t| {
            let b = crate::csv::write_all(&t.columns, &t.rows).into_bytes();
            (b, t.report)
        })
        .collect()
}

/// What was kept of a forecast's tables; none when it was every row.
fn sampled(reports: &[&Report]) -> Option<Sampled> {
    let cut: Vec<_> = reports
        .iter()
        .filter(|r| r.method != sample::ALL || r.capped)
        .collect();
    if cut.is_empty() {
        return None;
    }
    Some(Sampled {
        seen: reports.iter().map(|r| r.seen).sum(),
        kept: reports.iter().map(|r| r.kept).sum(),
        from: cut.iter().map(|r| r.from.clone()).max().unwrap_or_default(),
        capped: cut.iter().any(|r| r.capped),
    })
}

/// The tables a history reads other than from an upload, as CSV.
#[derive(Default)]
pub struct Queried {
    /// By log.
    pub logs: Vec<Option<Vec<u8>>>,
    pub details: Option<Vec<u8>>,
    /// The bytes of them read whole, from storage or saved data.
    pub whole: usize,
}

impl Queried {
    /// Keeps table i's rows, -1 the details'.
    fn put(&mut self, i: i64, b: Vec<u8>) {
        match usize::try_from(i).ok().and_then(|i| self.logs.get_mut(i)) {
            Some(log) => *log = Some(b),
            None => self.details = Some(b),
        }
    }
}

impl Visits {
    /// Reads a query and keeps the rows `plan` picks; or gives the
    /// database's reason why not. Go's `sample.Fetch`.
    async fn sample(&self, src: Source<'_>, query: &str, plan: Plan) -> Result<Told<Table>> {
        let ours = self.db.url().and_then(own::OwnDatabase::new);
        let (who, when) = (plan.columns.who.clone(), plan.columns.when.clone());
        let mut kept = Sampling {
            plan: Some(plan),
            sampler: None,
            columns: Vec::new(),
        };
        let (own, wait) = (ours.as_ref(), source::TIMEOUT);
        if let Err(why) = fetch::each(src.driver, src.dsn, own, query, 2, wait, &mut kept).await {
            return Ok(Err(why.of_query()));
        }
        let Sampling {
            sampler, columns, ..
        } = kept;
        let (rows, report) = match sampler {
            Some(s) => files::aside(move || s.done()).await,
            None => Default::default(),
        };
        Ok(Ok(Table {
            columns,
            rows,
            report,
            who,
            when,
        }))
    }

    /// Go's `fetchOrders`: the orders, and the visits when `vq` is set. Of
    /// more rows than training takes the newest are kept, of every
    /// customer, and both tables start on the same day.
    pub(super) async fn fetch_orders(
        &self,
        src: Source<'_>,
        oq: &str,
        vq: &str,
    ) -> Result<Told<Orders>> {
        type Named = fn(&[String]) -> (String, String);
        let mut tables = Vec::with_capacity(2);
        let queries = [(oq, order_columns as Named), (vq, visit_columns as Named)];
        for (i, (q, named)) in queries.into_iter().enumerate() {
            if i > 0 && q.is_empty() {
                continue;
            }
            let plan = Plan {
                max: MAX_ROWS,
                newest: true,
                decide: Some(Box::new(move |cols, _| {
                    let (who, when) = named(cols);
                    Columns {
                        who,
                        when,
                        ..Columns::default()
                    }
                })),
                ..Plan::default()
            };
            match self.sample(src, q, plan).await? {
                Ok(mut t) => {
                    (t.who, t.when) = named(&t.columns);
                    tables.push(t);
                }
                Err(why) => return Ok(Err(why)),
            }
        }
        Ok(Ok(files::aside(move || {
            let mut out = line_up(tables);
            let sampled = sampled(&out.iter().map(|(_, r)| r).collect::<Vec<_>>());
            let visits = if out.len() > 1 { out.pop() } else { None };
            Orders {
                orders: out.pop().map(|t| t.0).unwrap_or_default(),
                visits: visits.map(|t| t.0).unwrap_or_default(),
                sampled,
            }
        })
        .await))
    }

    /// Go's `sampleHistory`, for lists that come from anywhere: the tables
    /// of `spec` that aren't uploads. Those read by a query, on `shared` or
    /// on a saved connection of `team`'s of their own, are lined up so
    /// every one keeps the same ids and the same time, sharing the memory
    /// four tables had; files in storage and saved data are read whole,
    /// within [`places::MAX_TOTAL_BYTES`] together.
    pub(super) async fn sample_history(
        &self,
        shared: Option<Source<'_>>,
        team: &str,
        spec: &Spec,
    ) -> Result<std::result::Result<Queried, Missed>> {
        let mut out = Queried {
            logs: vec![None; spec.logs.len()],
            details: None,
            whole: 0,
        };
        let mut asked: Vec<(i64, &str, Opened)> = Vec::new();
        let mut saved: Vec<(i64, &str)> = Vec::new();
        let opens = places::tables(spec)
            .into_iter()
            .any(|i| matches!(read_of(spec, i), Read::Own { .. } | Read::Saved(_)));
        let db = if opens { Some(self.db().await?) } else { None };
        for i in places::tables(spec) {
            let what = places::what(spec, i);
            match read_of(spec, i) {
                Read::Upload => {}
                Read::Shared(q) => {
                    let Some(src) = shared else {
                        return Ok(Err(Missed::Said("Pick the database to read from.".into())));
                    };
                    let (driver, dsn) = (src.driver.to_owned(), src.dsn.to_owned());
                    asked.push((i, q, Opened::Query { driver, dsn }));
                }
                Read::Own {
                    connection_id,
                    query,
                } => {
                    let Some(db) = db.as_ref() else { continue };
                    match self.open_place(db, team, &what, connection_id).await? {
                        Ok(opened) => asked.push((i, query, opened)),
                        Err(why) => return Ok(Err(Missed::Said(why))),
                    }
                }
                Read::Saved(id) => saved.push((i, id)),
            }
        }
        for (i, id) in saved {
            let Some(db) = db.as_ref() else { continue };
            let room = places::MAX_TOTAL_BYTES.saturating_sub(out.whole);
            let what = places::what(spec, i);
            match self.saved_rows(db, team, &what, id, room).await? {
                Ok(b) => {
                    out.whole += b.len();
                    out.put(i, b);
                }
                Err(why) => return Ok(Err(Missed::Said(why))),
            }
        }
        drop(db);
        let by_query = asked
            .iter()
            .filter(|(_, _, o)| matches!(o, Opened::Query { .. }))
            .count();
        let memory = shared_memory(datasets::sample::memory(), by_query);
        let k = sampled_by(spec);
        let mut at = Vec::new();
        let mut tables = Vec::new();
        for (i, q, opened) in asked {
            let (driver, dsn) = match &opened {
                Opened::Query { driver, dsn } => (driver.as_str(), dsn.as_str()),
                Opened::Storage(conn) => {
                    let room = places::MAX_TOTAL_BYTES.saturating_sub(out.whole);
                    match places::storage_rows(conn, q, room).await {
                        Ok(b) => {
                            out.whole += b.len();
                            out.put(i, b);
                            continue;
                        }
                        Err(why) => return Ok(Err(Missed::Query(i, why))),
                    }
                }
            };
            let when = usize::try_from(i)
                .ok()
                .and_then(|i| spec.logs.get(i))
                .map_or("", |l| &l.when);
            let plan = Plan {
                max: MAX_ROWS,
                memory,
                columns: Columns {
                    who: spec.who_at(i, k),
                    when: when.to_owned(),
                    ..Columns::default()
                },
                ..Plan::default()
            };
            match self.sample(Source { driver, dsn }, q, plan).await? {
                Ok(t) => {
                    at.push(i);
                    tables.push(t);
                }
                Err(why) => return Ok(Err(Missed::Query(i, why))),
            }
        }
        let lined = files::aside(move || line_up(tables)).await;
        for (i, (b, _)) in at.into_iter().zip(lined) {
            out.put(i, b);
        }
        Ok(Ok(out))
    }
}

/// Why a history's tables couldn't be read.
#[derive(Debug, PartialEq)]
pub enum Missed {
    /// Table i's query (-1 the details') gave no rows, for this reason.
    Query(i64, String),
    /// A sentence saying what is wrong.
    Said(String),
}

impl Missed {
    /// What is wrong, for people: a query's reason as the database gives
    /// it, as Go told it.
    pub fn told(self) -> String {
        match self {
            Missed::Query(_, why) | Missed::Said(why) => why,
        }
    }
}

/// The memory each of `n` tables read by a query is sampled by: four of them
/// share out the memory there is as before, and more share it between them,
/// so more lists need no more memory.
pub fn shared_memory(memory: i64, n: usize) -> i64 {
    let n = i64::try_from(n.max(places::SHARED_BY)).unwrap_or(i64::MAX);
    let four = i64::try_from(places::SHARED_BY).unwrap_or(1);
    memory.saturating_mul(four) / n
}

/// Go's `sampledBy`: which of a history's id columns its tables are
/// sampled by, the first that every table read by a query has.
fn sampled_by(spec: &Spec) -> usize {
    for k in 0..spec.who().len() {
        let mut all = spec
            .details
            .as_ref()
            .is_none_or(|_| !read_of(spec, -1).queries() || !spec.who_at(-1, k).is_empty());
        for i in 0..spec.logs.len() as i64 {
            all = all && (!read_of(spec, i).queries() || !spec.who_at(i, k).is_empty());
        }
        if all {
            return k;
        }
    }
    0
}

/// The queries of a spec that run on the request's or the model's own
/// connection, logs first and then the details (as -1), in the order Go
/// samples them. Lists with a place of their own aren't among them.
pub fn queries(spec: &Spec) -> Vec<(i64, String)> {
    places::tables(spec)
        .into_iter()
        .filter_map(|i| match read_of(spec, i) {
            Read::Shared(q) => Some((i, q.to_owned())),
            _ => None,
        })
        .collect()
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    fn report(method: &str, seen: i64, kept: i64, from: &str) -> Report {
        Report {
            method: method.into(),
            seen,
            kept,
            from: from.into(),
            ..Report::default()
        }
    }

    #[test]
    fn more_lists_share_the_memory_of_four() {
        assert_eq!(shared_memory(8000, 0), 8000);
        assert_eq!(shared_memory(8000, 3), 8000);
        assert_eq!(shared_memory(8000, 4), 8000);
        assert_eq!(shared_memory(8000, 8), 4000);
        assert_eq!(shared_memory(8000, 20), 1600);
        assert_eq!(shared_memory(0, 20), 0);
    }

    #[test]
    fn says_what_was_kept_only_when_not_all_was() {
        let all = report(sample::ALL, 5, 5, "");
        assert_eq!(sampled(&[&all, &all]), None);
        let cut = report(sample::RECENT, 90, 60, "2026-03-01");
        let got = sampled(&[&all, &cut]).unwrap();
        assert_eq!((got.seen, got.kept, got.capped), (95, 65, false));
        assert_eq!(got.from, "2026-03-01");
    }
}
