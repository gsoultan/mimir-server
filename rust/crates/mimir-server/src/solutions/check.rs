// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! What each column of a list holds, and how models, solutions and order
//! forecasts fit it.

use std::collections::HashMap;

use kakarot::{Code, Ctx, Result};
use mimir_api::mimir::v1 as pb;

use super::cond::{parse_date, parse_number, truth};
use super::plan::{self, Source, Stop, Want};
use super::service::Solutions;
use super::shared::Call;
use crate::auth::internal;
use crate::datasets::store as datasets;
use crate::files;
use crate::rows::Held;
use crate::scorings::models::{self, caller, invalid};

const COLUMN_SAMPLE: usize = 2000;
/// What a cell counts for when a sample is looked through, in bytes.
const CELL: usize = 8;
const COLUMN_VALUES: usize = 30;
pub(super) const TRY_ROWS: usize = 20;

/// Why rows without a header can't be read.
pub(super) const NO_HEADER: &str = "The rows can't be read: send a CSV with a header row.";

/// Go's `min` and `max` of floats: a NaN wins, and -0 is below 0.
fn go_min(a: f64, b: f64) -> f64 {
    if a.is_nan() || b.is_nan() {
        return f64::NAN;
    }
    if a == b {
        return if a.is_sign_negative() { a } else { b };
    }
    a.min(b)
}

fn go_max(a: f64, b: f64) -> f64 {
    if a.is_nan() || b.is_nan() {
        return f64::NAN;
    }
    if a == b {
        return if a.is_sign_negative() { b } else { a };
    }
    a.max(b)
}

/// What each column holds, from a sample of rows.
pub fn profile_columns(header: &[String], rows: &[Vec<String>]) -> Vec<pb::SolutionColumn> {
    let mut out = Vec::with_capacity(header.len());
    for (i, name) in header.iter().enumerate() {
        let mut counts: HashMap<&str, usize> = HashMap::new();
        let (mut numbers, mut dates, mut yesno, mut chance, mut filled) = (0, 0, 0, 0, 0);
        let (mut lo, mut hi) = (f64::INFINITY, f64::NEG_INFINITY);
        for r in rows {
            let Some(v) = r.get(i) else {
                continue;
            };
            let v = v.trim();
            if v.is_empty() {
                continue;
            }
            filled += 1;
            if counts.len() < 1000 {
                *counts.entry(v).or_insert(0) += 1;
            }
            if truth(v).is_some() && !v.bytes().all(|c| c.is_ascii_digit()) {
                yesno += 1;
            }
            if parse_date(v).is_some() {
                dates += 1;
                continue;
            }
            if let Some(n) = parse_number(v) {
                numbers += 1;
                lo = go_min(lo, n);
                hi = go_max(hi, n);
                let pct = v.ends_with('%');
                if ((0.0..=1.0).contains(&n) && (n != n.trunc() || pct)) || pct {
                    chance += 1;
                }
            }
        }
        #[allow(clippy::cast_possible_truncation, clippy::cast_possible_wrap)]
        let mut c = pb::SolutionColumn {
            name: name.clone(),
            kind: "words".into(),
            distinct: counts.len() as i32,
            ..pb::SolutionColumn::default()
        };
        if filled == 0 {
        } else if yesno == filled {
            c.kind = "yesno".into();
        } else if dates == filled {
            c.kind = "date".into();
        } else if numbers == filled {
            c.kind = "number".into();
            c.min = lo;
            c.max = hi;
            if chance > 0 && lo >= 0.0 && hi <= 1.0 {
                c.kind = "chance".into();
            }
        }
        if c.kind == "words" || c.kind == "yesno" {
            let mut vals: Vec<(&str, usize)> = counts.into_iter().collect();
            vals.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(b.0)));
            c.values = vals
                .into_iter()
                .take(COLUMN_VALUES)
                .map(|(v, _)| v.to_owned())
                .collect();
        }
        out.push(c);
    }
    out
}

