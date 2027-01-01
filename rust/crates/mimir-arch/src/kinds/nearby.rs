// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! Recommend nearby: what customers of the same kind within a distance buy,
//! that this customer doesn't yet.

use std::collections::{BTreeMap, HashMap};
use std::f32::consts::PI;
use std::sync::Arc;

use mimir_data::gorand::{Pcg, Rand};
use mimir_data::schema::{go_lower, parse_number, Column, KEY, NUMBER};
use mimir_data::text::go_quote;
use serde::{Deserialize, Serialize};

use super::cells::{index, numbers, pick, table_error};
use super::recommend::{cell, no_column, places, TOP, WHO_WORDS};
use crate::error::{Error, Result};
use crate::learner::{go_on, ByCells, Cells, How, Keeps, Learned, Learner, Makes, Watch};
use crate::module::{questions, Module};
use crate::tensors::Tensors;

const CATEGORY_WORDS: &[&str] = &[
    "categor", "segment", "type", "class", "industry", "tier", "channel", "group", "kind",
];

/// The Earth's mean radius.
const EARTH_KM: f64 = 6371.0;
/// Marks a latitude or longitude that isn't known. It is far outside any
/// real one.
const NO_PLACE: f32 = 999.0;
/// Names the question's distance, in kilometres.
pub const RADIUS_COLUMN: &str = "radius_km";
/// The most customers × products, the size of the table of who buys what
/// that a model keeps.
const MOST_CELLS: usize = 10_000_000;
/// The most products a model tells apart.
const MOST_PRODUCTS: usize = 1000;
/// How many customers of the same kind the default distance reaches for a
/// typical customer.
const NEIGHBOURS: usize = 10;
/// The most customers the default distance is worked out from, and the most
/// a model is scored on.
const SAMPLED: usize = 300;
const SCORED: usize = 2000;
/// The distance when nothing says how far apart customers are.
const USUAL_KM: f64 = 25.0;

/// The shape of a nearby recommender, as the file notes it.
#[derive(Clone, Copy, Serialize, Deserialize)]
struct Shape {
    customers: usize,
    products: usize,
    categories: usize,
}

/// A place on Earth, in radians, with its latitude's cosine.
#[derive(Clone, Copy)]
struct Spot {
    lat: f32,
    lon: f32,
    cos: f32,
}

impl Spot {
    fn new(lat: f32, lon: f32) -> Option<Spot> {
        // No latitude is 2 radians or more.
        (lat.abs() < 2.0).then(|| Spot {
            lat,
            lon,
            cos: lat.cos(),
        })
    }

    /// Half the chord between two places, squared: it grows with distance,
    /// and is within sin²(r/2R) for those within r (haversine).
    fn apart(&self, o: &Spot) -> f32 {
        let half = |v: f32| (v * 0.5).sin().powi(2);
        half(o.lat - self.lat) + self.cos * o.cos * half(o.lon - self.lon)
    }
}

/// Scores products for a customer from what customers of the same category
/// within a distance buy. A question is the customer's place in the list,
/// the category's, a latitude and longitude in degrees, and the distance
/// in kilometres. A latitude or longitude not given takes the customer's
/// own; an unknown category takes the customer's own, and with neither,
/// customers of every category count. Without a place, every customer
/// counts, near or far. A product more nearby customers buy scores more,
/// and one the customer already buys far less.
struct Nearby {
    shape: Shape,
    /// Each customer's place, when known; the last is one it hasn't seen.
    spots: Vec<Option<Spot>>,
    /// Each customer's category; that past the last when unknown.
    category: Vec<usize>,
    /// What each customer bought, one after another, and where each one's
    /// list ends.
    bought: Vec<u32>,
    ends: Vec<usize>,
    /// The share of a category's customers who buy each product; the last
    /// row is over every customer.
    share: Vec<f32>,
}

