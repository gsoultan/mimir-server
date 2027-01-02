// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! What a new run is checked for before it waits in the queue.

use kakarot::Result;
use mimir_api::mimir::v1 as pb;
use mimir_arch::layers::{self, Layer};
use mimir_arch::media::{MAX_PIECE, MIN_PIECE};
use mimir_arch::rules::{self, Rules};
use mimir_arch::Architecture;
use mimir_store as tables;
use mimir_training::settings::DayOff;
use mimir_training::{DatasetKind, Settings};

use super::setting::MAX_GROUP_WORKERS;
use crate::datasets::archs::{PHOTOS, PHOTO_TABLE, SOUNDS, TABLE};
use crate::datasets::fixes::{capital, columns};
use crate::datasets::schema::NUMBER;
use crate::datasets::table::MAX_TABLE_BYTES;
use crate::models::archs::{CLASS, DETAILS};
use crate::models::service::invalid;
use crate::settings::daysoff::{self, MAX_DAYS_OFF, MAX_DAYS_OFF_RUN};
use crate::text::go_quote;

/// The kinds that pick one of a few answers from the cells as they are,
/// not from the numbers rows are made up in.
const READS_CELLS: [&str; 3] = ["few-answers", "rating-scale", "time-to-event"];

/// The most columns a run may answer beside the first.
const MAX_ALSO: usize = 8;

const MAX_EPOCHS: usize = 1000;
const MAX_BATCH: usize = 4096;
const MAX_HOLD_OUT: f64 = 0.5;

/// The settings a run of `a` on `d` was asked for, with what was left out
/// filled in, or why they can't be.
pub fn settings(
    a: &Architecture,
    d: &tables::Dataset,
    st: &pb::TrainingSettings,
) -> Result<Settings> {
    let asked = Settings {
        learning_rate: st.learning_rate,
        hold_out: st.hold_out,
        balance: balance(a, d, st.balance)?,
        keep_together: together(a, d, &st.keep_together)?,
        learn_all: st.learn_all,
        look_closely: look_closely(a, d, st.look_closely)?,
        layers: design(a, &st.layers)?,
        groups: groups(a, d, st.groups)?,
        workers: workers(a, st.workers)?,
        days_off: days_off(a, st)?,
        rules: ways(a, d, &st.rules)?,
        also: also(a, d, &st.also)?,
        ..Settings::default()
    };
    with_defaults(a, d, st, asked)
}

fn refuse<T>(why: String) -> Result<T> {
    Err(invalid(&why))
}

/// Whether a run of `a` on `d` can learn its rarer answers as well as the
/// common ones: a table whose model picks one of a few answers, from the rows as
/// numbers, by making up rows of them, and photos or sounds by what each counts.
fn can_balance(a: &Architecture, d: &tables::Dataset) -> bool {
    if [PHOTOS, SOUNDS, PHOTO_TABLE].contains(&d.kind) {
        return d.labels.len() >= 2 && mimir_training::counts_rarer(a);
    }
    let number = mimir_arch::lookup(&a.name).is_some_and(|a| a.number_target);
    d.kind == TABLE
        && a.target == mimir_arch::registry::target::ANSWER
        && a.answers == CLASS
        && !number
        && d.labels.len() >= 2
        && !READS_CELLS.contains(&a.name.as_str())
}

fn balance(a: &Architecture, d: &tables::Dataset, asked: bool) -> Result<bool> {
    if asked && !can_balance(a, d) {
        return refuse("Learning the rarer answers as well works for a model that picks one answer from a few.".into());
    }
    Ok(asked)
}

/// The column whose rows with the same value a run of `a` on `d` keeps on one
/// side when it keeps some aside for scoring.
fn together(a: &Architecture, d: &tables::Dataset, asked: &str) -> Result<String> {
    if asked.is_empty() {
        return Ok(String::new());
    }
    let parts = d.kind == TABLE || d.kind == PHOTO_TABLE;
    if !parts || !mimir_training::holdout::keeps_together(a) {
        return refuse("Keeping rows together works for a table whose model learns to give one answer for each row.".into());
    }
    if asked == d.target {
        return refuse(format!(
            "{asked} is the answer. Pick the column that says whose rows they are, such as the customer."
        ));
    }
    if !columns(&d.columns).iter().any(|c| c.name == asked) {
        return refuse(format!("{} has no column called {asked}.", d.name));
    }
    Ok(asked.to_owned())
}

