// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! "Offer too": the products and promos a customer doesn't buy yet that
//! customers like them do, as internal/forecast's products.go and
//! offers.go work them out. A plan picks whom to compare with: everyone,
//! the customers within some kilometres, or a branch, and whether only
//! customers of the same kind count. With too few to compare with, the
//! circle widens and the reason says so.

use std::collections::{HashMap, HashSet};
use std::rc::Rc;

use mimir_data::gomath;
use serde_json::{Map, Value};

use crate::forecast::{equal_fold, go_lower, go_max, go_min, part, Customer, History};
use crate::gosort::{compare_f64, sort_func};
use crate::reasons::Part;

/// The most products one customer is offered: Go's `MaxSuggestions`.
const MAX_SUGGESTIONS: usize = 3;
/// A circle needs this many customers who buy named products.
const MIN_PEERS: i64 = 5;
/// An item needs this many buyers in the circle, and this share of it.
const MIN_BUYERS: i64 = 3;
const MIN_SHARE: f64 = 0.3;
/// The widest circle a plan can ask for, in kilometres: Go's `MaxKm`.
pub const MAX_KM: f64 = 200.0;
/// The most promos one customer is offered.
const MAX_OFFER_PROMOS: usize = 1;

/// Compare with the customers within some kilometres.
pub const SCOPE_NEAR: &str = "near";
/// Compare with the customers of a branch.
pub const SCOPE_BRANCH: &str = "branch";

/// Go's `Scope`: whom a customer is compared with.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Scope {
    /// "" for everyone, `SCOPE_NEAR` or `SCOPE_BRANCH`.
    pub mode: String,
    pub km: f64,
    /// With `SCOPE_BRANCH`, the branch everyone is compared with; ""
    /// compares each customer with their own.
    pub branch: String,
    /// Whether only customers of the same kind count.
    pub same_kind: bool,
}

/// Go's `Place`: what a plan's customer list says of a customer.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Place {
    pub lat: f64,
    pub lon: f64,
    pub located: bool,
    pub kind: String,
    pub branch: String,
}

/// Go's `Suggestion`: one item offered, and how many of how many
/// customers compared with buy it (0 when no circle was counted).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Suggestion {
    pub item: String,
    pub promo: bool,
    pub buyers: i64,
    pub peers: i64,
}

impl Suggestion {
    /// As Go keeps it in JSON.
    pub fn to_json(&self) -> Value {
        let mut m = Map::new();
        m.insert("item".into(), self.item.as_str().into());
        if self.promo {
            m.insert("promo".into(), true.into());
        }
        if self.buyers != 0 {
            m.insert("buyers".into(), self.buyers.into());
        }
        if self.peers != 0 {
            m.insert("peers".into(), self.peers.into());
        }
        Value::Object(m)
    }
}

/// Go's `Offer`: what a customer is offered, and why.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Offer {
    pub products: Vec<String>,
    pub promos: Vec<String>,
    pub items: Vec<Suggestion>,
    pub parts: Vec<Part>,
    /// Whether the circle asked for had too few to compare with.
    pub widened: bool,
}

/// Go's `together`: which products each customer bought, and how many
/// customers bought each one and each pair. A product is its place in
/// `names`, which are in order.
#[derive(Clone, Debug, Default)]
pub(crate) struct Together {
    names: Vec<String>,
    bought: HashMap<String, Vec<usize>>,
    /// How many customers bought each product.
    alone: Vec<u32>,
    /// For each product, the ones bought with it and by how many.
    with: Vec<HashMap<usize, u32>>,
}

