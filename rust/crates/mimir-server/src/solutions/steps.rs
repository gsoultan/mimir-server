// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! A solution's steps, kept as JSON (internal/store's `SolutionSteps`), as
//! the API sends them: Go's `resultProto`, `rulesProto`, `conditionsProto`,
//! `sayProto` and `scheduleProto`. Read as Go's encoding/json reads them:
//! a value of the wrong type is left empty and the rest still read.

use mimir_api::mimir::v1 as pb;
use serde_json::Value;

pub fn s(v: &Value, k: &str) -> String {
    v[k].as_str().unwrap_or("").to_owned()
}

fn b(v: &Value, k: &str) -> bool {
    v[k].as_bool().unwrap_or(false)
}

fn f(v: &Value, k: &str) -> f64 {
    v[k].as_f64().unwrap_or(0.0)
}

/// A Go `int` given to the API as an `int32`, which wraps as Go's does.
#[allow(clippy::cast_possible_truncation)]
fn int32_of(x: &Value) -> i32 {
    x.as_i64().unwrap_or(0) as i32
}

fn i(v: &Value, k: &str) -> i32 {
    int32_of(&v[k])
}

/// The elements of a JSON array field; none when it isn't one.
pub fn arr<'a>(v: &'a Value, k: &str) -> &'a [Value] {
    v[k].as_array().map(Vec::as_slice).unwrap_or(&[])
}

fn strs(v: &Value, k: &str) -> Vec<String> {
    arr(v, k)
        .iter()
        .map(|x| x.as_str().unwrap_or("").to_owned())
        .collect()
}

pub fn conditions(v: &Value, k: &str) -> Vec<pb::SolutionCondition> {
    arr(v, k)
        .iter()
        .map(|c| pb::SolutionCondition {
            column: s(c, "column"),
            op: s(c, "op"),
            value: s(c, "value"),
            value2: s(c, "value2"),
            value_column: s(c, "value_column"),
        })
        .collect()
}

fn rules(v: &Value, k: &str) -> Vec<pb::SolutionRule> {
    arr(v, k)
        .iter()
        .map(|r| pb::SolutionRule {
            label: s(r, "label"),
            column: s(r, "column"),
            op: s(r, "op"),
            value: s(r, "value"),
            math: s(r, "math"),
            when: conditions(r, "when"),
            r#match: s(r, "match"),
        })
        .collect()
}

pub fn combines(st: &Value) -> Vec<pb::SolutionCombine> {
    arr(st, "combines")
        .iter()
        .map(|c| pb::SolutionCombine {
            name: s(c, "name"),
            math: s(c, "math"),
            otherwise: s(c, "otherwise"),
            rules: rules(c, "rules"),
            kind: s(c, "kind"),
            otherwise_math: s(c, "otherwise_math"),
            replace: b(c, "replace"),
            when: conditions(c, "when"),
            r#match: s(c, "match"),
            pick: s(c, "pick"),
        })
        .collect()
}

pub fn joins(st: &Value) -> Vec<pb::SolutionJoin> {
    arr(st, "joins")
        .iter()
        .map(|j| pb::SolutionJoin {
            list: s(j, "list"),
            column: s(j, "column"),
            list_column: s(j, "list_column"),
            bring: strs(j, "bring"),
            several: s(j, "several"),
            none: s(j, "none"),
        })
        .collect()
}

pub fn adds(st: &Value) -> Vec<pb::SolutionAdd> {
    arr(st, "adds")
        .iter()
        .map(|a| pb::SolutionAdd {
            list: s(a, "list"),
            kind: s(a, "kind"),
        })
        .collect()
}

/// Go's `scheduleProto`: none when there is no schedule.
pub fn schedule(st: &Value) -> Option<pb::SolutionSchedule> {
    let sc = &st["schedule"];
    sc.as_object()?;
    Some(pb::SolutionSchedule {
        every: s(sc, "every"),
        at: s(sc, "at"),
        weekday: i(sc, "weekday"),
        time_zone: s(sc, "time_zone"),
        after: s(sc, "after"),
    })
}

/// Go's `resultProto`: a result without a shape is a table.
pub fn result(st: &Value) -> pb::SolutionResult {
    result_of(&st["result"])
}

