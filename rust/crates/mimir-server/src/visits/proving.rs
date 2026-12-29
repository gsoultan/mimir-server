// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! `GetVisitForecastProof`: how a forecast did on the latest weeks, which
//! its models never learned from, and which columns it leans on, as
//! internal/api's visitproof.go works it out. The answer is kept with the
//! forecast until its models change or someone asks again.

use std::collections::HashMap;
use std::sync::Arc;

use chrono::{DateTime, Utc};
use kakarot::{Ctx, Error, Result};
use mimir_api::mimir::v1 as pb;
use mimir_store as tables;
use mimir_visits::plan::{expected, Answer, Fields, Ranker};
use mimir_visits::proof::{asked, auc, prove, shuffled, BackRow, Check, PROOF_WINDOW};
use mimir_visits::teach::{float_json, DAYS_OFF_COLUMNS, PROMO_COLUMNS};
use serde_json::{json, Map, Value};
use stormbreaker::driver::postgres::AsyncPgDb;

use super::making::{ranker, Ready, CHUNK};
use super::partners::{Fallback, Partners};
use super::reading::order_delay;
use super::records::capital;
use super::service::{caller, jf, js, Visits};
use super::teaching::cant;
use super::{example, store};
use crate::accounts::service::timestamp;
use crate::auth::internal;
use crate::files;

/// Go's `maxLeanRows`: the most rows shuffled for each column, so a check
/// stays quick.
const MAX_LEAN_ROWS: usize = 1500;

/// How far a forecast's ranking falls when columns are shuffled between
/// customers.
#[derive(Default)]
struct Leans {
    columns: Vec<(String, f64)>,
    /// The promo columns, and the days-off ones, shuffled together; none
    /// when the model doesn't read them.
    promos: Option<f64>,
    days_off: Option<f64>,
}

/// How a forecast's models did, or why that can't be told.
type Proved = std::result::Result<(Check, Leans), String>;

/// A model and how its answers are read.
struct Asked<'a> {
    partners: &'a Partners,
    db: &'a AsyncPgDb,
    model: &'a tables::MlModel,
    ranker: Ranker,
}

impl Asked<'_> {
    /// Its answers about rows known this well.
    async fn about(&self, rows: Vec<HashMap<String, String>>) -> Vec<Option<Answer>> {
        let mut out = Vec::with_capacity(rows.len());
        let mut rows = rows.into_iter();
        loop {
            let questions: Vec<Fields> = rows
                .by_ref()
                .take(CHUNK)
                .map(|r| self.ranker.question(r, PROOF_WINDOW))
                .collect();
            if questions.is_empty() {
                return out;
            }
            let end = out.len() + questions.len();
            out.extend(self.partners.ask(self.db, &self.model.id, &questions).await);
            out.resize(end, None);
        }
    }

    /// The chance it gives each row; 0 where it can't answer.
    async fn chances(&self, rows: Vec<HashMap<String, String>>) -> Vec<f64> {
        self.about(rows)
            .await
            .iter()
            .map(|a| {
                a.as_ref()
                    .and_then(|a| self.ranker.chance(a, PROOF_WINDOW))
                    .unwrap_or(0.0)
            })
            .collect()
    }
}

/// A spread of the rows, about [`MAX_LEAN_ROWS`] at most, with their chances.
fn spread(rows: &[BackRow], chance: &[f64]) -> (Vec<BackRow>, Vec<f64>) {
    if rows.len() <= MAX_LEAN_ROWS {
        return (rows.to_vec(), chance.to_vec());
    }
    let step = rows.len() as f64 / MAX_LEAN_ROWS as f64;
    let mut out = (Vec::new(), Vec::new());
    let mut at = 0.0;
    while let (Some(r), Some(&c)) = (rows.get(at as usize), chance.get(at as usize)) {
        out.0.push(r.clone());
        out.1.push(c);
        at += step;
    }
    out
}

/// Which columns the ranking leans on: one at a time, then the promos and
/// the days off together.
async fn lean(chance: &Asked<'_>, some: Vec<BackRow>, given: &[f64]) -> Leans {
    let base = auc(&some, given);
    let some = Arc::new(some);
    let drop = async |ks: Vec<usize>| {
        let rows = some.clone();
        let moved = files::aside(move || shuffled(&rows, &ks)).await;
        (base - auc(&some, &chance.chances(moved).await)).max(0.0)
    };
    let columns = some.first().map(|r| r.features.columns());
    let read: Vec<(usize, String)> = columns
        .unwrap_or_default()
        .into_iter()
        .enumerate()
        .filter(|(_, c)| chance.ranker.reads(c))
        .collect();
    let among = |names: &[&str]| -> Vec<usize> {
        read.iter()
            .filter(|(_, c)| names.contains(&c.as_str()))
            .map(|(k, _)| *k)
            .collect()
    };
    let (promos, days_off) = (among(&PROMO_COLUMNS), among(&DAYS_OFF_COLUMNS));
    let mut out = Leans::default();
    for (k, column) in &read {
        out.columns.push((column.clone(), drop(vec![*k]).await));
    }
    if !promos.is_empty() {
        out.promos = Some(drop(promos).await);
    }
    if !days_off.is_empty() {
        out.days_off = Some(drop(days_off).await);
    }
    out
}

