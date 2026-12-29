// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! Model types written in someone's own code, as they describe them to the
//! server: internal/api's and internal/store's architectures.go. The
//! descriptions are read from the database whenever a type is looked up, so
//! nothing here has to be told that one changed.

use kakarot::{Code, Error, Result};
use mimir_api::mimir::v1 as pb;
use mimir_arch::registry::{input, output};
use mimir_arch::Architecture;
use mimir_store as tables;
use stormbreaker::aio::AsyncCrud;
use stormbreaker::driver::postgres::AsyncPgDb;
use stormbreaker::prelude::*;

use super::keep::NewModel;
use super::service::{invalid, precondition};
use super::store::{db_err, now};
use crate::accounts::store::new_id;
use crate::asking::MAX_TOP_K;
use crate::auth::{self, internal, Principal};
use crate::text::go_quote;

/// The most answers a described model picks from.
const MAX_LABELS: usize = 10_000;
/// The most numbers one reads.
const MAX_INPUT: i64 = 1 << 20;
/// The longest name of an answer, title and description, in bytes.
const MAX_LABEL: usize = 200;
const MAX_TITLE: usize = 100;
const MAX_DESCRIPTION: usize = 500;
/// The longest name, which workers run its code under.
const MAX_NAME: usize = 40;

/// Go's `archName`: `^[a-z0-9][a-z0-9-]{0,39}$`.
fn plain_name(name: &str) -> bool {
    let plain = |b: u8| b.is_ascii_lowercase() || b.is_ascii_digit();
    let mut bytes = name.bytes();
    name.len() <= MAX_NAME
        && bytes.next().is_some_and(plain)
        && bytes.all(|b| plain(b) || b == b'-')
}

/// The type a request describes, checked, by `created_by`.
fn described(req: &pb::SaveArchitectureRequest, created_by: &str) -> Result<tables::Architecture> {
    let title = match req.title.trim() {
        "" => req.name.as_str(),
        title => title,
    };
    let description = req.description.trim();
    if !plain_name(&req.name) {
        return Err(invalid("Name it in lower case letters, digits and dashes, starting with a letter or digit, at most 40."));
    }
    if title.len() > MAX_TITLE {
        return Err(invalid(&format!(
            "Keep the title to {MAX_TITLE} characters."
        )));
    }
    if description.len() > MAX_DESCRIPTION {
        return Err(invalid(&format!(
            "Keep the description to {MAX_DESCRIPTION} characters."
        )));
    }
    if ![input::TABLE, input::IMAGE, input::TENSOR].contains(&req.input.as_str()) {
        return Err(invalid(
            "Say what people send: a row of columns, a photo or a list of numbers.",
        ));
    }
    if ![output::CLASS, output::NUMBER, output::RANKED].contains(&req.output.as_str()) {
        return Err(invalid(
            "Say what it answers: one of a few groups, a number or a ranked list.",
        ));
    }
    let ranked = req.output == output::RANKED;
    if ranked && !usize::try_from(req.items).is_ok_and(|n| (1..=MAX_TOP_K).contains(&n)) {
        return Err(invalid(&format!(
            "A ranked list has 1 to {MAX_TOP_K} items."
        )));
    }
    Ok(tables::Architecture {
        id: new_id(),
        create_time: now(),
        name: req.name.clone(),
        title: title.to_owned(),
        description: description.to_owned(),
        input: req.input.clone(),
        output: req.output.clone(),
        items: if ranked { req.items } else { 0 },
        created_by: created_by.to_owned(),
    })
}

/// The type called `name`, as someone described it.
async fn get(db: &AsyncPgDb, name: &str) -> Result<Option<tables::Architecture>> {
    tables::Architecture::query()
        .filter(tables::Architecture::NAME.eq(name.to_owned()))
        .first_async(db)
        .await
        .map_err(db_err("get architecture"))
}

/// Whether the caller may change or delete a described type: the person who
/// described it, or an owner.
fn may_change(p: &Principal, a: &tables::Architecture) -> Result<()> {
    if p.user.id == a.created_by || p.can(auth::SETTINGS_MANAGE) {
        return Ok(());
    }
    Err(Error::new(
        Code::FORBIDDEN,
        format!("{} was described by someone else. Ask them or an owner to change it, or pick another name.", a.name),
    ))
}

/// Describes a type, or changes how the caller described it.
pub async fn save(
    db: &AsyncPgDb,
    p: &Principal,
    req: &pb::SaveArchitectureRequest,
) -> Result<tables::Architecture> {
    let mut a = described(req, &p.user.id)?;
    if mimir_arch::lookup(&a.name).is_some() {
        return Err(invalid(&format!(
            "{} is a built-in model type. Pick another name.",
            a.name
        )));
    }
    let Some(old) = get(db, &a.name).await? else {
        return match a.insert_async(db).await {
            Ok(()) => Ok(a),
            Err(e) if taken(&e) => Err(Error::new(
                Code::CONFLICT,
                format!("Someone just described {}. Reload to see it.", a.name),
            )),
            Err(e) => Err(internal("insert architecture", e)),
        };
    };
    may_change(p, &old)?;
    (a.id, a.created_by, a.create_time) = (old.id, old.created_by, old.create_time);
    let sets = vec![
        tables::Architecture::TITLE.set(a.title.clone()),
        tables::Architecture::DESCRIPTION.set(a.description.clone()),
        tables::Architecture::INPUT.set(a.input.clone()),
        tables::Architecture::OUTPUT.set(a.output.clone()),
        tables::Architecture::ITEMS.set(a.items),
    ];
    let n = tables::Architecture::query()
        .filter(tables::Architecture::ID.eq(a.id.clone()))
        .update_async(db, sets)
        .await
        .map_err(db_err("update architecture"))?;
    if n == 0 {
        return Err(internal("update architecture", "it is gone"));
    }
    Ok(a)
}