/// The hidden layers of a designed table model, as a run keeps them.
fn design(a: &Architecture, steps: &[pb::Layer]) -> Result<String> {
    if steps.is_empty() {
        return Ok(String::new());
    }
    if !a.designable {
        return refuse(format!(
            "{} models can't be designed step by step. Pick a table model, or leave the shape as it is.",
            a.title
        ));
    }
    let bad = |why: &str| invalid(&format!("That design can't be built: {why}."));
    let mut design = Vec::with_capacity(steps.len().min(layers::MAX_LAYERS));
    for step in steps.iter().take(layers::MAX_LAYERS + 1) {
        design.push(match step.kind.as_str() {
            // Fewer than none is as wrong as none.
            "dense" => Layer::Dense(usize::try_from(step.units).unwrap_or(0)),
            "dropout" => Layer::Dropout(step.rate),
            other => return Err(bad(&format!("unknown step {}", go_quote(other)))),
        });
    }
    layers::check(&design).map_err(|e| bad(e.message()))?;
    Ok(layers::format(&design))
}

fn groups(a: &Architecture, d: &tables::Dataset, asked: i32) -> Result<usize> {
    if asked == 0 {
        return Ok(0);
    }
    if !a.groups {
        return refuse("Only a grouping model can be told how many groups to make.".into());
    }
    let n = match usize::try_from(asked) {
        Ok(n @ 2..=8) => n,
        _ => return refuse("A grouping makes 2 to 8 groups.".into()),
    };
    if d.rows > 0 && i64::from(asked) >= d.rows {
        return refuse(format!(
            "{n} groups need at least {} rows, and {} has {}.",
            n + 1,
            d.name,
            d.rows
        ));
    }
    Ok(n)
}

fn workers(a: &Architecture, asked: i32) -> Result<usize> {
    if asked == 0 {
        return Ok(0);
    }
    let n = usize::try_from(asked).unwrap_or(0);
    if !(1..=MAX_GROUP_WORKERS).contains(&n) {
        return refuse(format!(
            "A run can be split between 1 and {MAX_GROUP_WORKERS} workers."
        ));
    }
    if n > 1 && !a.splits {
        return refuse(format!(
            "{} models learn on one worker; they can't be split between several.",
            a.title
        ));
    }
    Ok(n)
}

/// The size of the pieces a photo model looks at closely, in a photo's own
/// dots; 0 looks at photos whole, or, with boxes, picks a size.
fn look_closely(a: &Architecture, d: &tables::Dataset, asked: i32) -> Result<usize> {
    if asked == 0 {
        return Ok(0);
    }
    let n = usize::try_from(asked).unwrap_or(0);
    if !(MIN_PIECE..=MAX_PIECE).contains(&n) {
        return refuse(format!(
            "Pieces to look closely at are {MIN_PIECE} to {MAX_PIECE} dots a side."
        ));
    }
    let photos = matches!(
        DatasetKind::of(d.kind),
        Some(DatasetKind::Photos | DatasetKind::Boxes)
    );
    if !a.looks_closely() || !photos {
        return refuse(format!(
            "{} models don't look at photos closely; only picture classifiers that start from nothing, taught on photos, do.",
            a.title
        ));
    }
    Ok(n)
}