/// The result `r` of a solution's steps: see [`result`].
pub fn result_of(r: &Value) -> pb::SolutionResult {
    let mut shape = s(r, "shape");
    if shape.is_empty() {
        shape = "table".to_owned();
    }
    pb::SolutionResult {
        shape,
        key: s(r, "key"),
        main: s(r, "main"),
        keep: strs(r, "keep"),
        by: s(r, "by"),
        ascending: b(r, "ascending"),
        top: i(r, "top"),
        group_by: s(r, "group_by"),
        sums: arr(r, "sums")
            .iter()
            .map(|m| pb::SolutionSum {
                name: s(m, "name"),
                how: s(m, "how"),
                column: s(m, "column"),
            })
            .collect(),
        rules: rules(r, "rules"),
        people: arr(r, "people")
            .iter()
            .map(|p| pb::SolutionPerson {
                name: s(p, "name"),
                r#match: s(p, "match"),
                limit: i(p, "limit"),
                off: strs(p, "off"),
                lat: f(p, "lat"),
                lon: f(p, "lon"),
                start: s(p, "start"),
                end: s(p, "end"),
            })
            .collect(),
        match_column: s(r, "match_column"),
        start: s(r, "start"),
        days: i(r, "days"),
        weekdays: arr(r, "weekdays").iter().map(int32_of).collect(),
        per_day: i(r, "per_day"),
        item: s(r, "item"),
        date: s(r, "date"),
        every: s(r, "every"),
        ahead: i(r, "ahead"),
        value: s(r, "value"),
        count: i(r, "count"),
        using: strs(r, "using"),
        people_list: s(r, "people_list"),
        people_name: s(r, "people_name"),
        people_match: s(r, "people_match"),
        people_lat: s(r, "people_lat"),
        people_lon: s(r, "people_lon"),
        people_start: s(r, "people_start"),
        people_end: s(r, "people_end"),
        people_limit: s(r, "people_limit"),
        days_off_list: s(r, "days_off_list"),
        days_off_person: s(r, "days_off_person"),
        days_off_date: s(r, "days_off_date"),
        days_off_end: s(r, "days_off_end"),
        must: s(r, "must"),
        route: b(r, "route"),
        lat: s(r, "lat"),
        lon: s(r, "lon"),
        minutes: i(r, "minutes"),
        minutes_column: s(r, "minutes_column"),
        opens: s(r, "opens"),
        closes: s(r, "closes"),
        speed_kmh: f(r, "speed_kmh"),
        road_factor: f(r, "road_factor"),
        cap_column: s(r, "cap_column"),
        cap_value: s(r, "cap_value"),
        cap_per_day: i(r, "cap_per_day"),
        people_from_rows: b(r, "people_from_rows"),
        ignore_company_days_off: b(r, "ignore_company_days_off"),
        from_list: s(r, "from_list"),
        from_key: s(r, "from_key"),
        from_amount: s(r, "from_amount"),
        same: s(r, "same"),
        near_km: s(r, "near_km"),
        keep_owned: b(r, "keep_owned"),
        min_share: i(r, "min_share"),
        say: arr(r, "say")
            .iter()
            .map(|l| pb::SolutionSay {
                what: s(l, "what"),
                op: s(l, "op"),
                value: f(l, "value"),
                text: s(l, "text"),
            })
            .collect(),
        reorder_item: s(r, "reorder_item"),
        reorder_by: s(r, "reorder_by"),
        reorder_top: i(r, "reorder_top"),
        key_name: s(r, "key_name"),
        item_name: s(r, "item_name"),
    }
}

/// A question as stored, without the name of what answers it. Go's
/// `SolutionQuestion` read into the API's.
pub fn question(q: &Value) -> pb::SolutionQuestion {
    let matches = q["matches"]
        .as_object()
        .map(|m| {
            m.iter()
                .map(|(k, v)| (k.clone(), v.as_str().unwrap_or("").to_owned()))
                .collect()
        })
        .unwrap_or_default();
    pb::SolutionQuestion {
        model_id: s(q, "model_id"),
        solution_id: s(q, "solution_id"),
        forecast_id: s(q, "forecast_id"),
        label: s(q, "label"),
        matches,
        only_when: conditions(q, "only_when"),
        r#match: s(q, "match"),
        ..pb::SolutionQuestion::default()
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::panic)]
mod tests {
    use super::*;

    #[test]
    fn reads_steps_as_go_does() {
        let st: Value = serde_json::from_str(
            r#"{"result":{"top":"3","days":5,"weekdays":[1,2.5,3],"say":[{"what":"x","value":2}]},
                "schedule":{"every":"day","weekday":2},
                "joins":[{"list":"l","bring":["a",1]},"odd"],
                "combines":{"not":"a list"}}"#,
        )
        .unwrap();
        let r = result(&st);
        // A wrong type is left empty; the rest is read.
        assert_eq!(r.shape, "table");
        assert_eq!(r.top, 0);
        assert_eq!(r.days, 5);
        assert_eq!(r.weekdays, [1, 0, 3]);
        assert_eq!(r.say[0].value, 2.0);
        assert_eq!(schedule(&st).unwrap().weekday, 2);
        let j = joins(&st);
        assert_eq!(j.len(), 2);
        assert_eq!(j[0].bring, ["a", ""]);
        assert_eq!(j[1].list, "");
        assert!(combines(&st).is_empty());
        assert!(schedule(&serde_json::json!({"schedule": null})).is_none());
    }
}
