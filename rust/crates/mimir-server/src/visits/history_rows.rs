// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! The dataset a model from a history keeps its examples in: one of the
//! model's own, named after it and built again from the history each time it
//! learns, or when someone refreshes it. Each run learns from a version of it,
//! the rows as they were when the run started, kept while a run needs them.

use crate::log;
use chrono::NaiveDate;
use kakarot::{Error, Result};
use mimir_store as tables;
use stormbreaker::driver::postgres::AsyncPgDb;
use stormbreaker::prelude::*;
use tables::{Dataset, VisitForecast as Forecast};

use super::records::{self, capital};
use super::service::Visits;
use super::teaching::{cant, dataset_of, describe_examples, HISTORY_TAUGHT};
use super::{example, forecast_store, store};
use crate::auth::internal;
use crate::datasets::archs::TABLE;
use crate::datasets::fixes::describe;
use crate::datasets::keep::{self, trim_name};
use crate::datasets::store as datasets;
use crate::datasets::table::Described;
use crate::files;

/// Whether `name` is what a model from a history called the examples it kept
/// when it learned, before it had a dataset of its own: "<model>, 22 Dec
/// 2026".
fn saved_by_history(name: &str, model: &str) -> bool {
    let date = name
        .strip_prefix(model)
        .and_then(|rest| rest.strip_prefix(", "));
    let Some([day, month, year]) = date.and_then(|d| {
        let mut parts = d.split(' ');
        let first = [parts.next()?, parts.next()?, parts.next()?];
        parts.next().is_none().then_some(first)
    }) else {
        return false;
    };
    let digits = |s: &str| s.bytes().all(|b| b.is_ascii_digit());
    let months = [
        "jan", "feb", "mar", "apr", "may", "jun", "jul", "aug", "sep", "oct", "nov", "dec",
    ];
    let month = months.iter().position(|m| month.eq_ignore_ascii_case(m));
    let (Some(month), true, true) = (
        month,
        matches!(day.len(), 1 | 2) && digits(day),
        year.len() == 4 && digits(year),
    ) else {
        return false;
    };
    let (Ok(day), Ok(year), Ok(month)) = (day.parse(), year.parse(), u32::try_from(month + 1))
    else {
        return false;
    };
    NaiveDate::from_ymd_opt(year, month, day).is_some()
}

/// The examples of `h` as of `today`, and what a dataset says of them; or why
/// it gives none, for people.
fn rows(h: &records::History, today: i64) -> std::result::Result<(Described, Vec<u8>), String> {
    let ex = h.examples(today).map_err(|e| capital(&e) + ".")?;
    Ok((describe_examples(&ex.table, &h.spec)?, ex.table))
}

impl Visits {
    /// Puts fresh examples in `fc`'s dataset, making it the first time, and
    /// gives that dataset.
    pub(super) async fn save_history_rows(
        &self,
        db: &AsyncPgDb,
        fc: &Forecast,
        t: &Described,
        csv: Vec<u8>,
    ) -> Result<Dataset> {
        if let Some(mut lead) = keep::of_history(db, &fc.id).await? {
            describe(&mut lead, t);
            keep::refresh(db, &self.data, &mut lead, csv).await?;
            return Ok(lead);
        }
        let mut lead = dataset_of(t);
        lead.name = trim_name(fc.name.clone());
        lead.team_id.clone_from(&fc.team_id);
        lead.forecast_id.clone_from(&fc.id);
        keep::insert(db, &self.data, &mut lead, Some(csv)).await?;
        if let Err(e) = self.adopt_history_copies(db, fc, &lead).await {
            warn("history model: earlier datasets", &fc.id, &e);
        }
        Ok(lead)
    }

    /// The datasets the runs that learned from the examples of `fc` read,
    /// those of the newest runs first.
    async fn history_sets(&self, db: &AsyncPgDb, fc: &Forecast) -> Result<Vec<String>> {
        type J = tables::TrainingJob;
        J::query()
            .filter(J::TEAM_ID.eq(Some(fc.team_id.clone().unwrap_or_default())))
            .filter(J::STUDY_OF.eq(String::new()))
            .filter(J::DESCRIPTION.eq(HISTORY_TAUGHT.to_owned()))
            .filter(J::NAME.eq(fc.name.clone()))
            .order_by(J::CREATE_TIME.desc())
            .order_by(J::ID.desc())
            .limit(1000)
            .pluck_async(db, J::DATASET_ID)
            .await
            .map_err(|e| internal("runs of a history", e))
    }