/// The days off a run learns around: a CSV file, or a list, as a run
/// copied from another gives them. Only the days off for everyone count;
/// one person's leave doesn't move the totals.
fn days_off(a: &Architecture, st: &pb::TrainingSettings) -> Result<Vec<DayOff>> {
    if st.days_off_csv.is_empty() && st.days_off.is_empty() {
        return Ok(Vec::new());
    }
    if !a.days_off {
        return refuse("Only a forecast over time can learn around days off.".into());
    }
    let days = if st.days_off_csv.is_empty() {
        listed(&st.days_off)?
    } else if st.days_off_csv.len() > MAX_TABLE_BYTES {
        return refuse("The days off file is too big.".into());
    } else {
        let read = daysoff::read(&st.days_off_csv);
        read.map_err(|e| invalid(&format!("{}.", capital(&e))))?
    };
    let everyone = days.into_iter().filter(|d| d.salesperson.is_empty());
    Ok(everyone
        .map(|d| DayOff {
            date: daysoff::date(d.start),
            end: match d.end == d.start {
                true => String::new(),
                false => daysoff::date(d.end),
            },
            name: d.name,
        })
        .collect())
}

fn listed(list: &[pb::DayOff]) -> Result<Vec<daysoff::DayOff>> {
    if list.len() > MAX_DAYS_OFF {
        return refuse(format!("Give at most {MAX_DAYS_OFF} days off."));
    }
    list.iter()
        .map(|d| {
            let Some(start) = day(&d.date) else {
                return refuse(format!(
                    "A day off needs a date like 2026-12-25, not {}.",
                    go_quote(&d.date)
                ));
            };
            let end = match d.end_date.as_str() {
                "" => Some(start),
                end => day(end).filter(|end| (0..MAX_DAYS_OFF_RUN).contains(&(end - start))),
            };
            let Some(end) = end else {
                return refuse(format!(
                    "The day off from {} needs an end_date on or after it, at most {} days on.",
                    d.date,
                    MAX_DAYS_OFF_RUN - 1
                ));
            };
            Ok(daysoff::DayOff {
                start,
                end,
                salesperson: d.salesperson_id.clone(),
                name: d.name.clone(),
            })
        })
        .collect()
}

/// A date like 2026-12-25, in days since 1970, read as strictly.
fn day(s: &str) -> Option<i64> {
    let digits = |at: std::ops::Range<usize>| -> Option<u32> {
        let part = s.get(at)?;
        let all = part.bytes().all(|b| b.is_ascii_digit());
        part.parse().ok().filter(|_| all)
    };
    let dashes = s.len() == 10 && s.get(4..5) == Some("-") && s.get(7..8) == Some("-");
    let year = digits(0..4).filter(|_| dashes)?;
    let date =
        chrono::NaiveDate::from_ymd_opt(i32::try_from(year).ok()?, digits(5..7)?, digits(8..10)?)?;
    Some(
        date.signed_duration_since(chrono::NaiveDate::default())
            .num_days(),
    )
}

/// The up-or-down rules of a run, as it keeps them.
fn ways(a: &Architecture, d: &tables::Dataset, asked: &[pb::ColumnRule]) -> Result<String> {
    if asked.is_empty() {
        return Ok(String::new());
    }
    if !a.rules {
        return refuse(format!(
            "{} can't be told which way its answer goes. Pick boosted trees, or leave every column free.",
            a.title
        ));
    }
    if a.answers == CLASS && d.labels.len() != 2 {
        return refuse(format!(
            "Which way the answer goes only applies to a number or a yes-or-no answer, and {} has {} possible answers.",
            d.name,
            d.labels.len()
        ));
    }
    let mut out = Rules::new();
    for r in asked {
        let Ok(way) = rules::parse_direction(&r.direction) else {
            return refuse(format!("The way for {} is up or down.", r.column));
        };
        if out.insert(r.column.clone(), way).is_some() {
            return refuse(format!("{} has two rules. Keep one.", r.column));
        }
    }
    let known = columns(&d.columns);
    let known = (!known.is_empty()).then_some(known.as_slice());
    rules::check(&out, known)
        .map_err(|e| invalid(&format!("That rule can't be kept: {}.", e.message())))?;
    Ok(rules::format(&out))
}