/// A forecast's proof as it is kept, checked anew: what `now` says in place
/// of the last check, its teachings as they were.
fn kept(proof: &Value, model: &str, now: &Proved) -> Value {
    let mut out = match proof {
        Value::Object(o) => o.clone(),
        _ => Map::new(),
    };
    for k in ["check", "leans", "problem", "days_off", "days_off_drop"] {
        out.remove(k);
    }
    out.insert("model_id".into(), model.into());
    let mut set = |yes: &str, drop: &str, by: Option<f64>| {
        if let Some(by) = by {
            out.insert(yes.into(), true.into());
            out.insert(drop.into(), float_json(by));
        }
    };
    let (check, leans) = match now {
        Err(why) => {
            out.insert("problem".into(), why.as_str().into());
            return Value::Object(out);
        }
        Ok(p) => p,
    };
    set("promos", "promo_drop", leans.promos);
    set("days_off", "days_off_drop", leans.days_off);
    out.insert("check".into(), check.to_json());
    let columns = leans
        .columns
        .iter()
        .map(|(c, d)| json!({"column": c, "drop": float_json(*d)}));
    out.insert("leans".into(), columns.collect());
    Value::Object(out)
}

fn i32_of(n: i64) -> i32 {
    i32::try_from(n).unwrap_or(i32::MAX)
}

/// Go's `proofProto`: a kept proof as people see it.
fn proof_proto(p: &Value) -> pb::VisitForecastProof {
    let list = |k: &str| p[k].as_array().map_or(&[][..], Vec::as_slice);
    let mut out = pb::VisitForecastProof {
        problem: js(p, "problem"),
        window_days: i32_of(PROOF_WINDOW),
        promos: p["promos"] == true,
        promo_drop: jf(p, "promo_drop"),
        days_off: p["days_off"] == true,
        days_off_drop: jf(p, "days_off_drop"),
        leans: list("leans")
            .iter()
            .map(|l| pb::ProofLean {
                column: js(l, "column"),
                drop: jf(l, "drop"),
            })
            .collect(),
        teachings: list("teachings").iter().map(teaching_proto).collect(),
        ..pb::VisitForecastProof::default()
    };
    if p["check"].is_object() {
        with_check(&mut out, Check::from_json(&p["check"]));
    }
    out
}

fn with_check(out: &mut pb::VisitForecastProof, c: Check) {
    out.from = c.from;
    out.to = c.to;
    out.rows = i32_of(c.rows);
    out.ordered = i32_of(c.ordered);
    out.sales = c.sales;
    out.rate = c.rate;
    out.auc = c.auc;
    out.gain = c
        .gain
        .into_iter()
        .map(|g| pb::ProofGain {
            share: g.share,
            orders: g.orders,
            sales: g.sales,
            overdue: g.overdue,
            overdue_sales: g.overdue_sales,
        })
        .collect();
    out.calibration = c
        .calibration
        .into_iter()
        .map(|b| pb::ProofBin {
            from: b.from,
            to: b.to,
            customers: i32_of(b.customers),
            given: b.given,
            ordered: b.ordered,
        })
        .collect();
    out.sizes = c
        .sizes
        .into_iter()
        .map(|z| pb::ProofSize {
            name: z.name,
            orders: i32_of(z.orders),
            real: z.real,
            off: z.off,
        })
        .collect();
    out.points = c
        .points
        .into_iter()
        .map(|(guess, real)| pb::ProofPoint { guess, real })
        .collect();
}

/// Go's `teachingsProto` on one teaching.
fn teaching_proto(t: &Value) -> pb::VisitForecastTeaching {
    let time = t["time"]
        .as_str()
        .and_then(|s| DateTime::parse_from_rfc3339(s).ok());
    pb::VisitForecastTeaching {
        time: time.map(|t| timestamp(t.with_timezone(&Utc))),
        chance_score: jf(t, "chance"),
        chance_baseline: jf(t, "baseline"),
        amount_mae: jf(t, "amount_mae"),
        examples: t["examples"].as_i64().unwrap_or(0),
    }
}

