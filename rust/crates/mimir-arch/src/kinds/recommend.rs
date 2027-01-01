// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! Recommend: which items each person will want, from who picked what, by
//! matrix factorization.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use ferrostat::random::Rng;
use ferrostat::recommend::{Als, FittedAls};
use mimir_data::schema::{parse_number, Column, KEY};
use mimir_data::text::go_quote;
use serde::{Deserialize, Serialize};

use super::cells::{dates, distinct, index, numbers, pick, table_error};
use crate::error::{Error, Result};
use crate::learner::{tended, ByCells, Cells, How, Keeps, Learned, Learner, Makes, Stage, Watch};
use crate::module::{questions, Module};
use crate::sheet::Row;
use crate::tensors::Tensors;

/// Words in the name of a column that says who.
pub(super) const WHO_WORDS: &[&str] = &[
    "user", "customer", "client", "member", "account", "buyer", "shopper", "visitor", "person",
    "people", "who", "reader", "viewer", "player", "patient", "student", "guest",
];
const RATING_WORDS: &[&str] = &["rating", "stars", "score", "grade"];
const AMOUNT_WORDS: &[&str] = &[
    "quantity", "qty", "count", "amount", "units", "times", "clicks", "views", "plays", "minutes",
];

/// How many items a recommender lists, and so how many it is scored on.
pub(super) const TOP: usize = 10;

/// The message for a column that isn't there, for every kind with a target.
pub(super) fn no_column<T>(name: &str) -> Result<T> {
    table_error(format!("there is no column called {}", go_quote(name)))
}

/// Each name's place in names.
pub(super) fn places(names: &[String]) -> HashMap<&str, usize> {
    names
        .iter()
        .enumerate()
        .map(|(i, n)| (n.as_str(), i))
        .collect()
}

/// The cell of row r in column j, trimmed.
pub(super) fn cell(r: Row<'_>, j: usize) -> &str {
    r.cell(j)
}

/// The first of the columns at idx whose words repeat, as a person's or an
/// order's do.
pub(super) fn repeating(c: &Cells, idx: &[usize]) -> Option<usize> {
    idx.iter().copied().find(|&j| {
        let cells = c.column(j);
        !numbers(&cells) && !dates(&cells) && distinct(&cells) < cells.len()
    })
}

/// One thing a person did with an item, and how much.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Event {
    user: usize,
    item: usize,
    value: f32,
}

/// The shape of a recommender, as the file notes it.
#[derive(Clone, Copy, Serialize, Deserialize)]
struct Shape {
    #[serde(rename = "Users")]
    users: usize,
    #[serde(rename = "Items")]
    items: usize,
    #[serde(rename = "Factors")]
    factors: usize,
}

/// Scores every item for a person: how alike their factors are.
struct Factors {
    shape: Shape,
    user: Vec<f32>,
    item: Vec<f32>,
    /// The mean rating, added to every score; 0 for picks.
    mean: f32,
}

impl Module for Factors {
    fn width(&self) -> usize {
        1
    }

    fn answers(&self) -> usize {
        self.shape.items
    }

    fn run(&self, rows: &[f32], out: &mut [f32]) -> Result<()> {
        questions(1, rows)?;
        let k = self.shape.factors;
        for (who, out) in rows.iter().zip(out.chunks_mut(self.shape.items)) {
            // The last person is the average one, for someone not seen.
            let at = (who.max(0.0) as usize).min(self.shape.users - 1);
            let taste = self.user.get(at * k..(at + 1) * k).unwrap_or_default();
            for (o, item) in out.iter_mut().zip(self.item.chunks_exact(k)) {
                *o = taste.iter().zip(item).map(|(a, b)| a * b).sum::<f32>() + self.mean;
            }
        }
        Ok(())
    }
}

fn open(shape: &str, t: &Tensors) -> Result<Arc<dyn Module>> {
    let s: Shape = serde_json::from_str(shape)
        .map_err(|e| Error::Weights(format!("a recommender's shape: {e}")))?;
    let size = |n: usize| n.checked_mul(s.factors).filter(|&n| n > 0);
    let (Some(users), Some(items)) = (size(s.users), size(s.items)) else {
        return Err(Error::Weights("a recommender of nobody or nothing".into()));
    };
    Ok(Arc::new(Factors {
        shape: s,
        user: t.floats_of("User", users)?,
        item: t.floats_of("Item", items)?,
        mean: t.floats_of("Mean", 1)?.first().copied().unwrap_or_default(),
    }))
}