/// The more columns a run answers, as it keeps them.
fn also(a: &Architecture, d: &tables::Dataset, asked: &[String]) -> Result<String> {
    if asked.is_empty() {
        return Ok(String::new());
    }
    if !a.also {
        return refuse(format!(
            "{} answers one column. Pick Several numbers at once to answer more numbers, or Pull details out of text for more details.",
            a.title
        ));
    }
    if asked.len() > MAX_ALSO {
        return refuse(format!(
            "A model can answer at most {MAX_ALSO} more columns at once."
        ));
    }
    let known = columns(&d.columns);
    for (i, name) in asked.iter().enumerate() {
        if *name == d.target {
            return refuse(format!(
                "{name} is already the answer. Pick other columns to answer beside it."
            ));
        }
        if asked.iter().take(i).any(|before| before == name) {
            return refuse(format!("{name} is picked twice."));
        }
        let Some(column) = known.iter().find(|c| c.name == *name) else {
            return refuse(format!("{} has no column called {name}.", d.name));
        };
        if column.kind != NUMBER && a.answers != DETAILS {
            return refuse(format!(
                "{name} isn't a number column, and only numbers can be answered beside the answer."
            ));
        }
    }
    Ok(asked.join("\n"))
}

/// `s` with what wasn't asked for as it usually is on `d`, and within
/// what a run can do.
fn with_defaults(
    a: &Architecture,
    d: &tables::Dataset,
    st: &pb::TrainingSettings,
    mut s: Settings,
) -> Result<Settings> {
    let kind = DatasetKind::of(d.kind).unwrap_or_default();
    // Looked at closely, every photo is many examples.
    let rows = if st.look_closely > 0 { 0 } else { d.rows };
    let usual = Settings::for_kind(a, kind, rows);
    // A number below 0 fails the checks below as 0 does.
    let or = |asked: i32, usual: usize| match asked {
        0 => usual,
        n => usize::try_from(n).unwrap_or(0),
    };
    s.epochs = or(st.epochs, usual.epochs);
    s.batch_size = or(st.batch_size, usual.batch_size);
    if s.learning_rate == 0.0 {
        s.learning_rate = usual.learning_rate;
    }
    if s.hold_out == 0.0 {
        s.hold_out = usual.hold_out;
    }
    if a.learned {
        s.epochs = 1; // it learns in one go
    }
    if !(1..=MAX_EPOCHS).contains(&s.epochs) {
        return refuse(format!(
            "Passes over the examples must be between 1 and {MAX_EPOCHS}."
        ));
    }
    if !(1..=MAX_BATCH).contains(&s.batch_size) {
        return refuse(format!("Batch size must be between 1 and {MAX_BATCH}."));
    }
    if !(s.learning_rate > 0.0 && s.learning_rate <= 1.0) {
        return refuse("Learning rate must be above 0 and at most 1.".into());
    }
    if !(0.0..=MAX_HOLD_OUT).contains(&s.hold_out) {
        return refuse("Keep between 0% and 50% of the examples aside for scoring.".into());
    }
    Ok(s)
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::panic)]
mod tests {
    use super::*;
    use crate::datasets::blank;
    use serde_json::json;

    fn arch(name: &str) -> Architecture {
        mimir_arch::lookup(name).unwrap().clone()
    }

    fn table() -> tables::Dataset {
        let mut d = blank(TABLE);
        d.name = "Loans".into();
        d.rows = 200;
        d.target = "paid".into();
        d.labels = vec!["no".into(), "yes".into()];
        d.columns = json!([
            {"name": "income", "kind": "number"},
            {"name": "age", "kind": "number"},
            {"name": "city", "kind": "category", "values": ["a", "b"]},
        ]);
        d
    }

    fn why(a: &str, st: pb::TrainingSettings) -> String {
        settings(&arch(a), &table(), &st).unwrap_err().message
    }

    #[test]
    fn what_is_left_out_is_as_usual() {
        let d = table();
        let s = settings(&arch("table-mlp"), &d, &pb::TrainingSettings::default()).unwrap();
        assert_eq!(s, Settings::for_rows(DatasetKind::Table, 200));
        let trees = settings(&arch("table-boost"), &d, &pb::TrainingSettings::default()).unwrap();
        assert_eq!(trees.epochs, 1, "trees learn in one go");
    }

