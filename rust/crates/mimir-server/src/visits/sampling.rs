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
use super::partners::Fallback;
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

/// The tables a history reads by a query, as CSV.
#[derive(Default)]
pub struct Queried {
    /// By log.
    pub logs: Vec<Option<Vec<u8>>>,
    pub details: Option<Vec<u8>>,
}

impl Visits {
    /// Reads a query and keeps the rows `plan` picks; or gives the
    /// database's reason why not. Go's `sample.Fetch`.
    async fn sample(
        &self,
        to: Fallback<'_>,
        src: Source<'_>,
        query: &str,
        plan: Plan,
    ) -> Result<Told<Table>> {
        let ours = self.db.url().and_then(own::OwnDatabase::new);
        let (who, when) = (plan.columns.who.clone(), plan.columns.when.clone());
        let mut kept = Sampling {
            plan: Some(plan),
            sampler: None,
            columns: Vec::new(),
        };
        let (own, wait) = (ours.as_ref(), source::TIMEOUT);
        match fetch::each(src.driver, src.dsn, own, query, 2, wait, &mut kept).await {
            Ok(_) => {}
            Err(source::Failure::Bad(msg)) => return Ok(Err(msg)),
            Err(source::Failure::TimedOut) => return Ok(Err("context deadline exceeded".into())),
            Err(source::Failure::NotHere(why)) => {
                return Err(to.pass(&format!(
                    "Reading this database isn't served here yet ({why})."
                )))
            }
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
        to: Fallback<'_>,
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
            match self.sample(to, src, q, plan).await? {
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

    /// Go's `sampleHistory`: the tables of `spec` that come from a query,
    /// lined up so every one keeps the same ids and the same time. The
    /// error is a table's place, -1 for the details, and why its query
    /// gave no rows.
    pub(super) async fn sample_history(
        &self,
        to: Fallback<'_>,
        src: Source<'_>,
        spec: &Spec,
    ) -> Result<std::result::Result<Queried, (i64, String)>> {
        let k = sampled_by(spec);
        let mut at = Vec::new();
        let mut tables = Vec::new();
        for (i, q) in queries(spec) {
            let when = usize::try_from(i)
                .ok()
                .and_then(|i| spec.logs.get(i))
                .map_or("", |l| &l.when);
            let plan = Plan {
                max: MAX_ROWS,
                memory: datasets::sample::memory(),
                columns: Columns {
                    who: spec.who_at(i, k),
                    when: when.to_owned(),
                    ..Columns::default()
                },
                ..Plan::default()
            };
            match self.sample(to, src, &q, plan).await? {
                Ok(t) => {
                    at.push(i);
                    tables.push(t);
                }
                Err(why) => return Ok(Err((i, why))),
            }
        }
        let mut out = Queried {
            logs: vec![None; spec.logs.len()],
            details: None,
        };
        let lined = files::aside(move || line_up(tables)).await;
        for (i, (b, _)) in at.into_iter().zip(lined) {
            match usize::try_from(i).ok().and_then(|i| out.logs.get_mut(i)) {
                Some(log) => *log = Some(b),
                None => out.details = Some(b),
            }
        }
        Ok(Ok(out))
    }
}

/// Go's `sampledBy`: which of a history's id columns its tables are
/// sampled by, the first that every table read by a query has.
fn sampled_by(spec: &Spec) -> usize {
    for k in 0..spec.who().len() {
        let mut all = spec
            .details
            .as_ref()
            .is_none_or(|d| d.query.is_empty() || !spec.who_at(-1, k).is_empty());
        for (i, l) in spec.logs.iter().enumerate() {
            all = all && (l.query.is_empty() || !spec.who_at(i as i64, k).is_empty());
        }
        if all {
            return k;
        }
    }
    0
}

/// The queries of a spec, logs first and then the details (as -1), in
/// the order Go samples them.
pub fn queries(spec: &Spec) -> Vec<(i64, String)> {
    let mut out: Vec<(i64, String)> = spec
        .logs
        .iter()
        .enumerate()
        .filter(|(_, l)| !l.query.is_empty())
        .map(|(i, l)| (i as i64, l.query.clone()))
        .collect();
    if let Some(d) = spec.details.as_ref().filter(|d| !d.query.is_empty()) {
        out.push((-1, d.query.clone()));
    }
    out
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
    fn says_what_was_kept_only_when_not_all_was() {
        let all = report(sample::ALL, 5, 5, "");
        assert_eq!(sampled(&[&all, &all]), None);
        let cut = report(sample::RECENT, 90, 60, "2026-03-01");
        let got = sampled(&[&all, &cut]).unwrap();
        assert_eq!((got.seen, got.kept, got.capped), (95, 65, false));
        assert_eq!(got.from, "2026-03-01");
    }
}