/// Turns picks into how much each person likes each item, one event a
/// pair. Someone who picked an item in many rows likes it more, but the
/// tenth time says less than the second. How many they took in one row
/// says little: a shop orders napkins by the hundred and lamps one at a
/// time, and counting pieces makes everyone's taste napkins. Only when
/// every pair has a single row, as in a table of totals, do the amounts
/// say how much.
fn interest(events: &[Event]) -> Vec<Event> {
    let mut at: HashMap<(usize, usize), usize> = HashMap::new();
    let mut out: Vec<(Event, f32)> = Vec::new();
    for e in events {
        let i = *at.entry((e.user, e.item)).or_insert_with(|| {
            out.push((Event { value: 0.0, ..*e }, 0.0));
            out.len() - 1
        });
        if let Some((pair, rows)) = out.get_mut(i) {
            pair.value += e.value;
            *rows += 1.0;
        }
    }
    let totals = out.len() == events.len();
    out.into_iter()
        .map(|(e, rows)| Event {
            value: f64::from(if totals { e.value } else { rows }).ln_1p() as f32,
            ..e
        })
        .collect()
}

/// Splits events, oldest first, into the last item each person with more
/// than one picked for the first time, and the events of all their other
/// items: those to learn from first. Hiding an item someone keeps picking
/// would ask for one they already have, which nobody needs recommended.
fn hold_last(events: &[Event]) -> (Vec<Event>, Vec<Event>) {
    // Each person's last new item, where they first picked it, and how
    // many items they picked.
    let mut last: HashMap<usize, (usize, usize, usize)> = HashMap::new();
    let mut seen = HashSet::new();
    for (i, e) in events.iter().enumerate() {
        if seen.insert((e.user, e.item)) {
            let l = last.entry(e.user).or_default();
            *l = (e.item, i, l.2 + 1);
        }
    }
    let (mut train, mut held) = (Vec::new(), Vec::new());
    for (i, e) in events.iter().enumerate() {
        let (item, first, items) = last.get(&e.user).copied().unwrap_or_default();
        if items < 2 || item != e.item {
            train.push(*e);
        } else if i == first {
            held.push(*e);
        }
    }
    (train, held)
}

/// Where a table of picks says who, what and how much.
struct Columns {
    who: usize,
    item: usize,
    /// The other columns.
    rest: Vec<usize>,
    /// How much, and whether it is a rating rather than an amount.
    value: Option<(usize, bool)>,
}

impl Columns {
    /// Finds them: the item is the answer column; who is found by its name,
    /// or is the first other column whose values repeat.
    fn of(c: &Cells) -> Result<Columns> {
        let Some(item) = c.find(&c.target) else {
            return no_column(&c.target);
        };
        let others: Vec<usize> = (0..c.header.len()).filter(|&j| j != item).collect();
        let Some(who) = pick(&c.header, &others, WHO_WORDS).or_else(|| repeating(c, &others))
        else {
            return table_error(
                "no column says who picked each item; name one customer, user or member",
            );
        };
        let rest: Vec<usize> = others.into_iter().filter(|&j| j != who).collect();
        let holding = |words| pick(&c.header, &rest, words).filter(|&j| numbers(&c.column(j)));
        let value = holding(RATING_WORDS)
            .map(|j| (j, true))
            .or_else(|| holding(AMOUNT_WORDS).map(|j| (j, false)));
        Ok(Columns {
            who,
            item,
            rest,
            value,
        })
    }