    #[test]
    fn a_ready_made_network_and_a_deep_one_take_small_steps() {
        let photos = blank(PHOTOS);
        let of = |kind, closely| {
            let asked = pb::TrainingSettings {
                look_closely: closely,
                ..pb::TrainingSettings::default()
            };
            settings(&arch(kind), &photos, &asked)
        };
        for (kind, rate) in [
            ("photo-pretrained", 3e-4),
            ("photo-resnet", 3e-4),
            ("photo-cnn", 3e-3),
        ] {
            assert_eq!(of(kind, 0).unwrap().learning_rate, rate, "{kind}");
        }
        // It reads photos larger than the pieces others look closely at.
        assert!(of("photo-resnet", 64).is_ok());
        let why = of("photo-pretrained", 64).unwrap_err().message;
        assert!(why.contains("don't look at photos closely"), "{why}");
    }

    #[test]
    fn numbers_out_of_range_are_refused() {
        type Set = fn(&mut pb::TrainingSettings);
        let cases: [(Set, &str); 8] = [
            (
                |s| s.epochs = 1001,
                "Passes over the examples must be between 1 and 1000.",
            ),
            (
                |s| s.epochs = -1,
                "Passes over the examples must be between 1 and 1000.",
            ),
            (
                |s| s.batch_size = 5000,
                "Batch size must be between 1 and 4096.",
            ),
            (
                |s| s.learning_rate = 1.5,
                "Learning rate must be above 0 and at most 1.",
            ),
            (
                |s| s.learning_rate = f64::NAN,
                "Learning rate must be above 0 and at most 1.",
            ),
            (
                |s| s.hold_out = 0.6,
                "Keep between 0% and 50% of the examples aside for scoring.",
            ),
            (
                |s| s.workers = 17,
                "A run can be split between 1 and 16 workers.",
            ),
            (
                |s| s.groups = 3,
                "Only a grouping model can be told how many groups to make.",
            ),
        ];
        for (set, want) in cases {
            let mut st = pb::TrainingSettings::default();
            set(&mut st);
            assert_eq!(why("table-mlp", st), want);
        }
    }

    #[test]
    fn designs_are_checked_and_kept() {
        let layer = |kind: &str, units, rate| pb::Layer {
            kind: kind.into(),
            units,
            rate,
        };
        let st = |layers| pb::TrainingSettings {
            layers,
            ..pb::TrainingSettings::default()
        };
        let design = st(vec![layer("dense", 64, 0.0), layer("dropout", 0, 0.1)]);
        let s = settings(&arch("table-mlp"), &table(), &design).unwrap();
        assert_eq!(s.layers, "dense:64,dropout:0.1");
        assert_eq!(
            why("table-mlp", st(vec![layer("conv", 1, 0.0)])),
            "That design can't be built: unknown step \"conv\"."
        );
        assert_eq!(
            why("table-mlp", st(vec![layer("dropout", 0, 0.5)])),
            "That design can't be built: add at least one learn-patterns step."
        );
        assert!(why("table-boost", design).ends_with(
            "models can't be designed step by step. Pick a table model, or leave the shape as it is."
        ));
    }

