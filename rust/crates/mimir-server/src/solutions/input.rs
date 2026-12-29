// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.


//! A request's steps as they are kept: Go's `conditionsOf`,
//! `solutionRulesOf` and `resultOf` (solutionsbuilt.go), as the JSON of
//! the store's `SolutionSteps`: a field left empty isn't written.
//! `steps.rs` reads it back.

use mimir_api::mimir::v1 as pb;
use serde_json::{Map, Value};

/// A JSON object being made, as Go's `omitempty` writes one.
#[derive(Default)]
pub struct Object(Map<String, Value>);

impl Object {
    /// A field written even when it is empty.
    pub fn always(mut self, k: &str, v: impl Into<Value>) -> Object {
        self.0.insert(k.to_owned(), v.into());
        self
    }

    fn unless(self, empty: bool, k: &str, v: impl Into<Value>) -> Object {
        if empty {
            self
        } else {
            self.always(k, v)
        }
    }

    /// Text, without the space around it.
    pub fn text(self, k: &str, v: &str) -> Object {
        let v = v.trim();
        self.unless(v.is_empty(), k, v)
    }

    /// Text as it is.
    fn exact(self, k: &str, v: &str) -> Object {
        self.unless(v.is_empty(), k, v)
    }

    pub fn int(self, k: &str, v: i32) -> Object {
        self.unless(v == 0, k, v)
    }

    fn num(self, k: &str, v: f64) -> Object {
        self.unless(v == 0.0, k, v)
    }

    pub fn flag(self, k: &str, v: bool) -> Object {
        self.unless(!v, k, v)
    }

    pub fn list(self, k: &str, v: Vec<Value>) -> Object {
        self.unless(v.is_empty(), k, v)
    }

    /// The words of a list, trimmed, without the empty ones.
    fn words(self, k: &str, v: &[String]) -> Object {
        self.list(k, trim(v))
    }

    pub fn done(self) -> Value {
        Value::Object(self.0)
    }
}

/// Words trimmed, without the empty ones.
pub fn trim(v: &[String]) -> Vec<Value> {
    v.iter()
        .map(|s| s.trim())
        .filter(|s| !s.is_empty())
        .map(Value::from)
        .collect()
}

pub fn conditions(v: &[pb::SolutionCondition]) -> Vec<Value> {
    v.iter()
        .map(|c| {
            Object::default()
                .always("column", c.column.trim())
                .always("op", c.op.trim())
                .text("value", &c.value)
                .text("value2", &c.value2)
                .text("value_column", &c.value_column)
                .done()
        })
        .collect()
}