impl Nearby {
    /// The products customer u buys.
    fn buys(&self, u: usize) -> &[u32] {
        let from = u
            .checked_sub(1)
            .and_then(|p| self.ends.get(p))
            .copied()
            .unwrap_or(0);
        let to = self.ends.get(u).copied().unwrap_or(0);
        self.bought.get(from..to).unwrap_or_default()
    }

    fn answer(&self, q: [f32; 5], out: &mut [f32]) {
        let [who, category, lat, lon, km] = q;
        let s = &self.shape;
        // An empty cell is someone, somewhere or something not known.
        let place = |v: f32, last: usize| {
            if v.is_nan() {
                last
            } else {
                (v.max(0.0) as usize).min(last)
            }
        };
        let who = place(who, s.customers);
        let given = lat.abs() < 90.000_001 && lon.abs() < 180.000_001;
        let here = if given {
            Spot::new(lat * (PI / 180.0), lon * (PI / 180.0))
        } else {
            self.spots.get(who).copied().flatten()
        };
        let category = match place(category, s.categories) {
            c if c < s.categories => c,
            _ => self.category.get(who).copied().unwrap_or(s.categories),
        };
        let reach = (km.max(0.01) / (2.0 * EARTH_KM) as f32).min(PI / 2.0);
        let limit = reach.sin() * reach.sin() + 1e-12;
        out.fill(0.0);
        for (u, (spot, c)) in self.spots.iter().zip(&self.category).enumerate() {
            let near = match (&here, spot) {
                (None, _) => true,
                (Some(h), Some(s)) => h.apart(s) < limit,
                (Some(_), None) => false,
            };
            if u == who || !near || (category < s.categories && *c != category) {
                continue;
            }
            for &p in self.buys(u) {
                if let Some(n) = out.get_mut(p as usize) {
                    *n += 1.0;
                }
            }
        }
        // Nearby customers count first; how common a product is in the
        // category breaks ties and answers when nobody is near.
        let share = self
            .share
            .iter()
            .skip(category.min(s.categories) * s.products);
        for (n, share) in out.iter_mut().zip(share) {
            *n = (*n + 1.0).ln() + share * 1e-3;
        }
        for &p in self.buys(who) {
            if let Some(n) = out.get_mut(p as usize) {
                *n -= 1e3;
            }
        }
    }
}

impl Module for Nearby {
    fn width(&self) -> usize {
        5
    }

    fn answers(&self) -> usize {
        self.shape.products
    }

    fn run(&self, rows: &[f32], out: &mut [f32]) -> Result<()> {
        questions(5, rows)?;
        for (q, out) in rows
            .as_chunks::<5>()
            .0
            .iter()
            .zip(out.chunks_mut(self.shape.products))
        {
            self.answer(*q, out);
        }
        Ok(())
    }
}

fn open(shape: &str, t: &Tensors) -> Result<Arc<dyn Module>> {
    let s: Shape = serde_json::from_str(shape)
        .map_err(|e| Error::Weights(format!("a nearby recommender's shape: {e}")))?;
    let too_big = || Error::Weights("a nearby recommender too large to be one".into());
    let people = s.customers.checked_add(1).ok_or_else(too_big)?;
    let of = |rows: usize| rows.checked_mul(s.products).ok_or_else(too_big);
    if s.products == 0 {
        return Err(Error::Weights("a nearby recommender of no products".into()));
    }
    let buys = t.floats_of("Buys", of(people)?)?;
    let share = t.floats_of(
        "Share",
        of(s.categories.checked_add(1).ok_or_else(too_big)?)?,
    )?;
    let (lat, lon) = (t.floats_of("Lat", people)?, t.floats_of("Lon", people)?);
    let (mut bought, mut ends) = (Vec::new(), Vec::with_capacity(people));
    for row in buys.chunks_exact(s.products) {
        bought.extend(
            (0u32..)
                .zip(row)
                .filter(|(_, b)| **b != 0.0)
                .map(|(p, _)| p),
        );
        ends.push(bought.len());
    }
    Ok(Arc::new(Nearby {
        shape: s,
        spots: lat
            .iter()
            .zip(&lon)
            .map(|(a, o)| Spot::new(*a, *o))
            .collect(),
        category: t
            .floats_of("Cat", people)?
            .iter()
            .map(|c| c.max(0.0) as usize)
            .collect(),
        bought,
        ends,
        share,
    }))
}

