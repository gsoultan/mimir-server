// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! The words of recommendations from similar ids: a sentence for each, and
//! why ids got none.

use mimir_api::mimir::v1::SolutionSay;

use super::alike::{Found, Pick};
use super::ready::Columns;
use super::similar::Similar;
use crate::solutions::calc::round_cell;
use crate::text::go_quote;

#[derive(Clone, Copy, PartialEq)]
enum When {
    Always,
    /// The percent of similar ones that have it, how many of them, or the
    /// usual amount an order.
    Share,
    Have,
    Usual,
}

/// One line of wording: a sentence, and when it is used. Go's
/// `SolutionSay`.
#[derive(Clone)]
pub struct Say {
    when: When,
    /// Whether it holds from the value up, or under it.
    at_least: bool,
    value: f64,
    text: String,
}

impl Say {
    /// The lines made ready; `amounts` says whether the list has how many.
    pub fn all(lines: &[SolutionSay], amounts: bool) -> Result<Vec<Say>, String> {
        let ready = |(i, l): (usize, &SolutionSay)| {
            let when = match l.what.as_str() {
                "share" => When::Share,
                "have" => When::Have,
                "usual" => When::Usual,
                "always" | "" => When::Always,
                what => {
                    return Err(format!(
                    "Line {i} of the wording says when by {}; pick share, have, usual or always",
                    go_quote(what)
                ))
                }
            };
            if when != When::Always && !matches!(l.op.as_str(), "at_least" | "under") {
                return Err(format!("Line {i} of the wording needs at least or under"));
            }
            if when == When::Usual && !amounts {
                return Err(format!(
                    "Line {i} of the wording is about the usual amount; pick the column with how many first"
                ));
            }
            Ok(Say {
                when,
                at_least: l.op == "at_least",
                value: l.value,
                text: l.text.clone(),
            })
        };
        (1..).zip(lines).map(ready).collect()
    }

    /// The first of `say` that holds for an item `p` that some of `of`
    /// others have, with its values put in; empty when none does. Go's
    /// `sayLine`.
    #[allow(clippy::cast_precision_loss)]
    pub fn line(say: &[Say], item: &str, p: &Pick, of: usize, km: &str) -> String {
        let have = p.with as f64;
        let share = if of > 0 {
            have * 100.0 / of as f64
        } else {
            0.0
        };
        let holds = |l: &&Say| {
            let v = match l.when {
                When::Always => return true,
                When::Share => share,
                When::Have => have,
                When::Usual => match p.usual {
                    Some(v) => v,
                    None => return false,
                },
            };
            (v >= l.value) == l.at_least
        };
        let Some(l) = say.iter().find(holds) else {
            return String::new();
        };
        fill(&l.text, |name| {
            Some(match name {
                "item" => item.to_owned(),
                "have" => p.with.to_string(),
                "of" => of.to_string(),
                "share" => format!("{}%", share.round()),
                "usual" => p.usual.map_or_else(String::new, round_cell),
                "km" => km.to_owned(),
                _ => return None,
            })
        })
    }
}

/// `text` with each {name} that `value` knows put in, once: what is put in
/// isn't looked at again.
fn fill(text: &str, value: impl Fn(&str) -> Option<String>) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some((before, after)) = rest.split_once('{') {
        out.push_str(before);
        let known = after
            .split_once('}')
            .and_then(|(name, tail)| Some((value(name)?, tail)));
        rest = match known {
            Some((v, tail)) => {
                out.push_str(&v);
                tail
            }
            None => {
                out.push('{');
                after
            }
        };
    }
    out.push_str(rest);
    out
}

/// Why ids got no recommendation from similar ones. Go's
/// `similarWarnings`.
pub fn warnings(s: &Similar, cols: &Columns, f: &Found) -> Vec<String> {
    let list = &s.list.name;
    let mut out = Vec::new();
    let same = s.at.same.map(|i| cols.name(i));
    if let (Some(same), None) = (same, s.list_at.same) {
        // Only the ids among the rows say what they are, so everyone else
        // in the list is never alike.
        out.push(format!(
            "{list} has no {same} column, so each row is only compared with the other rows here, not with everyone in {list}. Add {same} to {list}, or stop matching on it."
        ));
    }
    let asked = f.asked.len();
    if asked == 0 {
        out.push(format!(
            "No row has a {}, so there was no one to recommend for.",
            cols.name(s.key)
        ));
        return out;
    }
    if f.asked
        .iter()
        .all(|a| a.reorder.is_empty() && a.picks.is_empty())
    {
        out.push("Nobody got a recommendation.".into());
    }
    if f.lonely > 0 {
        let what = match same {
            Some(same) => format!("with the same {same} in {list}"),
            None => format!("else in {list}"),
        };
        out.push(format!(
            "{} of {asked} had no one {what} to compare with.",
            f.lonely
        ));
    }
    if f.has_all > 0 {
        out.push(format!(
            "{} of {asked} already have everything the ones like them have.",
            f.has_all
        ));
    }
    if f.too_few > 0 {
        out.push(format!(
            "{} of {asked} got nothing because no item is had by at least {}% of the ones like them. Try a lower share.",
            f.too_few, s.min_share
        ));
    }
    out
}