fn rules(v: &[pb::SolutionRule]) -> Vec<Value> {
    v.iter()
        .map(|r| {
            Object::default()
                .always("label", r.label.trim())
                .text("column", &r.column)
                .exact("op", &r.op)
                .text("value", &r.value)
                .text("math", &r.math)
                .list("when", conditions(&r.when))
                .text("match", &r.r#match)
                .done()
        })
        .collect()
}

/// A step that puts answers together; its name is checked by the caller.
pub fn combine(c: &pb::SolutionCombine) -> Value {
    Object::default()
        .text("kind", &c.kind)
        .always("name", c.name.trim())
        .text("math", &c.math)
        .list("rules", rules(&c.rules))
        .text("otherwise", &c.otherwise)
        .text("otherwise_math", &c.otherwise_math)
        .flag("replace", c.replace)
        .list("when", conditions(&c.when))
        .text("match", &c.r#match)
        .text("pick", &c.pick)
        .done()
}

pub fn join(j: &pb::SolutionJoin) -> Value {
    // Go writes a list of nothing as null.
    let bring = trim(&j.bring);
    let bring = if bring.is_empty() {
        Value::Null
    } else {
        bring.into()
    };
    Object::default()
        .always("list", j.list.trim())
        .text("column", &j.column)
        .text("list_column", &j.list_column)
        .always("bring", bring)
        .text("several", &j.several)
        .text("none", &j.none)
        .done()
}

/// A question and the ids of what answers it, which the caller checked.
pub fn question(q: &pb::SolutionQuestion) -> Value {
    let matches: Map<String, Value> = q
        .matches
        .iter()
        .map(|(k, v)| (k.trim(), v.trim()))
        .filter(|(k, v)| !k.is_empty() && !v.is_empty())
        .map(|(k, v)| (k.to_owned(), v.into()))
        .collect();
    Object::default()
        .exact("model_id", &q.model_id)
        .exact("solution_id", &q.solution_id)
        .exact("forecast_id", &q.forecast_id)
        .always("label", q.label.trim())
        .unless(matches.is_empty(), "matches", matches)
        .list("only_when", conditions(&q.only_when))
        .text("match", &q.r#match)
        .done()
}

fn person(p: &pb::SolutionPerson) -> Value {
    Object::default()
        .always("name", p.name.trim())
        .text("match", &p.r#match)
        .int("limit", p.limit)
        .words("off", &p.off)
        .num("lat", p.lat)
        .num("lon", p.lon)
        .text("start", &p.start)
        .text("end", &p.end)
        .done()
}

fn say(l: &pb::SolutionSay) -> Option<Value> {
    let text = l.text.trim();
    (!text.is_empty()).then(|| {
        Object::default()
            .always("what", l.what.trim())
            .text("op", &l.op)
            .num("value", l.value)
            .always("text", text)
            .done()
    })
}

/// A result's settings. Go's `resultOf`.
pub fn result(r: &pb::SolutionResult) -> Value {
    let sums = r.sums.iter().map(|m| {
        Object::default()
            .always("name", m.name.trim())
            .always("how", m.how.as_str())
            .text("column", &m.column)
            .done()
    });
    let shape = match r.shape.trim() {
        "table" => "",
        s => s,
    };
    Object::default()
        .text("shape", shape)
        .text("key", &r.key)
        .text("main", &r.main)
        .words("keep", &r.keep)
        .text("by", &r.by)
        .flag("ascending", r.ascending)
        .int("top", r.top)
        .text("group_by", &r.group_by)
        .list("sums", sums.collect())
        .list("rules", rules(&r.rules))
        .list("people", r.people.iter().map(person).collect())
        .text("match_column", &r.match_column)
        .text("start", &r.start)
        .int("days", r.days)
        .list("weekdays", r.weekdays.iter().map(|d| (*d).into()).collect())
        .int("per_day", r.per_day)
        .text("item", &r.item)
        .text("from_list", &r.from_list)
        .text("from_key", &r.from_key)
        .text("from_amount", &r.from_amount)
        .text("same", &r.same)
        .text("near_km", &r.near_km)
        .flag("keep_owned", r.keep_owned)
        .int("min_share", r.min_share)
        .list("say", r.say.iter().filter_map(say).collect())
        .text("reorder_item", &r.reorder_item)
        .text("reorder_by", &r.reorder_by)
        .int("reorder_top", r.reorder_top)
        .text("key_name", &r.key_name)
        .text("item_name", &r.item_name)
        .text("date", &r.date)
        .text("every", &r.every)
        .int("ahead", r.ahead)
        .text("value", &r.value)
        .int("count", r.count)
        .words("using", &r.using)
        .text("people_list", &r.people_list)
        .text("people_name", &r.people_name)
        .text("people_match", &r.people_match)
        .text("people_lat", &r.people_lat)
        .text("people_lon", &r.people_lon)
        .text("people_start", &r.people_start)
        .text("people_end", &r.people_end)
        .text("people_limit", &r.people_limit)
        .flag("people_from_rows", r.people_from_rows)
        .flag("ignore_company_days_off", r.ignore_company_days_off)
        .text("days_off_list", &r.days_off_list)
        .text("days_off_person", &r.days_off_person)
        .text("days_off_date", &r.days_off_date)
        .text("days_off_end", &r.days_off_end)
        .text("must", &r.must)
        .flag("route", r.route)
        .text("lat", &r.lat)
        .text("lon", &r.lon)
        .int("minutes", r.minutes)
        .text("minutes_column", &r.minutes_column)
        .text("opens", &r.opens)
        .text("closes", &r.closes)
        .num("speed_kmh", r.speed_kmh)
        .num("road_factor", r.road_factor)
        .text("cap_column", &r.cap_column)
        .text("cap_value", &r.cap_value)
        .int("cap_per_day", r.cap_per_day)
        .done()
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::super::steps;
    use super::*;

    /// Every field of a kept result, none empty.
    const FULL: &str = r#"{"shape":"plan","key":"id","main":"Risk","keep":["a","b"],"by":"x",
        "ascending":true,"top":3,"group_by":"g","sums":[{"name":"n","how":"sum","column":"c"}],
        "rules":[{"label":"l","column":"c","op":"over","value":"1","math":"m",
            "when":[{"column":"c","op":"between","value":"1","value2":"2","value_column":"d"}],"match":"any"}],
        "people":[{"name":"Ana","match":"m","limit":4,"off":["2026-01-02"],"lat":1.5,"lon":-2.5,"start":"08:00","end":"17:00"}],
        "match_column":"mc","start":"2026-01-01","days":5,"weekdays":[1,0,3],"per_day":6,"item":"i",
        "from_list":"fl","from_key":"fk","from_amount":"fa","same":"s","near_km":"5","keep_owned":true,
        "min_share":80,"say":[{"what":"share","op":"under","value":3.5,"text":"t"}],
        "reorder_item":"ri","reorder_by":"rb","reorder_top":2,"key_name":"kn","item_name":"in",
        "date":"d","every":"week","ahead":4,"value":"v","count":3,"using":["u"],
        "people_list":"pl","people_name":"pn","people_match":"pm","people_lat":"pla","people_lon":"plo",
        "people_start":"ps","people_end":"pe","people_limit":"pli","people_from_rows":true,
        "ignore_company_days_off":true,"days_off_list":"dl","days_off_person":"dp","days_off_date":"dd",
        "days_off_end":"de","must":"mu","route":true,"lat":"la","lon":"lo","minutes":20,
        "minutes_column":"mi","opens":"o","closes":"cl","speed_kmh":40.5,"road_factor":1.2,
        "cap_column":"cc","cap_value":"cv","cap_per_day":2}"#;

    #[test]
    fn a_result_is_kept_as_it_was_sent() {
        let kept: Value = serde_json::from_str(FULL).unwrap();
        let st = serde_json::json!({ "result": kept });
        assert_eq!(result(&steps::result(&st)), kept);
        let none = result(&pb::SolutionResult {
            shape: " table ".into(),
            keep: vec![" ".into()],
            ..pb::SolutionResult::default()
        });
        assert_eq!(none, serde_json::json!({}));
    }

    #[test]
    fn steps_are_kept_as_they_were_sent() {
        let kept = serde_json::json!({
            "joins": [{"list": "L", "column": "c", "list_column": "lc", "bring": ["b"], "several": "sum", "none": "drop"},
                      {"list": "M", "bring": null}],
            "questions": [{"model_id": "m", "label": "Q", "matches": {"a": "b"},
                "only_when": [{"column": "c", "op": "over", "value": "1"}], "match": "none"}],
            "combines": [{"kind": "keep", "name": "K", "when": [{"column": "c", "op": "filled"}], "match": "any"},
                {"name": "N", "rules": [{"label": "x", "math": "1"}], "otherwise": "o",
                 "otherwise_math": "2", "replace": true, "pick": "p"}],
        });
        let joins: Vec<Value> = steps::joins(&kept).iter().map(join).collect();
        assert_eq!(kept["joins"], Value::from(joins));
        let combines: Vec<Value> = steps::combines(&kept).iter().map(combine).collect();
        assert_eq!(kept["combines"], Value::from(combines));
        let mut q = steps::question(&kept["questions"][0]);
        assert_eq!(kept["questions"][0], question(&q));
        q.label = " Q ".into();
        q.matches.insert(" d ".into(), " ".into());
        assert_eq!(kept["questions"][0], question(&q));
    }
}