impl Together {
    fn of(h: &History) -> Together {
        let names: HashSet<&str> = h
            .customers
            .values()
            .flat_map(|c| &c.orders)
            .flat_map(|o| &o.products)
            .map(String::as_str)
            .collect();
        let mut names: Vec<String> = names.into_iter().map(str::to_owned).collect();
        names.sort_unstable();
        let place: HashMap<&str, usize> = names
            .iter()
            .enumerate()
            .map(|(i, n)| (n.as_str(), i))
            .collect();
        let mut t = Together {
            alone: vec![0; names.len()],
            with: vec![HashMap::new(); names.len()],
            ..Together::default()
        };
        for (id, c) in &h.customers {
            let mut mine: Vec<usize> = c
                .orders
                .iter()
                .flat_map(|o| &o.products)
                .filter_map(|p| place.get(p.as_str()).copied())
                .collect();
            mine.sort_unstable();
            mine.dedup();
            if mine.is_empty() {
                continue;
            }
            for &a in &mine {
                if let Some(n) = t.alone.get_mut(a) {
                    *n += 1;
                }
                let Some(with) = t.with.get_mut(a) else {
                    continue;
                };
                for &b in mine.iter().filter(|&&b| b != a) {
                    *with.entry(b).or_insert(0) += 1;
                }
            }
            t.bought.insert(id.clone(), mine);
        }
        t.names = names;
        t
    }

    fn name(&self, p: usize) -> &str {
        self.names.get(p).map_or("", String::as_str)
    }

    /// The products customer `id` bought.
    fn of_customer(&self, id: &str) -> &[usize] {
        self.bought.get(id).map_or(&[], Vec::as_slice)
    }

    /// The share of the buyers of `q` who also bought `p`.
    fn share(&self, p: usize, q: usize) -> f64 {
        let both = self.with.get(q).and_then(|w| w.get(&p)).copied();
        match (both, self.alone.get(q)) {
            (Some(b), Some(&n)) if n > 0 => f64::from(b) / f64::from(n),
            _ => 0.0,
        }
    }

    /// Go's `Suggest`: up to three products the buyer of `mine` hasn't
    /// bought that customers who buy what they buy often buy too. One
    /// needs at least two such customers.
    fn suggest(&self, mine: &[usize]) -> Vec<usize> {
        if mine.is_empty() {
            return Vec::new();
        }
        let mut scores: HashMap<usize, (f64, u32)> = HashMap::new();
        for &q in mine {
            let (Some(with), Some(&n)) = (self.with.get(q), self.alone.get(q)) else {
                continue;
            };
            for (&p, &b) in with {
                if mine.binary_search(&p).is_err() {
                    let s = scores.entry(p).or_insert((0.0, 0));
                    s.0 += f64::from(b) / f64::from(n);
                    s.1 = s.1.max(b);
                }
            }
        }
        let mut all: Vec<(usize, f64)> = scores
            .into_iter()
            .filter(|(_, (_, n))| *n >= 2)
            .map(|(p, (score, _))| (p, score / mine.len() as f64))
            .collect();
        all.sort_unstable_by(|a, b| compare_f64(b.1, a.1).then(a.0.cmp(&b.0)));
        all.into_iter()
            .take(MAX_SUGGESTIONS)
            .take_while(|&(_, score)| score >= 0.25)
            .map(|(p, _)| p)
            .collect()
    }
}

/// Go's `circle`: one way of picking whom to compare with.
#[derive(Clone, Debug, Default, Eq, Hash, PartialEq)]
struct Circle {
    mode: String,
    branch: String,
    kind: String,
}

/// Go's `circleCounts`: how many are in a circle, how many of them buy
/// named products, and how many buy each product or joined each promo.
#[derive(Clone, Debug, Default)]
struct Counts {
    peers: i64,
    with_products: i64,
    products: HashMap<usize, i64>,
    promos: Vec<i64>,
}

/// Go's `Offers`: works out Offer too for the customers of a plan.
pub struct Offers<'a> {
    h: &'a History,
    scope: Scope,
    places: &'a HashMap<String, Place>,
    today: i64,
    days: i64,
    together: Option<&'a Together>,
    /// The customers with an order in the year before today, in order.
    active: Vec<&'a str>,
    /// The promos that can be offered now, in order.
    promos: Vec<&'a str>,
    /// For each customer who joined any of them, which ones.
    joined: HashMap<&'a str, Vec<bool>>,
    /// The active customers by where they are, in squares of `cell`
    /// degrees.
    grid: HashMap<(i64, i64), Vec<&'a str>>,
    cell: f64,
    /// Circles that are the same for every customer, once counted.
    cache: HashMap<Circle, Rc<Counts>>,
}