impl Solutions {
    pub(super) async fn check(
        &self,
        ctx: Ctx,
        req: pb::CheckSolutionRequest,
    ) -> Result<pb::CheckSolutionResponse> {
        let p = caller(&ctx)?;
        if req.model_ids.len() + req.solution_ids.len() + req.forecast_ids.len() > 300 {
            return Err(invalid(
                "Check up to 300 models, solutions and forecasts at once.",
            ));
        }
        let given = self
            .request_rows(p, req.rows.unwrap_or_default(), &req.solution_id)
            .await?;
        let size = given.rows.len();
        let opened = files::work(size, move || Held::open(given.rows)).await;
        let (header, mut rows) = opened.ok_or_else(|| invalid(NO_HEADER))?;
        let count = rows.count().await;
        let sample = rows.page(COLUMN_SAMPLE).await;
        files::let_go(rows);
        let first = |n: usize| {
            let row = |r: &Vec<String>| pb::Row { values: r.clone() };
            sample.iter().take(n).map(row).collect()
        };
        let mut res = pb::CheckSolutionResponse {
            columns: header.clone(),
            rows: count,
            first: sample.first().cloned().unwrap_or_default(),
            sample: first(TRY_ROWS),
            ..pb::CheckSolutionResponse::default()
        };
        let size = header.len() * sample.len() * CELL;
        let (header, kinds) = files::work(size, move || {
            let kinds = profile_columns(&header, &sample);
            (header, kinds)
        })
        .await;
        res.kinds = kinds;
        let db = self.db().await?;
        let customs = datasets::customs(&db)
            .await
            .map_err(|e| internal("architectures", e))?;
        for id in &req.model_ids {
            match models::owned(&db, p, id).await {
                Ok(m) => res.fits.push(plan::fit_of(&m, &header, &customs)),
                Err(e) if e.is(Code::NOT_FOUND) => {}
                Err(e) => return Err(e),
            }
        }
        let mut src = Source::new(p.team());
        src.call = Call::columns();
        for id in &req.solution_ids {
            let Some(sol) = self.sub(&db, &mut src, id).await? else {
                continue;
            };
            let fit = loop {
                match src.fit_of_solution(&sol, &header, &req.solution_id) {
                    Ok(f) => break f,
                    Err(Stop::Need(want)) => self.load(&db, &mut src, want).await?,
                    Err(Stop::Failure(why)) => return Err(internal("plan", why)),
                }
            };
            res.fits.push(fit);
        }
        let visits = self.visits();
        for id in &req.forecast_ids {
            self.load(&db, &mut src, Want::Forecast(id.clone())).await?;
            let Some(fc) = src.forecasts.get(id).cloned().flatten() else {
                continue;
            };
            let fc = visits.settle(&db, fc).await;
            res.fits.push(plan::fit_of_forecast(&fc, &header));
        }
        Ok(res)
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::panic)]
mod tests {
    use super::*;

    fn rows(v: &[&[&str]]) -> Vec<Vec<String>> {
        v.iter()
            .map(|r| r.iter().map(|s| (*s).to_owned()).collect())
            .collect()
    }

    #[test]
    fn profiles_columns() {
        let header: Vec<String> = ["n", "p", "d", "y", "w", "e", "pct"]
            .iter()
            .map(|s| (*s).to_owned())
            .collect();
        let got = profile_columns(
            &header,
            &rows(&[
                &["1", "0.5", "2024-01-02", "yes", "b", "", "30%"],
                &["2,000", "0.25", "2024/01/03", "no", "a", " ", "5%"],
                &["3", "1", "2024-01-04 10:00", "Yes", "b"],
            ]),
        );
        let kinds: Vec<&str> = got.iter().map(|c| c.kind.as_str()).collect();
        assert_eq!(
            kinds,
            ["number", "chance", "date", "yesno", "words", "words", "chance"]
        );
        assert_eq!((got[0].min, got[0].max), (1.0, 2000.0));
        assert_eq!(got[3].values, ["Yes", "no", "yes"]);
        assert_eq!(got[4].values, ["b", "a"]);
        assert_eq!(got[4].distinct, 2);
        assert_eq!(got[5].distinct, 0);
        assert!(got[5].values.is_empty());
        assert_eq!((got[6].min, got[6].max), (0.05, 0.3));
    }

    #[test]
    fn least_and_most() {
        assert_eq!(go_min(f64::INFINITY, 2.0), 2.0);
        assert!(go_min(1.0, f64::NAN).is_nan());
        assert!(go_min(0.0, -0.0).is_sign_negative());
        assert!(!go_max(0.0, -0.0).is_sign_negative());
    }
}