/// A customer's place in radians, with its latitude's cosine.
#[derive(Clone, Copy)]
struct Home {
    lat: f64,
    lon: f64,
    cos: f64,
}

impl Home {
    fn km(&self, o: &Home) -> f64 {
        let half = |v: f64| (v / 2.0).sin().powi(2);
        let a = half(o.lat - self.lat) + self.cos * o.cos * half(o.lon - self.lon);
        2.0 * EARTH_KM * a.min(1.0).sqrt().asin()
    }
}

/// What a table says of its customers, before it is a model.
struct Market {
    home: Vec<Option<Home>>,
    /// Each customer's category; that past the last when unknown.
    category: Vec<usize>,
    categories: usize,
    /// The products each customer buys, in order.
    buys: Vec<Vec<usize>>,
    products: usize,
    /// The share of each category's customers who buy each product, and
    /// last that of every customer.
    share: Vec<f32>,
}

impl Market {
    /// Whether v is of the kind of customer u, or u's kind isn't known.
    fn alike(&self, u: usize, v: usize) -> bool {
        let of = |u: usize| self.category.get(u).copied().unwrap_or(self.categories);
        of(u) >= self.categories || of(u) == of(v)
    }

    /// Whether the product hidden, taken from what customer u buys, is
    /// among the [`TOP`] the model would offer them within km.
    fn offers(&self, u: usize, km: f64, hidden: usize) -> bool {
        let home = self.home.get(u).copied().flatten();
        let mut count = vec![0u32; self.products];
        for (v, (there, buys)) in self.home.iter().zip(&self.buys).enumerate() {
            let near = match (&home, there) {
                (None, _) => true,
                (Some(h), Some(t)) => h.km(t) <= km,
                (Some(_), None) => false,
            };
            if v != u && self.alike(u, v) && near {
                for &p in buys {
                    if let Some(n) = count.get_mut(p) {
                        *n += 1;
                    }
                }
            }
        }
        let category = self.category.get(u).copied().unwrap_or(self.categories);
        let score: Vec<f64> = count
            .iter()
            .zip(self.share.iter().skip(category * self.products))
            .map(|(n, share)| f64::from(n + 1).ln() + 1e-3 * f64::from(*share))
            .collect();
        let bought = self.buys.get(u).map_or(&[][..], Vec::as_slice);
        let Some(&mine) = score.get(hidden) else {
            return false;
        };
        let ahead = score
            .iter()
            .enumerate()
            .filter(|&(p, &s)| {
                (s > mine || (s == mine && p < hidden)) && (p == hidden || !bought.contains(&p))
            })
            .count();
        ahead < TOP
    }

    /// A distance that reaches about [`NEIGHBOURS`] customers of the same
    /// category for a typical customer, rounded to a round number of
    /// kilometres.
    fn usual_radius(&self, r: &mut Rand) -> f64 {
        let placed: Vec<(usize, Home)> = self
            .home
            .iter()
            .enumerate()
            .filter_map(|(u, h)| Some((u, (*h)?)))
            .collect();
        if placed.len() < 2 {
            return USUAL_KM;
        }
        let sample: Vec<(usize, Home)> = if placed.len() > SAMPLED {
            let order = r.perm(placed.len());
            let some = order.iter().take(SAMPLED);
            some.filter_map(|&k| placed.get(k).copied()).collect()
        } else {
            placed.clone()
        };
        let mut reach: Vec<f64> = sample
            .iter()
            .filter_map(|(u, home)| {
                let mut km: Vec<f64> = placed
                    .iter()
                    .filter(|(v, _)| v != u && self.alike(*u, *v))
                    .map(|(_, there)| home.km(there))
                    .collect();
                let at = NEIGHBOURS.min(km.len()).checked_sub(1)?;
                Some(*km.select_nth_unstable_by(at, f64::total_cmp).1)
            })
            .collect();
        reach.sort_by(f64::total_cmp);
        let Some(&km) = reach.get(reach.len() / 2) else {
            return USUAL_KM;
        };
        [
            1.0, 2.0, 5.0, 10.0, 15.0, 20.0, 25.0, 30.0, 40.0, 50.0, 75.0, 100.0, 150.0, 200.0,
            300.0, 500.0, 1000.0,
        ]
        .into_iter()
        .find(|round| km <= *round)
        .unwrap_or(2000.0)
    }