static NO_PLACE: Place = Place {
    lat: 0.0,
    lon: 0.0,
    located: false,
    kind: String::new(),
    branch: String::new(),
};

impl History {
    /// Go's `Offers`: readies Offer too for a plan made on day `today`
    /// for `days` days.
    pub fn offers<'a>(
        &'a self,
        mut scope: Scope,
        places: &'a HashMap<String, Place>,
        today: i64,
        days: i64,
    ) -> Offers<'a> {
        if scope.km <= 0.0 {
            scope.km = 5.0;
        }
        scope.km = scope.km.min(MAX_KM);
        let mut active: Vec<&str> = self
            .customers
            .iter()
            .filter(|(_, c)| c.orders.last().is_some_and(|o| today - o.day <= 365))
            .map(|(id, _)| id.as_str())
            .collect();
        active.sort_unstable();
        let mut o = Offers {
            h: self,
            cell: scope.km / 111.0,
            scope,
            places,
            today,
            days: days.max(1),
            together: (self.products > 0).then(|| self.pairs.get_or_init(|| Together::of(self))),
            active,
            promos: Vec::new(),
            joined: HashMap::new(),
            grid: HashMap::new(),
            cache: HashMap::new(),
        };
        o.find_promos();
        if o.scope.mode == SCOPE_NEAR {
            for &id in &o.active {
                if let Some(p) = places.get(id).filter(|p| p.located) {
                    let k = square(p.lat, p.lon, o.cell);
                    o.grid.entry(k).or_default().push(id);
                }
            }
        }
        o
    }
}

/// Go's `cellOf`.
fn square(lat: f64, lon: f64, cell: f64) -> (i64, i64) {
    ((lat / cell).floor() as i64, (lon / cell).floor() as i64)
}

/// Go's `km`: the great-circle distance between two places.
fn km(lat1: f64, lon1: f64, lat2: f64, lon2: f64) -> f64 {
    const R: f64 = 6371.0;
    let rad = std::f64::consts::PI / 180.0;
    let (dlat, dlon) = ((lat2 - lat1) * rad, (lon2 - lon1) * rad);
    let (slat, slon) = (gomath::sin(dlat / 2.0), gomath::sin(dlon / 2.0));
    let a = slat * slat + gomath::cos(lat1 * rad) * gomath::cos(lat2 * rad) * slon * slon;
    2.0 * R * gomath::asin(go_min(1.0, a.sqrt()))
}

impl<'a> Offers<'a> {
    /// Go's `findPromos`: the promos that can be offered, and who joined
    /// each. With a promo list, those running in the plan's days; else
    /// those the orders name in the last 30 days.
    fn find_promos(&mut self) {
        let h = self.h;
        if !h.promoted() && h.promo_column.is_empty() {
            return;
        }
        let names: HashSet<&str> = if h.promoted() {
            h.promo_list
                .iter()
                .filter(|p| p.start < self.today + self.days && p.end >= self.today)
                .map(|p| p.name.as_str())
                .collect()
        } else {
            self.active
                .iter()
                .filter_map(|id| h.customers.get(*id))
                .flat_map(|c| &c.orders)
                .filter(|o| o.day >= self.today - 30 && o.day < self.today + 1)
                .flat_map(|o| &o.promos)
                .map(String::as_str)
                .collect()
        };
        self.promos = names.into_iter().collect();
        self.promos.sort_unstable();
        if self.promos.is_empty() {
            return;
        }
        for &id in &self.active {
            let Some(c) = h.customers.get(id) else {
                continue;
            };
            let joined: Vec<bool> = self
                .promos
                .iter()
                .map(|n| self.joined_promo(c, n))
                .collect();
            if joined.contains(&true) {
                self.joined.insert(id, joined);
            }
        }
    }