    /// Makes the datasets `fc` kept before it had one of its own, one each
    /// time it learned, versions of `lead`, and deletes those no run learns
    /// from any more.
    async fn adopt_history_copies(
        &self,
        db: &AsyncPgDb,
        fc: &Forecast,
        lead: &Dataset,
    ) -> Result<()> {
        let old = self.history_sets(db, fc).await?;
        let team = fc.team_id.as_deref().unwrap_or_default();
        for d in datasets::list(db, team).await? {
            let plain = d.version_of.is_empty()
                && d.forecast_id.is_empty()
                && d.driver.is_empty()
                && d.made_from.is_empty()
                && d.kind == TABLE;
            if d.id == lead.id || !plain {
                continue;
            }
            if old.contains(&d.id) || saved_by_history(&d.name, &fc.name) {
                keep::set_version_of(db, &d.id, &lead.id).await?;
            }
        }
        keep::prune_versions(db, &self.data, &lead.id).await?;
        Ok(())
    }

    /// Gives each model from a history that has none a dataset of its own,
    /// from the examples it kept last, with the earlier ones as its versions.
    /// For servers that taught such models before they kept one dataset each.
    pub(super) async fn group_history_datasets(&self) {
        let models = async {
            let db = self.db().await?;
            let models = forecast_store::history_models(&db).await?;
            Ok::<_, Error>((db, models))
        };
        let (db, models) = match models.await {
            Ok(m) => m,
            Err(e) => return warn("history datasets", "", &e),
        };
        for fc in models {
            if let Err(e) = self.group_copies(&db, &fc).await {
                warn("history datasets", &fc.id, &e);
            }
        }
    }

    async fn group_copies(&self, db: &AsyncPgDb, fc: &Forecast) -> Result<()> {
        if keep::of_history(db, &fc.id).await?.is_some() {
            return Ok(());
        }
        // The rows the newest run it taught learned from.
        let mut newest: Option<Dataset> = None;
        for id in self.history_sets(db, fc).await? {
            let Some(d) = datasets::get(db, &id).await? else {
                continue;
            };
            let later = newest
                .as_ref()
                .is_none_or(|n| d.create_time > n.create_time);
            if d.kind == TABLE && d.version_of.is_empty() && later {
                newest = Some(d);
            }
        }
        let Some(mut lead) = newest else {
            return Ok(()); // it never learned; its dataset comes when it does
        };
        let csv = files::dataset(&self.data, &lead.id)
            .await
            .map_err(|e| internal("read dataset", e))?;
        lead.name = trim_name(fc.name.clone());
        lead.forecast_id.clone_from(&fc.id);
        lead.refresh_time = Some(lead.create_time);
        keep::insert(db, &self.data, &mut lead, Some(csv)).await?;
        self.adopt_history_copies(db, fc, &lead).await
    }

    /// Builds a model from a history's dataset again from that history,
    /// without teaching the model.
    pub(crate) async fn refresh_history_dataset(
        &self,
        db: &AsyncPgDb,
        d: &Dataset,
    ) -> Result<Dataset> {
        let Some(fc) = store::forecast(db, &d.forecast_id).await? else {
            return Err(cant(
                "The model these rows were built for is gone, so they can't be built again."
                    .to_owned(),
            ));
        };
        let (h, _) = self.model_history(&fc).await?.map_err(cant)?;
        let today = example::today();
        let (t, csv) = files::aside(move || rows(&h, today)).await.map_err(cant)?;
        let out = self.save_history_rows(db, &fc, &t, csv).await?;
        if out.id != d.id {
            return Err(internal(
                "history dataset",
                format!("{} refreshed {}", d.id, out.id),
            ));
        }
        Ok(out)
    }
}

fn warn(what: &str, id: &str, e: &Error) {
    let fields = [("forecast_id", id.into()), ("error", (&e.message).into())];
    log::warn(what, if id.is_empty() { &fields[1..] } else { &fields });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn copies_are_known_by_the_model_and_a_date() {
        for (name, want) in [
            ("Orders, 22 Dec 2026", true),
            ("Orders, 2 jan 2026", true),
            ("Orders, 02 Jan 2026", true),
            ("Orders, 30 Feb 2026", false),
            ("Orders, 22 Dec 26", false),
            ("Orders, 22 Dec 2026 10:00", false),
            ("Orders 22 Dec 2026", false),
            ("Orders", false),
            ("Visits, 22 Dec 2026", false),
        ] {
            assert_eq!(saved_by_history(name, "Orders"), want, "{name}");
        }
    }
}