    /// How often one product hidden from a customer who bought several is
    /// among those offered.
    fn hit_rate(&mut self, km: f64, r: &mut Rand, w: &dyn Watch) -> Result<f64> {
        let (mut hits, mut tried) = (0, 0);
        for u in r.perm(self.buys.len()) {
            if tried == SCORED {
                break;
            }
            let Some(mine) = self.buys.get_mut(u).filter(|b| b.len() > 1) else {
                continue;
            };
            go_on(w)?;
            let at = r.int_n(mine.len());
            let hidden = mine.remove(at);
            hits += usize::from(self.offers(u, km, hidden));
            if let Some(mine) = self.buys.get_mut(u) {
                mine.insert(at, hidden);
            }
            tried += 1;
        }
        Ok(hits as f64 / tried.max(1) as f64)
    }
}

/// Where a table says who bought what, and where they are.
struct Columns {
    who: usize,
    item: usize,
    lat: usize,
    lon: usize,
    category: Option<usize>,
}

/// Whether a column's name says it holds one of the two sides of a place:
/// it is one of words, starts or ends with one, or holds the long one.
fn names_place(name: &str, words: &[&str], long: &str) -> bool {
    let part = |w: &&str| {
        name == *w
            || name.strip_prefix(w).is_some_and(|r| r.starts_with('_'))
            || name.strip_suffix(w).is_some_and(|r| r.ends_with('_'))
    };
    name.contains(long) || words.iter().any(part)
}

impl Columns {
    /// Finds them: the product is the answer column, and the others are
    /// known by their names.
    fn of(c: &Cells) -> Result<Columns> {
        let Some(item) = c.find(&c.target) else {
            return no_column(&c.target);
        };
        let name = |j: usize| go_lower(c.header.get(j).map_or("", String::as_str));
        let others: Vec<usize> = (0..c.header.len()).filter(|&j| j != item).collect();
        let place = |words: &[&str], long: &str| {
            let at = others.iter().copied();
            at.into_iter()
                .find(|&j| names_place(&name(j), words, long))
                .filter(|&j| numbers(&c.column(j)))
        };
        let (Some(lat), Some(lon)) = (
            place(&["lat"], "latitude"),
            place(&["lon", "lng"], "longitude"),
        ) else {
            return table_error("no columns give each customer's latitude and longitude; name them latitude and longitude, in degrees");
        };
        let rest: Vec<usize> = others
            .iter()
            .copied()
            .filter(|&j| j != lat && j != lon)
            .collect();
        let Some(who) = pick(&c.header, &rest, WHO_WORDS) else {
            return table_error(
                "no column says who bought each product; name one customer, client or account",
            );
        };
        let category = rest.iter().copied().find(|&j| {
            j != who && CATEGORY_WORDS.iter().any(|w| name(j).contains(w)) && !numbers(&c.column(j))
        });
        Ok(Columns {
            who,
            item,
            lat,
            lon,
            category,
        })
    }