    /// Who picked what, oldest first, by place in users and items. A row
    /// without someone, something or how much is left out.
    fn events(&self, c: &Cells, users: &[String], items: &[String]) -> Vec<Event> {
        let (uid, iid) = (places(users), places(items));
        let one = |i: usize| -> Option<Event> {
            let r = c.rows.get(i)?;
            let value = match self.value {
                None => 1.0,
                Some((j, rating)) => parse_number(r.get(j)?).filter(|&v| rating || v > 0.0)? as f32,
            };
            Some(Event {
                user: *uid.get(cell(r, self.who))?,
                item: *iid.get(cell(r, self.item))?,
                value,
            })
        };
        c.by_date(&self.rest).into_iter().filter_map(one).collect()
    }
}

/// How many factors speak for a person and an item: fewer than there are
/// items, so a person's few picks speak for items like them rather than only
/// for themselves.
fn factors(items: usize) -> usize {
    (items / 4).clamp(2, 32)
}

/// Learns the factors of users people and items items from events.
fn factorize(
    events: &[Event],
    users: usize,
    items: usize,
    ratings: bool,
    w: &dyn Watch,
) -> Result<FittedAls> {
    let mut m = Als::new(factors(items)).ratings(ratings);
    if !ratings {
        // Picks weigh 1+alpha each; a firmer penalty keeps a person of a
        // few picks from fitting only those.
        m = m.l2(10.0).alpha(1.0);
    }
    let of = |f: fn(&Event) -> usize| events.iter().map(f).collect::<Vec<_>>();
    let values: Vec<f64> = events.iter().map(|e| f64::from(e.value)).collect();
    let (who, what) = (of(|e| e.user), of(|e| e.item));
    let mut rng = Rng::seed_from_u64(1);
    tended(w, || {
        Ok(m.fit(users, items, &who, &what, &values, &mut rng)?)
    })
}

/// The share of the held picks among the [`TOP`] items a model of the
/// others offers, leaving out what each person already picked.
fn hit_rate(m: &FittedAls, train: &[Event], held: &[Event]) -> Result<f64> {
    let of = |e: &[Event], f: fn(&Event) -> usize| e.iter().map(f).collect::<Vec<_>>();
    Ok(m.hit_rate(
        &of(train, |e| e.user),
        &of(train, |e| e.item),
        &of(held, |e| e.user),
        &of(held, |e| e.item),
        TOP,
    )?)
}

/// What [`recommend`] makes of a table: the factors of everyone and of every
/// item, beside what each picked.
fn makes(c: &Cells) -> Makes {
    let Ok(at) = Columns::of(c) else {
        return Makes::default();
    };
    let (users, items) = (distinct(&c.column(at.who)), distinct(&c.column(at.item)));
    Makes {
        rows: users + items,
        width: factors(items),
        beside: c.rows.len(),
        ..Makes::default()
    }
}

/// The latest picks, which are what the next ones are most like.
fn latest(c: &Cells) -> Keeps {
    let Ok(at) = Columns::of(c) else {
        return Keeps::Any;
    };
    let mut place = vec![0; c.rows.len()];
    for (k, i) in (0..).zip(c.by_date(&at.rest)) {
        if let Some(p) = place.get_mut(i) {
            *p = k;
        }
    }
    Keeps::Latest(place)
}

/// Learns which items each person will want.
fn recommend(c: &Cells, w: &dyn Watch) -> Result<Learned> {
    let at = Columns::of(c)?;
    let (users, items) = (index(&c.column(at.who)), index(&c.column(at.item)));
    if items.len() < 2 {
        return table_error(format!(
            "the {} column names only one item, so there is nothing to recommend",
            go_quote(&c.target)
        ));
    }
    let mut events = at.events(c, &users, &items);
    if events.is_empty() {
        return table_error("no row says who picked an item");
    }
    let ratings = at.value.is_some_and(|(_, rating)| rating);
    // Score it by hiding the last item each person picked for the first
    // time, then learn from everything.
    let (mut train, held) = hold_last(&events);
    if !ratings {
        (train, events) = (interest(&train), interest(&events));
    }
    let stage = |at| Stage {
        of: 2,
        at,
        whole: w,
    };
    let mut accuracy = 0.0;
    if !held.is_empty() {
        let m = factorize(&train, users.len(), items.len(), ratings, &stage(0))?;
        accuracy = hit_rate(&m, &train, &held)?;
    }
    w.progress(1, 2);
    let m = factorize(&events, users.len(), items.len(), ratings, &stage(1))?;
    let model = keep(&m)?;
    w.progress(2, 2);
    Ok(Learned {
        model,
        columns: vec![Column {
            name: c.header.get(at.who).cloned().unwrap_or_default(),
            kind: KEY.into(),
            values: users,
            ..Column::default()
        }],
        labels: items,
        accuracy,
        ..Learned::default()
    })
}

