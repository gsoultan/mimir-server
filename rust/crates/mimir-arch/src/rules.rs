// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! Rules that a model's answer only goes one way as a number column rises
//! (Go's internal/arch/rules.go).

use std::collections::BTreeMap;

use mimir_data::schema::{Column, NUMBER};
use mimir_data::text::go_quote;
use serde_json::Value;

use crate::error::{Error, Result};

/// The ways an answer may go: 1 up, -1 down.
pub const UP: i8 = 1;
pub const DOWN: i8 = -1;

/// The most rules a run may have, and the most their written form.
pub const MAX_RULES: usize = 50;
pub const MAX_TEXT: usize = 4000;

/// The way for each column with a rule.
pub type Rules = BTreeMap<String, i8>;

/// "up" or "down".
pub fn direction(d: i8) -> &'static str {
    if d < 0 {
        "down"
    } else {
        "up"
    }
}

/// Reads "up" or "down".
pub fn parse_direction(s: &str) -> Result<i8> {
    match s {
        "up" => Ok(UP),
        "down" => Ok(DOWN),
        _ => Err(Error::Rules(format!(
            "the way is up or down, not {}",
            go_quote(s)
        ))),
    }
}

/// Writes rules as a JSON object of columns to "up" or "down"; "" for none.
pub fn format(rules: &Rules) -> String {
    if rules.is_empty() {
        return String::new();
    }
    let out: serde_json::Map<String, Value> = rules
        .iter()
        .map(|(c, d)| (c.clone(), direction(*d).into()))
        .collect();
    Value::Object(out).to_string()
}

/// Reads what [`format`] writes; "" is none.
pub fn parse(s: &str) -> Result<Rules> {
    if s.is_empty() {
        return Ok(Rules::new());
    }
    let v: BTreeMap<String, String> =
        serde_json::from_str(s).map_err(|e| Error::Rules(e.to_string()))?;
    v.into_iter()
        .map(|(c, d)| Ok((c, parse_direction(&d)?)))
        .collect()
}

/// Whether rules can be kept for a table of cols, each naming a number
/// column; None when they aren't known yet.
pub fn check(rules: &Rules, cols: Option<&[Column]>) -> Result<()> {
    let bad = |m: String| Err(Error::Rules(m));
    if rules.len() > MAX_RULES {
        return bad(format!("at most {MAX_RULES} columns can have a rule"));
    }
    if format(rules).len() > MAX_TEXT {
        return bad("the column names are too long".into());
    }
    for (c, d) in rules {
        if *d != UP && *d != DOWN {
            return bad(format!("the way for {c} is up or down"));
        }
        let Some(cols) = cols else { continue };
        match cols.iter().find(|x| x.name == *c) {
            None => return bad(format!("there is no column {c} to learn from")),
            Some(x) if x.kind != NUMBER => {
                return bad(format!(
                    "{c} isn't a number column, so it has no up or down"
                ))
            }
            Some(_) => {}
        }
    }
    Ok(())
}

/// The way for each of the numbers cols become, 0 for none, to keep rules
/// by; empty when there are none (Go's `monotone`). classes is 0 for a
/// number.
pub fn ways(rules: &Rules, cols: &[Column], features: usize, classes: usize) -> Result<Vec<i8>> {
    if rules.is_empty() {
        return Ok(Vec::new());
    }
    if classes > 2 {
        return Err(Error::Other(format!("a rule that the answer goes up or down needs a number or a yes-or-no answer, and this one has {classes} answers")));
    }
    if cols.is_empty() || cols.iter().map(Column::width).sum::<usize>() != features {
        return Err(Error::Other(
            "the columns to learn from aren't known, so the up-or-down rules can't be kept".into(),
        ));
    }
    check(rules, Some(cols)).map_err(|e| Error::Other(e.message().to_owned()))?;
    let mut out = Vec::with_capacity(features);
    for c in cols {
        let at = out.len();
        out.resize(at + c.width(), 0);
        if let (Some(way), Some(first)) = (rules.get(&c.name), out.get_mut(at)) {
            *first = *way;
        }
    }
    Ok(out)
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
mod tests {
    use super::*;

    #[test]
    fn rules_are_kept_for_number_columns() {
        let r = parse(r#"{"price":"down","age":"up"}"#).unwrap();
        assert_eq!(format(&r), r#"{"age":"up","price":"down"}"#);
        let col = |name: &str, kind: &str, blank| Column {
            name: name.into(),
            kind: kind.into(),
            blank,
            ..Column::default()
        };
        let cols = [col("price", "number", true), col("age", "number", false)];
        assert_eq!(ways(&r, &cols, 3, 2).unwrap(), [-1, 0, 1]);
        assert!(ways(&r, &cols, 3, 3).is_err());
        assert!(check(&r, Some(&cols[..1])).is_err());
        assert_eq!(
            parse(r#"{"a":"left"}"#).unwrap_err().to_string(),
            "arch: bad rules: the way is up or down, not \"left\""
        );
    }
}