fn taken(e: &stormbreaker::Error) -> bool {
    matches!(
        e,
        stormbreaker::Error::Constraint(c) if matches!(c.kind, stormbreaker::ConstraintKind::Unique)
    )
}

/// Deletes the described type called `name`, when no model has it.
pub async fn delete(db: &AsyncPgDb, p: &Principal, name: &str) -> Result<tables::Architecture> {
    let Some(a) = get(db, name).await? else {
        return Err(Error::new(
            Code::NOT_FOUND,
            format!("No model type called {} was described.", go_quote(name)),
        ));
    };
    may_change(p, &a)?;
    let used = tables::MlModel::query()
        .filter(tables::MlModel::ARCHITECTURE.eq(a.name.clone()))
        .first_async(db)
        .await
        .map_err(db_err("models of architecture"))?;
    if used.is_some() {
        return Err(precondition(&format!(
            "Models of type {} still exist. Delete them first.",
            a.name
        )));
    }
    // Deleted by someone else meanwhile is deleted too.
    tables::Architecture::query()
        .filter(tables::Architecture::ID.eq(a.id.clone()))
        .delete_async(db)
        .await
        .map_err(db_err("delete architecture"))?;
    Ok(a)
}

/// Fills in what an uploaded model of a described type reads and answers,
/// as whoever uploads it says. Go's `customSpec`.
pub fn fill(
    m: &mut NewModel,
    a: &Architecture,
    shape: Vec<i64>,
    mut labels: Vec<String>,
) -> Result<()> {
    let mut n: i64 = 1;
    for &d in &shape {
        if !(1..=MAX_INPUT).contains(&d) {
            return Err(invalid(
                "Say how many numbers the model reads, like 28 or 3 × 64 × 64.",
            ));
        }
        n = n.saturating_mul(d);
        if n > MAX_INPUT {
            return Err(invalid(&format!(
                "The model reads at most {MAX_INPUT} numbers."
            )));
        }
    }
    if shape.is_empty() {
        return Err(invalid("Say how many numbers the model reads."));
    }
    if a.answers == output::NUMBER {
        if labels.len() > 1 {
            return Err(invalid(
                "A number model has one answer; give it one name or none.",
            ));
        }
        if labels.is_empty() {
            labels.push("value".to_owned());
        }
    } else if labels.len() < 2 {
        return Err(invalid("List the answers it picks from, at least two."));
    } else if labels.len() > MAX_LABELS {
        return Err(invalid(&format!("At most {MAX_LABELS} answers.")));
    }
    let labels: Vec<String> = labels.iter().map(|l| l.trim().to_owned()).collect();
    let mut seen = std::collections::HashSet::new();
    if !labels
        .iter()
        .all(|l| !l.is_empty() && l.len() <= MAX_LABEL && seen.insert(l.as_str()))
    {
        return Err(invalid(&format!(
            "Each answer needs a name of up to {MAX_LABEL} characters, and no two the same."
        )));
    }
    m.input_shape = shape;
    m.labels = labels;
    Ok(())
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    #[test]
    fn names_are_plain() {
        for ok in ["a", "my-net-2", "0", &"a".repeat(40)] {
            assert!(plain_name(ok), "{ok}");
        }
        for bad in ["", "-a", "A", "a b", "é", "a_b", "a\n", &"a".repeat(41)] {
            assert!(!plain_name(bad), "{bad:?}");
        }
    }

    fn filled(
        answers: &str,
        shape: &[i64],
        labels: &[&str],
    ) -> std::result::Result<NewModel, String> {
        let a = Architecture {
            answers: answers.to_owned(),
            custom: true,
            ..Architecture::default()
        };
        let mut m = NewModel::default();
        let labels = labels.iter().map(|l| (*l).to_owned()).collect();
        fill(&mut m, &a, shape.to_vec(), labels)
            .map(|()| m)
            .map_err(|e| e.message.to_string())
    }

    #[test]
    fn a_described_model_says_what_it_reads_and_answers() {
        let m = filled(output::CLASS, &[3, 64, 64], &[" yes ", "no"]).unwrap();
        assert_eq!(m.input_shape, [3, 64, 64]);
        assert_eq!(m.labels, ["yes", "no"]);
        assert_eq!(filled(output::NUMBER, &[5], &[]).unwrap().labels, ["value"]);
        let no = |a, s: &[i64], l: &[&str]| filled(a, s, l).unwrap_err();
        assert_eq!(
            no(output::CLASS, &[], &["a", "b"]),
            "Say how many numbers the model reads."
        );
        assert_eq!(
            no(output::CLASS, &[0], &["a", "b"]),
            "Say how many numbers the model reads, like 28 or 3 × 64 × 64."
        );
        assert_eq!(
            no(
                output::CLASS,
                &[1 << 20, 1 << 20, 1 << 20, 1 << 20],
                &["a", "b"]
            ),
            "The model reads at most 1048576 numbers."
        );
        assert_eq!(
            no(output::CLASS, &[2], &["a"]),
            "List the answers it picks from, at least two."
        );
        assert_eq!(
            no(output::CLASS, &[2], &["a", "a "]),
            "Each answer needs a name of up to 200 characters, and no two the same."
        );
        assert_eq!(
            no(output::NUMBER, &[2], &["a", "b"]),
            "A number model has one answer; give it one name or none."
        );
    }
}