    /// The names of the customers, products and categories, the most common
    /// first.
    fn names(&self, c: &Cells) -> Result<[Vec<String>; 3]> {
        let (customers, products) = (index(&c.column(self.who)), index(&c.column(self.item)));
        let target = go_quote(&c.target);
        if products.len() < 2 {
            return table_error(format!(
                "the {target} column names only one product, so there is nothing to recommend"
            ));
        }
        if products.len() > MOST_PRODUCTS {
            return table_error(format!(
                "the {target} column names {} products; at most {MOST_PRODUCTS} can be recommended",
                products.len()
            ));
        }
        if (customers.len() + 1) * products.len() > MOST_CELLS {
            return table_error(format!("{} customers and {} products are too many to keep; at most {MOST_CELLS} customers × products", customers.len(), products.len()));
        }
        let categories = self.category.map_or(Vec::new(), |j| index(&c.column(j)));
        Ok([customers, products, categories])
    }

    /// What the table says of each customer: the middle of the places
    /// their rows name, their most common category, and what they buy.
    fn market(&self, c: &Cells, names: &[Vec<String>; 3]) -> Market {
        #[derive(Clone, Default)]
        struct Seen {
            lat: f64,
            lon: f64,
            places: usize,
            categories: BTreeMap<usize, usize>,
            buys: Vec<usize>,
        }
        let [customers, products, categories] = names;
        let (uid, pid, cid) = (places(customers), places(products), places(categories));
        let of = |ids: &HashMap<&str, usize>, r, j| ids.get(cell(r, j)).copied();
        let mut seen = vec![Seen::default(); customers.len()];
        for r in &c.rows {
            let Some(s) = of(&uid, r, self.who).and_then(|u| seen.get_mut(u)) else {
                continue;
            };
            s.buys.extend(of(&pid, r, self.item));
            if let Some(k) = self.category.and_then(|j| of(&cid, r, j)) {
                *s.categories.entry(k).or_default() += 1;
            }
            let number = |j: usize| parse_number(cell(r, j));
            if let (Some(y), Some(x)) = (number(self.lat), number(self.lon)) {
                if y.abs() <= 90.0 && x.abs() <= 180.0 && (y != 0.0 || x != 0.0) {
                    (s.lat, s.lon, s.places) = (s.lat + y, s.lon + x, s.places + 1);
                }
            }
        }
        let mut m = Market {
            home: Vec::with_capacity(seen.len()),
            category: Vec::with_capacity(seen.len()),
            categories: categories.len(),
            buys: Vec::with_capacity(seen.len()),
            products: products.len(),
            share: Vec::new(),
        };
        for mut s in seen {
            let n = s.places as f64;
            m.home.push((s.places > 0).then(|| {
                let (lat, lon) = ((s.lat / n).to_radians(), (s.lon / n).to_radians());
                let cos = lat.cos();
                Home { lat, lon, cos }
            }));
            // The first of those as common, which is the commonest over
            // all customers.
            let mut best = (categories.len(), 0);
            for (k, n) in s.categories {
                if n > best.1 {
                    best = (k, n);
                }
            }
            m.category.push(best.0);
            s.buys.sort_unstable();
            s.buys.dedup();
            m.buys.push(s.buys);
        }
        m.share = shares(&m);
        m
    }
}

/// The share of each category's customers who buy each product, and last
/// that of every customer.
fn shares(m: &Market) -> Vec<f32> {
    let mut size = vec![0usize; m.categories + 1];
    let mut share = vec![0f32; size.len() * m.products];
    for (&category, buys) in m.category.iter().zip(&m.buys) {
        let own = (category < m.categories).then_some(category);
        for k in own.into_iter().chain([m.categories]) {
            if let Some(n) = size.get_mut(k) {
                *n += 1;
            }
            for p in buys {
                if let Some(s) = share.get_mut(k * m.products + p) {
                    *s += 1.0;
                }
            }
        }
    }
    for (row, n) in share.chunks_mut(m.products.max(1)).zip(size) {
        row.iter_mut().for_each(|s| *s /= n.max(1) as f32);
    }
    share
}

/// What [`nearby`] makes of a table: which products each customer buys, and
/// one more row for someone it hasn't seen.
fn makes(c: &Cells) -> Makes {
    let Ok([customers, products, categories]) = Columns::of(c).and_then(|at| at.names(c)) else {
        return Makes::default();
    };
    Makes {
        rows: customers.len() + categories.len() + 2,
        width: products.len(),
        ..Makes::default()
    }
}

