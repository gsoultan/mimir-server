// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! The model types this server knows, as the calls show them: the
//! built-in ones, which are [`mimir_arch::all`]'s, and those people
//! described, which come from the `architectures` table.

use std::borrow::Cow;

use mimir_api::mimir::v1 as pb;
pub use mimir_arch::registry::output::{BOXES, CLASS, DETAILS, NUMBER, OUTLINE, RANKED, WRITTEN};
use mimir_arch::starting::{self, Starting};
use mimir_arch::Architecture;
use mimir_store as tables;
use mimir_training::Settings;

/// The shape built into a type, as rows and messages keep one.
fn shape_of(a: &Architecture) -> Vec<i64> {
    let size = |&n| i64::try_from(n).unwrap_or(i64::MAX);
    a.input_shape.iter().map(size).collect()
}

fn ready_made(s: &Starting) -> pb::ReadyMade {
    pb::ReadyMade {
        name: s.name.to_owned(),
        made_by: s.made_by.to_owned(),
        page: s.page.to_owned(),
        size_bytes: i64::try_from(s.bytes).unwrap_or(i64::MAX),
        license: s.license.to_owned(),
        license_page: s.license_page.to_owned(),
        learned_from: s.learned_from.to_owned(),
        terms_page: s.terms_page.to_owned(),
    }
}

pub fn proto(a: &Architecture) -> pb::Architecture {
    pb::Architecture {
        name: a.name.clone(),
        title: a.title.clone(),
        description: a.description.clone(),
        input_shape: shape_of(a),
        labels: a.labels.clone(),
        trainable: a.trainable,
        input: a.input.clone(),
        output: a.answers.clone(),
        custom: a.custom,
        items: a.items,
        designable: a.designable,
        learned: a.learned,
        target: a.target.clone(),
        algorithm: a.algorithm.clone(),
        rules: a.rules,
        groups: a.groups,
        also: a.also,
        days_off: a.days_off,
        splits: a.splits,
        split_rows: a.split_rows,
        shares: a.shares,
        keeps_together: mimir_training::holdout::keeps_together(a),
        starts_from: starting::of(&a.name).map(ready_made),
        counts_rarer: mimir_training::counts_rarer(a),
        learning_rate: Settings::own_rate(a).unwrap_or_default(),
    }
}

/// How many times a study teaches a model of a type without a learner of its
/// own, as every described type is.
const NETWORK_STUDY_FITS: i32 = 11;

/// A model type someone described: with what Go's helpers say of a type that
/// is no file and has no learner.
pub fn custom(a: &tables::Architecture) -> Architecture {
    Architecture {
        name: a.name.clone(),
        title: a.title.clone(),
        description: a.description.clone(),
        trainable: true,
        input: a.input.clone(),
        answers: if a.output.is_empty() {
            CLASS.to_owned()
        } else {
            a.output.clone()
        },
        custom: true,
        items: a.items,
        splits: true,
        study_fits: NETWORK_STUDY_FITS,
        ..Architecture::default()
    }
}

/// The model types the server knows: the built-in ones and those people
/// described.
#[derive(Clone, Debug, Default)]
pub struct Registry {
    /// Sorted by name, without names a built-in type has.
    pub customs: Vec<Architecture>,
}

impl Registry {
    /// The registry with `rows`, the `architectures` table.
    pub fn new(rows: &[tables::Architecture]) -> Registry {
        let mut customs: Vec<Architecture> = rows
            .iter()
            .filter(|a| mimir_arch::lookup(&a.name).is_none())
            .map(custom)
            .collect();
        customs.sort_by(|a, b| a.name.cmp(&b.name));
        Registry { customs }
    }

    pub fn lookup(&self, name: &str) -> Option<&Architecture> {
        lookup(name, &self.customs)
    }

    /// The built-in types, then the described ones.
    pub fn every(&self) -> impl Iterator<Item = &Architecture> {
        mimir_arch::registry::all().iter().chain(&self.customs)
    }
}

/// A built-in type by name, else one people described.
pub fn lookup<'a>(name: &str, customs: &'a [Architecture]) -> Option<&'a Architecture> {
    mimir_arch::lookup(name).or_else(|| customs.iter().find(|a| a.name == name))
}

/// The built-in shape and labels of a fixed type, else the stored ones.
pub fn resolve<'a>(
    a: Option<&'a Architecture>,
    shape: &'a [i64],
    labels: &'a [String],
) -> (Cow<'a, [i64]>, &'a [String]) {
    match a {
        Some(a) if a.fixed() => (shape_of(a).into(), &a.labels),
        _ => (shape.into(), labels),
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::panic)]
mod tests {
    use super::*;

    #[test]
    fn built_in_types_are_shown() {
        let cnn = proto(mimir_arch::lookup("mnist-cnn").unwrap());
        assert_eq!(cnn.input_shape, [1, 28, 28]);
        assert_eq!((cnn.labels.len(), cnn.output.as_str()), (10, CLASS));
        let lm = Registry::default();
        let lm = lm.lookup("language-model").unwrap();
        assert!(lm.answers == WRITTEN && lm.on_console);
    }

    #[test]
    fn described_types_follow_the_built_in_ones() {
        let row = |name: &str, output: &str| tables::Architecture {
            id: name.into(),
            create_time: chrono::Utc::now(),
            name: name.into(),
            title: "T".into(),
            description: String::new(),
            input: "table".into(),
            output: output.into(),
            items: 0,
            created_by: String::new(),
        };
        let r = Registry::new(&[
            row("zeta", ""),
            row("table-forest", "number"),
            row("alpha", "number"),
        ]);
        let names: Vec<&str> = r.customs.iter().map(|a| a.name.as_str()).collect();
        assert_eq!(names, ["alpha", "zeta"]);
        assert_eq!(r.lookup("zeta").unwrap().answers, CLASS);
        assert!(!r.lookup("table-forest").unwrap().custom);
        assert!(r.lookup("nope").is_none());
        assert_eq!(r.every().last().unwrap().name, "zeta");
        let cnn = r.lookup("mnist-cnn");
        let labels = vec!["a".to_owned()];
        assert_eq!(*resolve(cnn, &[3], &labels).0, [1, 28, 28]);
        assert_eq!(*resolve(r.lookup("alpha"), &[3], &labels).0, [3]);
    }
}