    /// Go's `joinedPromo`: whether c joined promo `name`, by an order
    /// naming it or, without a promo column, by one while a promo of that
    /// name open to them ran.
    fn joined_promo(&self, c: &Customer, name: &str) -> bool {
        if !self.h.promo_column.is_empty() {
            return c.orders.iter().any(|o| o.promos.iter().any(|p| p == name));
        }
        self.h
            .promo_list
            .iter()
            .any(|p| p.name == name && p.opens_to(c) && self.h.joined(c, p))
    }

    fn place(&self, id: &str) -> &'a Place {
        self.places.get(id).unwrap_or(&NO_PLACE)
    }

    fn kind_of(&self, id: &str) -> &'a str {
        match self.h.customers.get(id) {
            Some(c) if !c.kind.is_empty() => &c.kind,
            _ => &self.place(id).kind,
        }
    }

    fn branch_of(&self, id: &str) -> &'a str {
        let b = &self.place(id).branch;
        if !b.is_empty() {
            return b;
        }
        self.h.customers.get(id).map_or("", |c| &c.branch)
    }

    /// Go's `who`: a circle worded for a reason.
    fn who(&self, c: &Circle) -> Part {
        let km = format!("{}", self.scope.km);
        let (near, branch) = (c.mode == SCOPE_NEAR, c.mode == SCOPE_BRANCH);
        let group = ("group", c.kind.clone());
        let in_branch = ("branch", c.branch.clone());
        match (c.kind.is_empty(), near, branch) {
            (false, true, _) => part("who.kind_near", &[group, ("km", km)]),
            (false, _, true) => part("who.kind_branch", &[group, in_branch]),
            (false, _, _) => part("who.kind", &[group]),
            (true, true, _) => part("who.near", &[("km", km)]),
            (true, _, true) => part("who.branch", &[in_branch]),
            _ => part("who.all", &[]),
        }
    }

    /// Whether customer `q` is of circle c, wherever they are.
    fn belongs(&self, q: &str, c: &Circle) -> bool {
        (c.mode != SCOPE_BRANCH || equal_fold(self.branch_of(q), &c.branch))
            && (c.kind.is_empty() || equal_fold(self.kind_of(q), &c.kind))
    }

    /// The customers near customer `id`, themselves too.
    fn near(&self, id: &str) -> Vec<&'a str> {
        let p = self.place(id);
        let across = (1.0 / go_max(gomath::cos(p.lat * std::f64::consts::PI / 180.0), 0.05)).ceil();
        let across = across as i64;
        let k = square(p.lat, p.lon, self.cell);
        let mut out = Vec::new();
        for i in -1..=1 {
            for j in -across..=across {
                let Some(ids) = self.grid.get(&(k.0 + i, k.1 + j)) else {
                    continue;
                };
                out.extend(ids.iter().copied().filter(|q| {
                    let at = self.place(q);
                    km(p.lat, p.lon, at.lat, at.lon) <= self.scope.km
                }));
            }
        }
        out
    }

    /// Counts who among `ids` in circle c buys each product and joined
    /// each promo.
    fn count<'b>(&self, ids: impl Iterator<Item = &'b str>, c: &Circle) -> Counts {
        let mut n = Counts {
            promos: vec![0; self.promos.len()],
            ..Counts::default()
        };
        for q in ids.filter(|q| self.belongs(q, c)) {
            n.peers += 1;
            let ps = self.together.map_or(&[][..], |t| t.of_customer(q));
            n.with_products += i64::from(!ps.is_empty());
            for &p in ps {
                *n.products.entry(p).or_insert(0) += 1;
            }
            if let Some(joined) = self.joined.get(q) {
                for (n, &yes) in n.promos.iter_mut().zip(joined) {
                    *n += i64::from(yes);
                }
            }
        }
        n
    }

    /// Go's `counts`: the counts of customer `id`'s circle c, which are
    /// kept when it is the same for every customer; and how many in it
    /// are peers and buy products, `id` themselves left out. (What `id`
    /// bought or joined is never offered to them, so the counts of those
    /// don't matter.)
    fn counts(&mut self, id: &str, c: &Circle) -> (Rc<Counts>, i64, i64) {
        if c.mode == SCOPE_NEAR {
            let n = self.count(self.near(id).into_iter().filter(|&q| q != id), c);
            let (peers, with_products) = (n.peers, n.with_products);
            return (Rc::new(n), peers, with_products);
        }
        let key = Circle {
            mode: c.mode.clone(),
            branch: go_lower(&c.branch),
            kind: go_lower(&c.kind),
        };
        let n = match self.cache.get(&key) {
            Some(n) => n.clone(),
            None => {
                let n = Rc::new(self.count(self.active.iter().copied(), c));
                self.cache.insert(key, n.clone());
                n
            }
        };
        let (mut peers, mut with_products) = (n.peers, n.with_products);
        if self.active.binary_search(&id).is_ok() && self.belongs(id, c) {
            peers -= 1;
            let buys = self.together.is_some_and(|t| !t.of_customer(id).is_empty());
            with_products -= i64::from(buys);
        }
        (n, peers, with_products)
    }

    /// The circle a plan asks to compare customer `id` with.
    fn requested(&self, id: &str, kind: &str) -> Circle {
        let mut c = Circle {
            mode: self.scope.mode.clone(),
            kind: kind.to_owned(),
            ..Circle::default()
        };
        if c.mode == SCOPE_BRANCH {
            c.branch = self.scope.branch.clone();
            if c.branch.is_empty() {
                c.branch = self.branch_of(id).to_owned();
            }
            if c.branch.is_empty() {
                c.mode.clear(); // no branch known: compare with everyone
            }
        }
        c
    }

    /// Go's `For`: what customer `id` is offered.
    pub fn of(&mut self, id: &str) -> Offer {
        let kind = if self.scope.same_kind {
            self.kind_of(id)
        } else {
            ""
        };
        let requested = self.requested(id, kind);
        let mut asked = requested.clone();
        if asked.mode == SCOPE_NEAR && !self.place(id).located {
            asked.mode.clear();
        }
        let mut tries = vec![asked];
        if tries.iter().any(|c| !c.mode.is_empty()) {
            tries.push(Circle {
                kind: kind.to_owned(),
                ..Circle::default()
            });
        }
        if !kind.is_empty() {
            tries.push(Circle::default());
        }
        let last = tries.len() - 1;
        let mut out = Offer::default();
        for (i, c) in tries.iter().enumerate() {
            let (n, peers, with_products) = self.counts(id, c);
            let enough =
                with_products >= MIN_PEERS || (!self.promos.is_empty() && peers >= MIN_PEERS);
            if !enough && i < last {
                continue;
            }
            self.products(id, c, &n, with_products, &mut out);
            self.promos(id, c, &n, peers, &mut out);
            let widened = if requested.mode.is_empty() {
                i > 0
            } else {
                *c != requested
            };
            if widened && !out.items.is_empty() {
                out.widened = true;
                let who = self.who(&requested);
                out.parts.push(part("offer.widened", &[]).with("who", who));
            }
            break;
        }
        out
    }

    /// The products of an offer: compared with everyone, what goes
    /// together with theirs; within a circle, what most of it buys.
    fn products(&self, id: &str, c: &Circle, n: &Counts, with_products: i64, out: &mut Offer) {
        let Some(t) = self.together else {
            return;
        };
        let mine = t.of_customer(id);
        let mut items = Vec::new();
        if c.mode.is_empty() && c.kind.is_empty() {
            for p in t.suggest(mine) {
                let name = t.name(p).to_owned();
                items.push(part("offer.together_item", &[("product", name.clone())]));
                out.items.push(Suggestion {
                    item: name.clone(),
                    ..Suggestion::default()
                });
                out.products.push(name);
            }
            if !items.is_empty() {
                out.parts.push(Part {
                    code: "offer.together".into(),
                    items,
                    ..Part::default()
                });
            }
            return;
        }
        if with_products < MIN_PEERS {
            return;
        }
        for (p, buyers) in most_bought(t, mine, n, with_products) {
            let name = t.name(p).to_owned();
            items.push(part(
                "offer.item",
                &[
                    ("product", name.clone()),
                    ("n", buyers.to_string()),
                    ("total", with_products.to_string()),
                ],
            ));
            out.items.push(Suggestion {
                item: name.clone(),
                promo: false,
                buyers,
                peers: with_products,
            });
            out.products.push(name);
        }
        if !items.is_empty() {
            let most = Part {
                code: "offer.most".into(),
                items,
                ..Part::default()
            };
            out.parts.push(most.with("who", self.who(c)));
        }
    }

    /// The promos of an offer: those open to the customer that most of
    /// the circle joined and they haven't.
    fn promos(&self, id: &str, c: &Circle, n: &Counts, peers: i64, out: &mut Offer) {
        if self.promos.is_empty() || peers < MIN_PEERS {
            return;
        }
        let probe = Customer {
            kind: self.kind_of(id).to_owned(),
            branch: self.branch_of(id).to_owned(),
            ..Customer::default()
        };
        let mine = self.joined.get(id);
        let mut all: Vec<(&str, i64)> = Vec::new();
        for (i, (&p, &b)) in self.promos.iter().zip(&n.promos).enumerate() {
            let joined = mine.and_then(|m| m.get(i)).copied().unwrap_or(false);
            if joined || !self.open_to(&probe, p) {
                continue;
            }
            if b >= MIN_BUYERS && b as f64 / peers as f64 >= MIN_SHARE {
                all.push((p, b));
            }
        }
        sort_func(&mut all, |a, b| b.1.cmp(&a.1).then(a.0.cmp(b.0)));
        for (p, buyers) in all.into_iter().take(MAX_OFFER_PROMOS) {
            out.promos.push(p.to_owned());
            out.items.push(Suggestion {
                item: p.to_owned(),
                promo: true,
                buyers,
                peers,
            });
            let offer = part(
                "offer.promo",
                &[
                    ("promo", p.to_owned()),
                    ("n", buyers.to_string()),
                    ("total", peers.to_string()),
                ],
            );
            out.parts.push(offer.with("who", self.who(c)));
        }
    }

    /// Go's `openTo`: whether promo `name` is open to c: with a promo
    /// list, one of its runs in the plan's days is.
    fn open_to(&self, c: &Customer, name: &str) -> bool {
        !self.h.promoted()
            || self.h.promo_list.iter().any(|p| {
                p.name == name
                    && p.start < self.today + self.days
                    && p.end >= self.today
                    && p.opens_to(c)
            })
    }
}

/// The products most of a circle buys that the buyer of `mine` doesn't,
/// with their buyers: by the share who buy each, and between equals by
/// how well it goes with theirs.
fn most_bought(t: &Together, mine: &[usize], n: &Counts, with_products: i64) -> Vec<(usize, i64)> {
    let mut all: Vec<(usize, i64, f64)> = Vec::new();
    for (&p, &b) in &n.products {
        let share = b as f64 / with_products as f64;
        if b < MIN_BUYERS || share < MIN_SHARE || mine.binary_search(&p).is_ok() {
            continue;
        }
        let mut fit: f64 = mine.iter().map(|&q| t.share(p, q)).sum();
        if !mine.is_empty() {
            fit /= mine.len() as f64;
        }
        all.push((p, b, share + fit / 100.0));
    }
    all.sort_unstable_by(|a, b| compare_f64(b.2, a.2).then(a.0.cmp(&b.0)));
    all.into_iter()
        .take(MAX_SUGGESTIONS)
        .map(|(p, b, _)| (p, b))
        .collect()
}
