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
    if !spec.logs.is_empty() {
        out.columns = spec.columns();
        out.answer = spec.answer_column();
    }
    out
}