/// The weights of a factorization, with one person more, the average one:
/// someone it has never seen gets their taste, the items most people like.
fn keep(m: &FittedAls) -> Result<Tensors> {
    let (users, factors) = m.user_factors().shape();
    let shape = Shape {
        users: users + 1,
        items: m.item_factors().rows(),
        factors,
    };
    let floats = |v: &[f64]| v.iter().map(|&v| v as f32).collect::<Vec<f32>>();
    let mut user = floats(m.user_factors().as_slice());
    let average = m.user_factors().col_means();
    user.extend(floats(&average));
    let mut t = Tensors::new();
    t.put_floats("User", &[shape.users, factors], &user);
    let item = floats(m.item_factors().as_slice());
    t.put_floats("Item", &[shape.items, factors], &item);
    t.put_floats("Mean", &[1, 1], &[m.mean() as f32]);
    Ok(t.with_shape(serde_json::to_string(&shape)?))
}

pub static RECOMMENDER: Learner = Learner {
    how: How::Cells(ByCells {
        learn: recommend,
        makes,
        keeps: latest,
    }),
    build: open,
    merge: None,
    holds_back: false,
};

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;
    use crate::learner::Unwatched;

    fn picks(all: &[(usize, usize, f32)]) -> Vec<Event> {
        all.iter()
            .map(|&(user, item, value)| Event { user, item, value })
            .collect()
    }

    #[test]
    fn interest_counts_picks_not_pieces() {
        // One customer bought item 0 once, 1,000 pieces, and item 1 three
        // times, a piece each.
        let got = interest(&picks(&[
            (0, 0, 1000.0),
            (0, 1, 1.0),
            (0, 1, 1.0),
            (0, 1, 1.0),
        ]));
        assert!(got.len() == 2 && got[1].value > got[0].value, "{got:?}");
        // A table of totals has only the amounts to go by.
        let got = interest(&picks(&[(0, 0, 9.0), (0, 1, 1.0)]));
        assert!((got[0].value - 10f32.ln()).abs() < 1e-5 && got[0].value > got[1].value);
    }

    #[test]
    fn hides_the_last_new_item() {
        // User 0 bought 5, then 6, then 5 again; user 1 only ever 5.
        let events = picks(&[
            (0, 5, 0.0),
            (1, 5, 0.0),
            (0, 6, 0.0),
            (0, 5, 0.0),
            (0, 6, 0.0),
            (1, 5, 0.0),
        ]);
        let (train, held) = hold_last(&events);
        assert_eq!(held, picks(&[(0, 6, 0.0)]));
        assert_eq!(
            train,
            picks(&[(0, 5, 0.0), (1, 5, 0.0), (0, 5, 0.0), (1, 5, 0.0)])
        );
    }

    #[test]
    fn says_what_a_table_lacks() {
        let table = |header: &[&str], rows: &[&[&str]], target: &str| Cells {
            header: header.iter().map(|h| (*h).to_owned()).collect(),
            rows: rows.iter().map(|r| r.iter()).collect(),
            target: target.to_owned(),
            ..Cells::default()
        };
        let why = |c: &Cells| recommend(c, &Unwatched).unwrap_err().to_string();
        assert_eq!(
            why(&table(&["who", "item"], &[], "sku")),
            "this table doesn't fit: there is no column called \"sku\""
        );
        assert_eq!(
            why(&table(&["n", "item"], &[&["1", "a"], &["2", "b"]], "item")),
            "this table doesn't fit: no column says who picked each item; name one customer, user or member"
        );
        assert_eq!(
            why(&table(&["who", "item"], &[&["ann", "a"], &["bob", "a"]], "item")),
            "this table doesn't fit: the \"item\" column names only one item, so there is nothing to recommend"
        );
    }
}