    #[test]
    fn rules_name_number_columns_once() {
        let rules = |of: &[(&str, &str)]| pb::TrainingSettings {
            rules: of
                .iter()
                .map(|(c, d)| pb::ColumnRule {
                    column: (*c).into(),
                    direction: (*d).into(),
                })
                .collect(),
            ..pb::TrainingSettings::default()
        };
        let boost = "table-boost";
        let s = settings(
            &arch(boost),
            &table(),
            &rules(&[("income", "up"), ("age", "down")]),
        );
        assert_eq!(s.unwrap().rules, r#"{"age":"down","income":"up"}"#);
        assert_eq!(
            why(boost, rules(&[("age", "left")])),
            "The way for age is up or down."
        );
        assert_eq!(
            why(boost, rules(&[("age", "up"), ("age", "up")])),
            "age has two rules. Keep one."
        );
        assert_eq!(
            why(boost, rules(&[("city", "up")])),
            "That rule can't be kept: city isn't a number column, so it has no up or down."
        );
    }

    #[test]
    fn days_off_come_from_a_list_or_a_file() {
        let a = mimir_arch::registry::all()
            .iter()
            .find(|a| a.days_off)
            .unwrap();
        let st = pb::TrainingSettings {
            days_off: vec![
                pb::DayOff {
                    date: "2026-12-25".into(),
                    end_date: "2026-12-26".into(),
                    name: "Christmas".into(),
                    ..pb::DayOff::default()
                },
                pb::DayOff {
                    date: "2026-05-01".into(),
                    salesperson_id: "s1".into(),
                    ..pb::DayOff::default()
                },
            ],
            ..pb::TrainingSettings::default()
        };
        let kept = days_off(a, &st).unwrap();
        assert_eq!(kept.len(), 1, "one person's leave doesn't count");
        assert_eq!(
            (kept[0].date.as_str(), kept[0].end.as_str()),
            ("2026-12-25", "2026-12-26")
        );

        let one = |date: &str, end: &str| pb::TrainingSettings {
            days_off: vec![pb::DayOff {
                date: date.into(),
                end_date: end.into(),
                ..pb::DayOff::default()
            }],
            ..pb::TrainingSettings::default()
        };
        assert_eq!(
            days_off(a, &one("25/12/2026", "")).unwrap_err().message,
            "A day off needs a date like 2026-12-25, not \"25/12/2026\"."
        );
        assert_eq!(
            days_off(a, &one("2026-12-25", "2026-12-24"))
                .unwrap_err()
                .message,
            "The day off from 2026-12-25 needs an end_date on or after it, at most 61 days on."
        );
        let file = pb::TrainingSettings {
            days_off_csv: b"date,name\n2026-12-25,Christmas\n".to_vec(),
            ..pb::TrainingSettings::default()
        };
        assert_eq!(days_off(a, &file).unwrap()[0].name, "Christmas");
        assert_eq!(
            why("table-mlp", file),
            "Only a forecast over time can learn around days off."
        );
    }

    #[test]
    fn rows_are_kept_together_by_a_column_there_is() {
        let d = table();
        let of = |kind: &str, column: &str| together(&arch(kind), &d, column);
        for kind in ["table-boost", "table-either", "number-mlp", "table-linear"] {
            assert_eq!(of(kind, "").unwrap(), "");
            assert_eq!(of(kind, "income").unwrap(), "income");
        }
        for (kind, column, want) in [
            (
                "few-answers",
                "income",
                "Keeping rows together works for a table",
            ),
            (
                "mnist-mlp",
                "income",
                "Keeping rows together works for a table",
            ),
            ("table-boost", "paid", "paid is the answer."),
            (
                "table-boost",
                "customer",
                "Loans has no column called customer.",
            ),
        ] {
            let why = of(kind, column).unwrap_err().message;
            assert!(why.starts_with(want), "{why}");
        }
    }

    #[test]
    fn rarer_answers_are_learned_as_well_only_of_a_few() {
        let mut d = table();
        assert!(can_balance(&arch("table-boost"), &d));
        assert!(!can_balance(&arch("few-answers"), &d));
        assert!(!can_balance(&arch("number-boost"), &d));
        d.kind = PHOTOS;
        assert!(can_balance(&arch("photo-cnn"), &d));
        assert!(can_balance(&arch("photo-pretrained"), &d));
        assert!(!can_balance(&arch("odd-photo"), &d));
        d.kind = SOUNDS;
        assert!(can_balance(&arch("sound"), &d));
        d.labels.truncate(1);
        assert!(!can_balance(&arch("sound"), &d));
        d.kind = TABLE;
        assert!(!can_balance(&arch("table-boost"), &d));
    }
}