/// Everything a customer bought, or nothing of it, as what they buy is
/// compared with what others do.
fn keeps(c: &Cells) -> Keeps {
    Columns::of(c).map_or(Keeps::Any, |at| Keeps::Whole(at.who))
}

/// Learns what customers of each category buy where.
fn nearby(c: &Cells, w: &dyn Watch) -> Result<Learned> {
    let at = Columns::of(c)?;
    let names = at.names(c)?;
    let mut m = at.market(c, &names);
    w.progress(1, 3);
    go_on(w)?;
    let mut r = Rand::new(Pcg::new(7, 11));
    let radius = m.usual_radius(&mut r);
    let accuracy = m.hit_rate(radius, &mut r, w)?;
    w.progress(2, 3);
    let model = keep(&m)?;
    w.progress(3, 3);
    let [customers, products, categories] = names;
    let name = |j: usize| c.header.get(j).cloned().unwrap_or_default();
    let key = |name: String, values: Vec<String>| Column {
        name,
        kind: KEY.into(),
        values,
        ..Column::default()
    };
    let number = |name: String, fill: f64| Column {
        name,
        kind: NUMBER.into(),
        fill,
        ..Column::default()
    };
    Ok(Learned {
        model,
        columns: vec![
            key(name(at.who), customers),
            key(
                at.category.map_or("customer_category".to_owned(), name),
                categories,
            ),
            number(name(at.lat), f64::from(NO_PLACE)),
            number(name(at.lon), f64::from(NO_PLACE)),
            number(RADIUS_COLUMN.to_owned(), radius),
        ],
        labels: products,
        accuracy,
        ..Learned::default()
    })
}

/// The tables of a model, each with a last row for a customer it hasn't
/// seen: nowhere, of no category, who bought nothing.
fn keep(m: &Market) -> Result<Tensors> {
    let people = m.home.len() + 1;
    let mut t = Tensors::new();
    let mut column = |name: &str, known: Vec<f32>, unseen: f32| {
        let all: Vec<f32> = known.into_iter().chain([unseen]).collect();
        t.put_floats(name, &[people, 1], &all);
    };
    let side = |f: fn(&Home) -> f64| {
        let of = |h: &Option<Home>| h.as_ref().map_or(NO_PLACE, |h| f(h) as f32);
        m.home.iter().map(of).collect::<Vec<f32>>()
    };
    column("Lat", side(|h| h.lat), NO_PLACE);
    column("Lon", side(|h| h.lon), NO_PLACE);
    let category = m.category.iter().map(|&k| k as f32).collect();
    column("Cat", category, m.categories as f32);
    let mut buys = vec![0f32; people * m.products];
    for (row, mine) in buys.chunks_mut(m.products.max(1)).zip(&m.buys) {
        for &p in mine {
            if let Some(b) = row.get_mut(p) {
                *b = 1.0;
            }
        }
    }
    t.put_floats("Buys", &[people, m.products], &buys);
    t.put_floats("Share", &[m.categories + 1, m.products], &m.share);
    let shape = Shape {
        customers: m.home.len(),
        products: m.products,
        categories: m.categories,
    };
    Ok(t.with_shape(serde_json::to_string(&shape)?))
}

pub static NEARBY: Learner = Learner {
    how: How::Cells(ByCells {
        learn: nearby,
        makes,
        keeps,
    }),
    build: open,
    merge: None,
    holds_back: false,
};

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn knows_a_place_by_its_name() {
        let lon = |name: &str| names_place(name, &["lon", "lng"], "longitude");
        for name in ["lon", "lng", "shop_lon", "lng_x", "the longitude"] {
            assert!(lon(name), "{name}");
        }
        for name in ["long", "salon", "alone"] {
            assert!(!lon(name), "{name}");
        }
    }
}
