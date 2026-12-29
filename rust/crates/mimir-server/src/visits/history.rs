// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! What a model from a history is taught by, as the API shows it: Go's
//! `history.Spec` as kept on the forecast row, its defaults
//! (`Normal`), the id columns (`Who`, `WhoAt`), the columns it makes
//! (`Columns`, `AnswerColumn`) and the columns each table is read for
//! (internal/api's `historyColumns`).

use serde_json::Value;

use mimir_api::mimir::v1 as pb;

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Log {
    pub name: String,
    pub who: String,
    pub also: Vec<String>,
    pub when: String,
    pub query: String,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Cond {
    pub column: String,
    pub value: String,
    pub not: bool,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Measure {
    pub log: i64,
    pub agg: String,
    pub column: String,
    pub from: String,
    pub r#where: Option<Cond>,
    pub name: String,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Keep {
    pub log: i64,
    pub column: String,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Details {
    pub who: String,
    pub also: Vec<String>,
    pub columns: Vec<String>,
    pub query: String,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Question {
    pub kind: String,
    pub log: i64,
    pub column: String,
    pub r#where: Option<Cond>,
    pub none: bool,
    pub ahead: i64,
    pub name: String,
    /// Go's calendar window (`Question.Period`, `Count`, `Skip`, `Rest`):
    /// carried through for now; "" keeps `ahead` days.
    pub period: String,
    pub count: i64,
    pub skip: i64,
    pub rest: bool,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Look {
    pub recent: i64,
    pub longer: i64,
    pub usual: i64,
}

/// Go's `history.Spec`.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Spec {
    pub logs: Vec<Log>,
    pub measures: Vec<Measure>,
    pub keep: Vec<Keep>,
    pub details: Option<Details>,
    pub question: Question,
    pub look: Look,
    /// Go's `Months`: only the last that many months of rows; 0 all.
    pub months: i64,
    /// Go's `Reads`: `Plainly` (1) for tables put in plain form first.
    pub reads: i64,
}

// The kinds of question and of measure.
const YES_NO: &str = "yes_no";
const NUMBER: &str = "number";
const MANY: &str = "count";
const COUNT: &str = "count";
const SUM: &str = "sum";

fn s(v: &Value, k: &str) -> String {
    v[k].as_str().unwrap_or("").to_owned()
}

fn n(v: &Value, k: &str) -> i64 {
    v[k].as_i64().unwrap_or(0)
}

fn strs(v: &Value) -> Vec<String> {
    v.as_array()
        .map(|a| {
            a.iter()
                .filter_map(|x| x.as_str().map(str::to_owned))
                .collect()
        })
        .unwrap_or_default()
}

fn cond(v: &Value) -> Option<Cond> {
    v.is_object().then(|| Cond {
        column: s(v, "column"),
        value: s(v, "value"),
        not: v["not"].as_bool().unwrap_or(false),
    })
}

fn each<T>(v: &Value, f: impl Fn(&Value) -> T) -> Vec<T> {
    v.as_array()
        .map(|a| a.iter().map(f).collect())
        .unwrap_or_default()
}

impl Spec {
    /// Go's `specOf`: the spec kept as JSON, with its defaults.
    pub fn of(v: &Value) -> Spec {
        let d = &v["details"];
        let q = &v["question"];
        Spec {
            logs: each(&v["logs"], |l| Log {
                name: s(l, "name"),
                who: s(l, "who"),
                also: strs(&l["also"]),
                when: s(l, "when"),
                query: s(l, "query"),
            }),
            measures: each(&v["measures"], |m| Measure {
                log: n(m, "log"),
                agg: s(m, "agg"),
                column: s(m, "column"),
                from: s(m, "from"),
                r#where: cond(&m["where"]),
                name: s(m, "name"),
            }),
            keep: each(&v["keep"], |k| Keep {
                log: n(k, "log"),
                column: s(k, "column"),
            }),
            details: d.is_object().then(|| Details {
                who: s(d, "who"),
                also: strs(&d["also"]),
                columns: strs(&d["columns"]),
                query: s(d, "query"),
            }),
            question: Question {
                kind: s(q, "kind"),
                log: n(q, "log"),
                column: s(q, "column"),
                r#where: cond(&q["where"]),
                none: q["none"].as_bool().unwrap_or(false),
                ahead: n(q, "ahead"),
                name: s(q, "name"),
                period: s(q, "period"),
                count: n(q, "count"),
                skip: n(q, "skip"),
                rest: q["rest"].as_bool().unwrap_or(false),
            },
            look: Look {
                recent: n(&v["look"], "recent"),
                longer: n(&v["look"], "longer"),
                usual: n(&v["look"], "usual"),
            },
            months: n(v, "months"),
            reads: n(v, "reads"),
        }
        .normal()
    }

    /// Go's `historySpecOf`: the spec a request gives, trimmed, with its
    /// defaults.
    pub fn from_proto(p: Option<&pb::HistorySpec>) -> Spec {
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

    /// Go's `Normal`: looking back 30, 90 and 365 days, answering for the
    /// next 30, unless said otherwise.
    pub fn normal(mut self) -> Spec {
        let or = |v: i64, d: i64| if v == 0 { d } else { v };
        self.look.recent = or(self.look.recent, 30);
        self.look.longer = or(self.look.longer, 90);
        self.look.usual = or(self.look.usual, 365);
        self.question.ahead = or(self.question.ahead, 30);
        self
    }

    /// Go's `Who`: the main log's id columns.
    pub fn who(&self) -> Vec<String> {
        self.logs
            .first()
            .map(|l| who_columns(&l.who, &l.also))
            .unwrap_or_default()
    }

    /// Go's `WhoAt`: the column of log i (-1 the details table) holding
    /// the k-th of `who`, "" when it has none.
    pub fn who_at(&self, i: i64, k: usize) -> String {
        let cols = if i >= 0 {
            usize::try_from(i)
                .ok()
                .and_then(|i| self.logs.get(i))
                .map(|l| who_columns(&l.who, &l.also))
                .unwrap_or_default()
        } else {
            self.details
                .as_ref()
                .map(|d| who_columns(&d.who, &d.also))
                .unwrap_or_default()
        };
        cols.get(k).cloned().unwrap_or_default()
    }

    pub fn log_name(&self, i: i64) -> String {
        if let Some(l) = usize::try_from(i).ok().and_then(|i| self.logs.get(i)) {
            if !l.name.trim().is_empty() {
                return slug(&l.name);
            }
        }
        if i == 0 {
            "rows".into()
        } else {
            format!("rows_{}", i + 1)
        }
    }

    fn base(&self, m: &Measure) -> String {
        if !m.name.trim().is_empty() {
            return slug(&m.name);
        }
        let mut col = slug(&m.column);
        if !m.from.is_empty() {
            col = format!("days_{}_to_{col}", slug(&m.from));
        }
        let mut b = match m.agg.as_str() {
            COUNT => self.log_name(m.log),
            SUM => col,
            agg => format!("{agg}_{col}"),
        };
        if let Some(w) = &m.r#where {
            let mut v = slug(&w.value);
            if w.not {
                v = format!("not_{v}");
            }
            b = format!("{b}_{v}");
        }
        b
    }

    fn trended(&self, i: i64) -> Option<&Measure> {
        self.measures
            .iter()
            .find(|m| m.log == i && (m.agg == COUNT || m.agg == SUM && m.from.is_empty()))
    }

    /// Go's `Columns`: the columns an id is described by, in order.
    pub fn columns(&self) -> Vec<String> {
        let s = self.clone().normal();
        let l = &s.look;
        let mut cols = Vec::new();
        for m in &s.measures {
            let b = s.base(m);
            cols.push(format!("{b}_last_{}d", l.recent));
            cols.push(format!("{b}_last_{}d", l.longer));
        }
        for i in 0..s.logs.len() as i64 {
            if let Some(m) = s.trended(i) {
                cols.push(format!("{}_trend_{}d", s.base(m), l.longer));
            }
        }
        for i in 0..s.logs.len() as i64 {
            let r = one(&s.log_name(i));
            cols.push(format!("days_since_last_{r}"));
            cols.push(format!("avg_days_between_{r}"));
        }
        cols.push(format!("days_since_first_{}", one(&s.log_name(0))));
        for k in &s.keep {
            cols.push(slug(&k.column));
        }
        if let Some(d) = &s.details {
            for c in &d.columns {
                cols.push(slug(c));
            }
        }
        cols
    }

    /// Go's `AnswerColumn`.
    pub fn answer_column(&self) -> String {
        let s = self.clone().normal();
        let q = &s.question;
        if !q.name.trim().is_empty() {
            return slug(&q.name);
        }
        let mut b = match q.kind.as_str() {
            NUMBER => slug(&q.column),
            MANY => s.log_name(q.log),
            _ => one(&s.log_name(q.log)),
        };
        if let Some(w) = &q.r#where {
            let mut v = slug(&w.value);
            if w.not {
                v = format!("not_{v}");
            }
            b = format!("{b}_{v}");
        }
        if q.kind == YES_NO && q.none {
            b = format!("no_{b}");
        }
        format!("{b}_next_{}d", q.ahead)
    }

    /// internal/api's `historyColumns`: the columns the spec reads from
    /// log i, or from the details table when i is -1.
    pub fn read_columns(&self, i: i64) -> Vec<String> {
        let mut out: Vec<String> = Vec::new();
        let mut add = |names: &[&str]| {
            for n in names {
                if !n.is_empty() && !out.iter().any(|o| o == n) {
                    out.push((*n).to_owned());
                }
            }
        };
        for k in 0..self.who().len() {
            add(&[&self.who_at(i, k)]);
        }
        if i < 0 {
            if let Some(d) = &self.details {
                let cols: Vec<&str> = d.columns.iter().map(String::as_str).collect();
                add(&cols);
            }
            return out;
        }
        if let Some(l) = usize::try_from(i).ok().and_then(|i| self.logs.get(i)) {
            add(&[&l.when]);
        }
        for m in &self.measures {
            if m.log == i {
                add(&[&m.column, &m.from]);
                if let Some(c) = &m.r#where {
                    add(&[&c.column]);
                }
            }
        }
        for k in &self.keep {
            if k.log == i {
                add(&[&k.column]);
            }
        }
        let q = &self.question;
        if q.log == i {
            add(&[&q.column]);
            if let Some(c) = &q.r#where {
                add(&[&c.column]);
            }
        }
        out
    }

    /// Go's `historySpecProto`.
    pub fn proto(&self) -> pb::HistorySpec {
        let cond = |c: &Option<Cond>| {
            c.as_ref().map(|c| pb::HistoryCond {
                column: c.column.clone(),
                value: c.value.clone(),
                not: c.not,
            })
        };
        let q = &self.question;
        pb::HistorySpec {
            recent_days: i32(self.look.recent),
            longer_days: i32(self.look.longer),
            usual_days: i32(self.look.usual),
            logs: self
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
            measures: self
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
            keep: self
                .keep
                .iter()
                .map(|k| pb::HistoryKeep {
                    log: i32(k.log),
                    column: k.column.clone(),
                })
                .collect(),
            details: self.details.as_ref().map(|d| pb::HistoryDetails {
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
}

fn i32(v: i64) -> i32 {
    i32::try_from(v).unwrap_or(if v < 0 { i32::MIN } else { i32::MAX })
}

/// Go's `whoColumns`: who and also, each trimmed.
pub fn who_columns(who: &str, also: &[String]) -> Vec<String> {
    std::iter::once(who)
        .chain(also.iter().map(String::as_str))
        .map(|c| c.trim().to_owned())
        .collect()
}

/// Go's `slug`: lower case, runs of anything but a-z and 0-9 as one _,
/// none at the ends; "rows" when nothing is left.
pub fn slug(s: &str) -> String {
    let mut out = String::new();
    let mut gap = false;
    for c in s.trim().to_lowercase().chars() {
        if c.is_ascii_lowercase() || c.is_ascii_digit() {
            if gap && !out.is_empty() {
                out.push('_');
            }
            gap = false;
            out.push(c);
        } else {
            gap = true;
        }
    }
    if out.is_empty() {
        "rows".into()
    } else {
        out
    }
}

/// Go's `one`: the singular of a plural name, roughly.
fn one(s: &str) -> String {
    let n = s.len();
    if s.ends_with("ies") && n > 4 {
        return format!("{}y", s.get(..n - 3).unwrap_or(""));
    }
    if s.ends_with("ss") {
        return s.to_owned();
    }
    if s.ends_with('s') && n > 3 {
        return s.get(..n - 1).unwrap_or("").to_owned();
    }
    s.to_owned()
}

/// Go's `historyFindingsProto`, from the findings as kept.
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
        fixes: each(&f["Fixes"], |x| pb::HistoryFix {
            kind: s(x, "kind"),
            days: i32(n(x, "days")),
            dates: i32(n(x, "dates")),
        }),
        problem: s(f, "Problem"),
        examples: n(f, "examples"),
        dates: i32(n(f, "dates")),
        step_days: i32(n(f, "step")),
        happened: f["happened"].as_f64().unwrap_or(0.0),
        leaks: strs(&f["leaks"]),
        ..pb::HistoryFindings::default()
    };
    if !spec.logs.is_empty() {
        out.columns = spec.columns();
        out.answer = spec.answer_column();
    }
    out
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::panic)]
mod tests {
    use super::*;

    #[test]
    fn slugs_as_go_does() {
        assert_eq!(slug(" Total Amount (IDR) "), "total_amount_idr");
        assert_eq!(slug("__x__"), "x");
        assert_eq!(slug("!!"), "rows");
        assert_eq!(slug("Désember"), "d_sember");
        assert_eq!(one("invoices"), "invoice");
        assert_eq!(one("companies"), "company");
        assert_eq!(one("class"), "class");
        assert_eq!(one("bus"), "bus");
    }

    #[test]
    fn names_the_columns_as_go_does() {
        let v: Value = serde_json::from_str(
            r#"{"logs":[{"name":"invoices","who":"customer_id","when":"date","query":"select 1"},
                {"name":"visits","who":"cust","when":"day"}],
               "measures":[{"log":0,"agg":"count"},{"log":0,"agg":"sum","column":"Amount"},
                {"log":1,"agg":"avg","column":"minutes","where":{"column":"kind","value":"Cold call","not":true}}],
               "keep":[{"log":0,"column":"Segment"}],
               "details":{"who":"id","columns":["City","size"]},
               "question":{"kind":"yes_no","log":0,"none":true},"look":{"recent":0,"longer":60,"usual":0}}"#,
        )
        .unwrap();
        let s = Spec::of(&v);
        assert_eq!(
            s.look,
            Look {
                recent: 30,
                longer: 60,
                usual: 365
            }
        );
        assert_eq!(
            s.columns(),
            vec![
                "invoices_last_30d",
                "invoices_last_60d",
                "amount_last_30d",
                "amount_last_60d",
                "avg_minutes_not_cold_call_last_30d",
                "avg_minutes_not_cold_call_last_60d",
                "invoices_trend_60d",
                "days_since_last_invoice",
                "avg_days_between_invoice",
                "days_since_last_visit",
                "avg_days_between_visit",
                "days_since_first_invoice",
                "segment",
                "city",
                "size",
            ]
        );
        assert_eq!(s.answer_column(), "no_invoice_next_30d");
        assert_eq!(
            s.read_columns(0),
            vec!["customer_id", "date", "Amount", "Segment"]
        );
        assert_eq!(s.read_columns(1), vec!["cust", "day", "minutes", "kind"]);
        assert_eq!(s.read_columns(-1), vec!["id", "City", "size"]);
    }
}