impl Visits {
    /// Go's `GetVisitForecastProof`.
    pub(super) async fn get_visit_forecast_proof(
        &self,
        ctx: Ctx,
        req: pb::GetVisitForecastProofRequest,
    ) -> Result<pb::GetVisitForecastProofResponse> {
        let p = caller(&ctx)?;
        let db = self.db().await?;
        let fc = self.forecast_for(&db, p, &req.id).await?;
        if !fc.question.is_empty() {
            let why = format!(
                "{} is one model; its scores are on its training run.",
                fc.name
            );
            return Err(cant(why));
        }
        let partners = self.partners(Fallback::Go(&ctx))?;
        let id = fc.id.clone();
        let ready = self
            .ready(Fallback::Go(&ctx), &db, fc)
            .await?
            .map_err(cant)?;
        let fc = self.read_again(&db, &id).await?;
        self.note_teaching(&db, &fc).await;
        let fc = self.read_again(&db, &id).await?;
        let known = js(&fc.proof, "model_id") == fc.chance_model_id
            && (fc.proof["check"].is_object() || !js(&fc.proof, "problem").is_empty());
        let proof = if known && !req.again {
            fc.proof
        } else {
            let customs = crate::datasets::store::customs(&db).await?;
            let read = |m: &tables::MlModel| {
                ranker(m, &customs).map_err(|e| internal("visit forecast proof", e))
            };
            let by = [read(&ready.chance)?, read(&ready.amount)?];
            let delay = order_delay(&fc.findings);
            let now = prove_ready((&partners, &db), ready, by, delay).await?;
            let proof = kept(&fc.proof, &fc.chance_model_id, &now);
            if !store::set_forecast_proof(&db, &id, proof.clone()).await? {
                return Err(internal("visit forecast proof", "store: not found"));
            }
            proof
        };
        Ok(pb::GetVisitForecastProofResponse {
            proof: Some(proof_proto(&proof)),
        })
    }
}

/// Go's `prove`: the forecast's models asked about the latest weeks.
async fn prove_ready(
    (partners, db): (&Partners, &AsyncPgDb),
    ready: Ready,
    [chance, amount]: [Ranker; 2],
    delay: i64,
) -> Result<Proved, Error> {
    let (h, today) = (ready.history.clone(), example::today());
    let rows = match files::aside(move || h.backtest(today, delay)).await {
        Ok(rows) => Arc::new(rows),
        Err(e) => return Ok(Err(capital(&e) + ".")),
    };
    let chance = Asked {
        partners,
        db,
        model: &ready.chance,
        ranker: chance,
    };
    let amount = Asked {
        partners,
        db,
        model: &ready.amount,
        ranker: amount,
    };
    let told = rows.clone();
    let questions = files::aside(move || told.iter().map(asked).collect::<Vec<_>>()).await;
    let chances = chance.chances(questions.clone()).await;
    let amounts: Vec<f64> = amount
        .about(questions)
        .await
        .iter()
        .zip(rows.iter())
        .map(|(a, r)| {
            // What they usually order, where it doesn't say.
            a.as_ref()
                .and_then(expected)
                .filter(|v| *v > 0.0)
                .unwrap_or(r.features.avg_amount)
        })
        .collect();
    let (some, given) = spread(&rows, &chances);
    let check = files::aside(move || prove(&rows, &chances, &amounts)).await;
    Ok(Ok((check, lean(&chance, some, &given).await)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_new_check_keeps_the_teachings_and_the_promos() {
        let before = json!({
            "model_id": "old", "problem": "Too little.", "days_off": true, "days_off_drop": 0.5,
            "promos": true, "promo_drop": 0.1, "teachings": [{"model_id": "old"}],
        });
        let why = Err("Still too little.".to_owned());
        let now = kept(&before, "new", &why);
        assert_eq!(
            now,
            json!({
                "model_id": "new", "problem": "Still too little.",
                "promos": true, "promo_drop": 0.1, "teachings": [{"model_id": "old"}],
            })
        );
        let leans = Leans {
            columns: vec![("due".into(), 0.25)],
            promos: None,
            days_off: Some(0.0),
        };
        let now = kept(&now, "new", &Ok((Check::default(), leans)));
        assert_eq!(now["problem"], Value::Null);
        assert_eq!(now["leans"], json!([{"column": "due", "drop": 0.25}]));
        assert_eq!(now["days_off"], json!(true));
        let shown = proof_proto(&now);
        assert_eq!(shown.leans.len(), 1);
        assert_eq!(shown.window_days, 7);
        assert!(shown.promos && shown.days_off);
    }

    #[test]
    fn a_long_list_is_spread_over_all_its_rows() {
        let rows: Vec<BackRow> = (0..4000)
            .map(|i| BackRow {
                day: i,
                ..BackRow::default()
            })
            .collect();
        let chance: Vec<f64> = (0..4000).map(f64::from).collect();
        let (some, given) = spread(&rows, &chance);
        // Go adds the steps up too, and comes out one over.
        assert!(some.len() == 1501 && given.len() == 1501);
        assert_eq!(some.last().map(|r| r.day), Some(3999));
        assert_eq!(given.last(), Some(&3999.0));
    }
}
