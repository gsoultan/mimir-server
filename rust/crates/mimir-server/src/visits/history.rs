// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! What a model from a history is taught by, between the API and the spec kept
//! with it.

use serde_json::Value;

use mimir_api::mimir::v1 as pb;
pub use mimir_visits::history::*;

fn i32(v: i64) -> i32 {
    i32::try_from(v).unwrap_or(if v < 0 { i32::MIN } else { i32::MAX })
}

/// Where a table comes from, as a request says, trimmed.
pub fn place_of(p: Option<&pb::HistorySource>) -> Place {
    p.map(|p| Place {
        connection_id: p.connection_id.trim().to_owned(),
        dataset_id: p.dataset_id.trim().to_owned(),
    })
    .unwrap_or_default()
}

/// Where a table comes from, as people are shown it.
pub fn place_proto(p: &Place) -> Option<pb::HistorySource> {
    (!p.is_empty()).then(|| pb::HistorySource {
        connection_id: p.connection_id.clone(),
        dataset_id: p.dataset_id.clone(),
    })
}

/// The spec a request gives, trimmed, with its defaults.
pub fn spec_from_proto(p: Option<&pb::HistorySpec>) -> Spec {
    let d = pb::HistorySpec::default();
    let p = p.unwrap_or(&d);
    let cond = |c: &Option<pb::HistoryCond>| {
        c.as_ref()
            .filter(|c| !c.column.trim().is_empty())
            .map(|c| Cond {
                column: c.column.trim().to_owned(),
                value: c.value.clone(),
                not: c.not,
            })
    };
    let q = p.question.clone().unwrap_or_default();
    Spec {
        logs: p
            .logs
            .iter()
            .map(|l| Log {
                name: l.name.trim().to_owned(),
                who: l.who.trim().to_owned(),
                also: l.also.clone(),
                when: l.when.trim().to_owned(),
                query: l.query.trim().to_owned(),
                from: place_of(l.from.as_ref()),
            })
            .collect(),
        measures: p
            .measures
            .iter()
            .map(|m| Measure {
                log: i64::from(m.log),
                agg: m.agg.clone(),
                column: m.column.trim().to_owned(),
                from: m.from.trim().to_owned(),
                r#where: cond(&m.r#where),
                name: m.name.trim().to_owned(),
            })
            .collect(),
        keep: p
            .keep
            .iter()
            .map(|k| Keep {
                log: i64::from(k.log),
                column: k.column.trim().to_owned(),
            })
            .collect(),
        details: p
            .details
            .as_ref()
            .filter(|d| !d.who.is_empty() || !d.also.is_empty() || !d.columns.is_empty())
            .map(|d| Details {
                who: d.who.trim().to_owned(),
                also: d.also.clone(),
                columns: d.columns.clone(),
                query: d.query.trim().to_owned(),
                from: place_of(d.from.as_ref()),
            }),
        question: Question {
            kind: q.kind.clone(),
            log: i64::from(q.log),
            column: q.column.trim().to_owned(),
            r#where: cond(&q.r#where),
            none: q.none,
            ahead: i64::from(q.ahead_days),
            name: q.name.trim().to_owned(),
            period: q.period.clone(),
            count: i64::from(q.count),
            skip: i64::from(q.skip),
            rest: q.rest,
        },
        look: Look {
            recent: i64::from(p.recent_days),
            longer: i64::from(p.longer_days),
            usual: i64::from(p.usual_days),
        },
        months: 0,
        reads: 0,
    }
    .normal()
}

pub fn spec_proto(spec: &Spec) -> pb::HistorySpec {
    let cond = |c: &Option<Cond>| {
        c.as_ref().map(|c| pb::HistoryCond {
            column: c.column.clone(),
            value: c.value.clone(),
            not: c.not,
        })
    };
    let q = &spec.question;
    pb::HistorySpec {
        recent_days: i32(spec.look.recent),
        longer_days: i32(spec.look.longer),
        usual_days: i32(spec.look.usual),
        logs: spec
            .logs
            .iter()
            .map(|l| pb::HistoryLog {
                name: l.name.clone(),
                who: l.who.clone(),
                also: l.also.clone(),
                when: l.when.clone(),
                query: l.query.clone(),
                from: place_proto(&l.from),
            })
            .collect(),
        measures: spec
            .measures
            .iter()
            .map(|m| pb::HistoryMeasure {
                log: i32(m.log),
                agg: m.agg.clone(),
                column: m.column.clone(),
                from: m.from.clone(),
                r#where: cond(&m.r#where),
                name: m.name.clone(),
            })
            .collect(),
        keep: spec
            .keep
            .iter()
            .map(|k| pb::HistoryKeep {
                log: i32(k.log),
                column: k.column.clone(),
            })
            .collect(),
        details: spec.details.as_ref().map(|d| pb::HistoryDetails {
            who: d.who.clone(),
            also: d.also.clone(),
            columns: d.columns.clone(),
            query: d.query.clone(),
            from: place_proto(&d.from),
        }),
        question: Some(pb::HistoryQuestion {
            kind: q.kind.clone(),
            log: i32(q.log),
            column: q.column.clone(),
            r#where: cond(&q.r#where),
            none: q.none,
            ahead_days: i32(q.ahead),
            name: q.name.clone(),
            period: q.period.clone(),
            count: i32(q.count),
            skip: i32(q.skip),
            rest: q.rest,
        }),
    }
}

fn s(v: &Value, k: &str) -> String {
    v[k].as_str().unwrap_or("").to_owned()
}

fn n(v: &Value, k: &str) -> i64 {
    v[k].as_i64().unwrap_or(0)
}

/// From the findings as kept.
pub fn findings_proto(f: &Value, spec: &Spec) -> pb::HistoryFindings {
    let ints = |k: &str| -> Vec<i32> {
        f[k].as_array()
            .map(|a| a.iter().map(|x| i32(x.as_i64().unwrap_or(0))).collect())
            .unwrap_or_default()
    };
    let mut out = pb::HistoryFindings {
        from: s(f, "From"),
        to: s(f, "To"),
        days: i32(n(f, "Days")),
        entities: i32(n(f, "Entities")),
        rows: ints("Rows"),
        skipped: ints("Skipped"),
        detail_rows: i32(n(f, "DetailRows")),
        need_days: i32(n(f, "NeedDays")),
        ready_on: s(f, "ReadyOn"),
        fixes: f["Fixes"]
            .as_array()
            .map(|a| {
                a.iter()
                    .map(|x| pb::HistoryFix {
                        kind: s(x, "kind"),
                        days: i32(n(x, "days")),
                        dates: i32(n(x, "dates")),
                    })
                    .collect()
            })
            .unwrap_or_default(),
        problem: s(f, "Problem"),
        examples: n(f, "examples"),
        dates: i32(n(f, "dates")),
        step_days: i32(n(f, "step")),
        happened: f["happened"].as_f64().unwrap_or(0.0),
        leaks: f["leaks"]
            .as_array()
            .map(|a| {
                a.iter()
                    .filter_map(|x| x.as_str().map(str::to_owned))
                    .collect()
            })
            .unwrap_or_default(),
        ..pb::HistoryFindings::default()
    };
    out.newest = f["Newest"]
        .as_array()
        .map(|a| {
            a.iter()
                .map(|x| x.as_str().unwrap_or("").to_owned())
                .collect()
        })
        .unwrap_or_default();
    lists_proto(&mut out, spec);
    out
}

/// The columns of findings, which list each comes from, and the lists that
/// fell behind.
pub fn lists_proto(out: &mut pb::HistoryFindings, spec: &Spec) {
    if spec.logs.is_empty() {
        return;
    }
    out.columns = spec.columns();
    out.answer = spec.answer_column();
    if spec.logs.len() > 1 {
        out.column_lists = spec.column_lists().into_iter().map(i32).collect();
        out.stale_lists = stale(&out.newest, spec.clone().normal().look.recent);
    }
}

/// The lists whose newest row is more than `recent` days behind the newest
/// row of all: they may have stopped being filled.
pub fn stale(newest: &[String], recent: i64) -> Vec<i32> {
    let days: Vec<Option<i64>> = newest
        .iter()
        .map(|d| crate::settings::daysoff::parse_day(d.trim()))
        .collect();
    let Some(last) = days.iter().flatten().max().copied() else {
        return Vec::new();
    };
    days.iter()
        .enumerate()
        .filter(|(_, d)| d.is_none_or(|d| last - d > recent))
        .map(|(i, _)| i32(i as i64))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_list_that_fell_behind_is_named() {
        let d = |s: &[&str]| s.iter().map(|&x| x.to_owned()).collect::<Vec<_>>();
        assert_eq!(
            stale(&d(&["2026-05-01", "2026-04-20", "2026-01-01", ""]), 30),
            vec![2, 3]
        );
        assert_eq!(
            stale(&d(&["2026-05-01", "2026-05-01"]), 30),
            Vec::<i32>::new()
        );
        assert_eq!(stale(&d(&["", ""]), 30), Vec::<i32>::new());
        assert_eq!(stale(&[], 30), Vec::<i32>::new());
    }
}
