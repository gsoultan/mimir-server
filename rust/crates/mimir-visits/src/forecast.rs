// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! A sales team's orders and visits read as internal/forecast reads them
//! (`Read`, `ReadPromos`, the days off, `Recent`), and one customer as a
//! plan sees them today (`AtWith`, the promo and days-off columns,
//! `Outlook` and its reason). Days are whole days since 1970-01-01.

use std::collections::{HashMap, HashSet};
use std::sync::OnceLock;

use mimir_data::plain::go_parse_float;
use mimir_data::tidy;

use crate::daysoff::{self, cell, column_index, column_name, parse_day, read_csv, DayOff, Unread};
use crate::offers::Together;
use crate::reasons::{self, Part};

/// Go's `never`: "no order yet" or "no visit yet", in days.
pub const NEVER: f64 = 365.0;
/// Go's `MaxWindow`.
pub const MAX_WINDOW: i64 = 31;
/// Go's `MonthDays`.
pub const MONTH_DAYS: f64 = 30.44;
/// Go's `MaxPromos`.
pub const MAX_PROMOS: usize = 5000;
const BOOST_DROPPING: f64 = 1.4;
const BOOST_STOPPED: f64 = 1.6;
/// Go's `maxKinds`.
const MAX_KINDS: usize = 50;
/// Go's `farDayOff`.
const FAR_DAY_OFF: f64 = 60.0;

const COL_CUSTOMER: [&str; 6] = [
    "customer_id",
    "customer",
    "customer_code",
    "outlet_id",
    "store_id",
    "account_id",
];
const COL_ORDER_DAY: [&str; 6] = [
    "order_date",
    "date",
    "ordered_at",
    "created_at",
    "invoice_date",
    "order_time",
];
const COL_AMOUNT: [&str; 7] = [
    "amount",
    "total",
    "order_total",
    "order_amount",
    "value",
    "net_amount",
    "revenue",
];
const COL_VISIT_DAY: [&str; 6] = [
    "visit_date",
    "date",
    "visited_at",
    "visit_time",
    "check_in",
    "created_at",
];
const COL_OUTCOME: [&str; 3] = ["outcome", "result", "status"];
const COL_ORDER_ID: [&str; 5] = [
    "order_id",
    "order_no",
    "order_number",
    "invoice_id",
    "invoice_no",
];
const COL_PRODUCT: [&str; 6] = [
    "product",
    "product_name",
    "product_id",
    "sku",
    "item",
    "item_name",
];
/// Go's `ColKinds`: the columns that name a customer's kind.
pub const COL_KINDS: [&str; 9] = [
    "customer_category",
    "customer_type",
    "customer_segment",
    "customer_group",
    "segment",
    "channel",
    "outlet_type",
    "store_type",
    "business_type",
];
const COL_BRANCH: [&str; 5] = ["branch", "customer_branch", "area", "territory", "region"];
const COL_PROMO: [&str; 5] = ["promo", "promo_name", "promo_code", "promotion", "campaign"];
const COL_PROMO_NAME: [&str; 5] = ["promo", "promo_name", "promotion", "campaign", "name"];
const COL_PROMO_START: [&str; 5] = ["start_date", "start", "from", "from_date", "begin_date"];
const COL_PROMO_END: [&str; 5] = ["end_date", "end", "to", "to_date", "until"];
const COL_PROMO_KIND: [&str; 12] = [
    "customer_category",
    "customer_type",
    "customer_segment",
    "customer_group",
    "segment",
    "channel",
    "outlet_type",
    "store_type",
    "business_type",
    "category",
    "type",
    "kind",
];

/// Go's `forecast.OrderColumns`: the customer and date columns of the
/// orders, "" for one not found.
pub fn order_columns(header: &[String]) -> (String, String) {
    (
        column_name(header, column_index(header, &COL_CUSTOMER)),
        column_name(header, column_index(header, &COL_ORDER_DAY)),
    )
}

/// Go's `forecast.VisitColumns`.
pub fn visit_columns(header: &[String]) -> (String, String) {
    (
        column_name(header, column_index(header, &COL_CUSTOMER)),
        column_name(header, column_index(header, &COL_VISIT_DAY)),
    )
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Order {
    pub day: i64,
    pub amount: f64,
    pub products: Vec<String>,
    pub promos: Vec<String>,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Visit {
    pub day: i64,
    pub ordered: bool,
    pub known: bool,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Customer {
    pub id: String,
    pub orders: Vec<Order>,
    pub visits: Vec<Visit>,
    pub kind: String,
    pub branch: String,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Promo {
    pub name: String,
    pub start: i64,
    pub end: i64,
    pub product: String,
    pub kind: String,
    pub branch: String,
}

/// Go's `Lookback`; 0 is the default.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Look {
    pub recent: i64,
    pub longer: i64,
    pub average: i64,
}

impl Look {
    /// Go's `Days`: each 0 as the default.
    pub fn days(self) -> Look {
        let or = |v: i64, d: i64| if v == 0 { d } else { v };
        Look {
            recent: or(self.recent, 30),
            longer: or(self.longer, 90),
            average: or(self.average, 365),
        }
    }
}

/// Go's `forecast.History`: everyone's orders and visits.
#[derive(Clone, Debug, Default)]
pub struct History {
    pub customers: HashMap<String, Customer>,
    pub first: i64,
    pub last: i64,
    pub orders: usize,
    pub visits: usize,
    pub skipped: usize,
    pub products: usize,
    pub kind_column: String,
    pub kinds: usize,
    pub kind_ignored: bool,
    pub promo_column: String,
    pub promo_names: usize,
    pub promo_list: Vec<Promo>,
    /// None without a days-off list; an empty list still has the
    /// days-off columns read.
    pub days_off: Option<Vec<DayOff>>,
    pub look: Look,
    /// Set when a query gave more rows than are read, so only the newest
    /// were kept.
    pub sampled: Option<Sampled>,
    /// Go's `together`, worked out the first time it is asked for.
    pub(crate) pairs: OnceLock<Together>,
}

/// Go's `Sampled`: what was kept of queries that gave too many rows.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Sampled {
    /// The rows the queries gave, and those kept.
    pub seen: i64,
    pub kept: i64,
    /// The earliest day kept, as 2006-01-02.
    pub from: String,
    /// Whether a query gave more rows than are even read.
    pub capped: bool,
}

/// Go's `cmp.Compare(o.Day, d)` search: the first index whose day is at
/// least `day`.
fn search(days: impl Iterator<Item = i64>, day: i64) -> usize {
    let mut n = 0;
    for d in days {
        if d >= day {
            break;
        }
        n += 1;
    }
    n
}

/// Go's `unicode.Is(unicode.Sc, c)`, from Go's Unicode 17 tables.
fn currency(c: char) -> bool {
    const SC: [(u32, u32); 21] = [
        (0x24, 0x24),
        (0xA2, 0xA5),
        (0x58F, 0x58F),
        (0x60B, 0x60B),
        (0x7FE, 0x7FF),
        (0x9F2, 0x9F3),
        (0x9FB, 0x9FB),
        (0xAF1, 0xAF1),
        (0xBF9, 0xBF9),
        (0xE3F, 0xE3F),
        (0x17DB, 0x17DB),
        (0x20A0, 0x20C1),
        (0xA838, 0xA838),
        (0xFDFC, 0xFDFC),
        (0xFE69, 0xFE69),
        (0xFF04, 0xFF04),
        (0xFFE0, 0xFFE1),
        (0xFFE5, 0xFFE6),
        (0x11FDD, 0x11FE0),
        (0x1E2FF, 0x1E2FF),
        (0x1ECB0, 0x1ECB0),
    ];
    let c = c as u32;
    SC.iter().any(|&(a, b)| (a..=b).contains(&c))
}

/// Go's `unicode.IsLetter`; outside ASCII, Rust's alphabetic (which
/// takes in a few marks and letter numbers Go's doesn't).
fn letter(c: char) -> bool {
    if c.is_ascii() {
        c.is_ascii_alphabetic()
    } else {
        c.is_alphabetic()
    }
}

/// An amount cell without spaces, currency signs, ' and _.
fn amount_text(s: &str) -> String {
    s.chars()
        .filter(|&c| !(c.is_whitespace() || currency(c) || c == '\'' || c == '_'))
        .collect()
}

/// Go's `parseAmount` slices a lone "(" out of range and the Go server's
/// request dies with it: a table with such an amount is left to it.
pub const GO_PANICS: &str = "\u{0}an amount Go can't read";

/// Go's `parseAmount`: 1234.5, 1,234.50, 1.234,50 or 1.234.567, with a
/// currency sign or code, and (12.00) for a negative one.
pub fn parse_amount(s: &str) -> Option<f64> {
    let mut s = amount_text(s);
    let mut neg = false;
    if s.starts_with('(') && s.ends_with(')') && s.len() >= 2 {
        neg = true;
        s = s[1..s.len() - 1].to_owned();
    }
    if let Some(r) = s.strip_prefix('-') {
        neg = !neg;
        s = r.to_owned();
    }
    let mut t: &str = s.trim_matches(letter);
    t = t.strip_prefix('.').unwrap_or(t);
    t = t.strip_suffix('.').unwrap_or(t);
    let mut s = t.to_owned();
    if let Some(r) = s.strip_prefix('-') {
        neg = !neg;
        s = r.to_owned();
    }
    if s.is_empty() {
        return None;
    }
    let dots = s.matches('.').count();
    let commas = s.matches(',').count();
    if dots > 0 && commas > 0 {
        if s.rfind(',') > s.rfind('.') {
            s = s.replace('.', "").replacen(',', ".", 1);
        } else {
            s = s.replace(',', "");
        }
    } else if dots > 1 {
        s = s.replace('.', "");
    } else if commas > 1 {
        s = s.replace(',', "");
    } else if commas == 1 {
        let i = s.find(',').unwrap_or(0);
        if s.len() - i - 1 == 3 {
            s = s.replace(',', "");
        } else {
            s = s.replacen(',', ".", 1);
        }
    }
    if s.chars()
        .any(|c| !c.is_ascii_digit() && !".eE+-".contains(c))
    {
        return None;
    }
    let a = go_parse_float(&s)?;
    if a.is_nan() || !(-1e300..=1e300).contains(&a) {
        return None;
    }
    Some(if neg { -a } else { a })
}

/// Go's `ordered`: whether an outcome says an order was taken, and
/// whether it says anything.
fn ordered(s: &str) -> (bool, bool) {
    match s.trim().to_lowercase().as_str() {
        "" => (false, false),
        "ordered" | "order" | "yes" | "y" | "true" | "1" | "sold" | "sale" | "pesan"
        | "order_taken" | "closed_won" | "won" => (true, true),
        _ => (false, true),
    }
}

/// Go's `strings.ToLower`: each rune on its own, as unicode.ToLower maps
/// it (Rust's `to_lowercase` maps İ to two runes; Go to one).
pub fn go_lower(s: &str) -> String {
    s.chars()
        .map(|c| {
            let mut l = c.to_lowercase();
            match (l.next(), l.next()) {
                (Some(one), None) => one,
                _ if c == '\u{130}' => 'i',
                (Some(one), Some(_)) => one,
                _ => c,
            }
        })
        .collect()
}

/// Go's `strings.EqualFold`.
pub fn equal_fold(a: &str, b: &str) -> bool {
    let (mut x, mut y) = (a.chars(), b.chars());
    loop {
        match (x.next(), y.next()) {
            (None, None) => return true,
            (Some(p), Some(q)) => {
                if p == q {
                    continue;
                }
                let fold = |c: char| {
                    let mut it = c.to_lowercase();
                    match (it.next(), it.next()) {
                        (Some(l), None) => l,
                        _ => c,
                    }
                };
                let up = |c: char| {
                    let mut it = c.to_uppercase();
                    match (it.next(), it.next()) {
                        (Some(u), None) => u,
                        _ => c,
                    }
                };
                let special = |p: char, q: char| {
                    matches!(
                        (p, q),
                        ('\u{212a}', 'k' | 'K')
                            | ('k' | 'K', '\u{212a}')
                            | ('\u{17f}', 's' | 'S')
                            | ('s' | 'S', '\u{17f}')
                    )
                };
                if fold(p) != fold(q) && up(p) != up(q) && !special(p, q) {
                    return false;
                }
            }
            _ => return false,
        }
    }
}

impl History {
    /// Go's `forecast.Read`: the orders and visits tables (CSV with a
    /// header row); visits may be empty.
    pub fn read(orders: &[u8], visits: &[u8]) -> Result<History, String> {
        let mut h = History {
            first: i64::MAX,
            last: i64::MIN,
            ..History::default()
        };
        let (header, rows) = read_csv(orders).map_err(|e| format!("orders: {e}"))?;
        let cc = column_index(&header, &COL_CUSTOMER);
        let cd = column_index(&header, &COL_ORDER_DAY);
        let ca = column_index(&header, &COL_AMOUNT);
        let co = column_index(&header, &COL_ORDER_ID);
        let cp = column_index(&header, &COL_PRODUCT);
        let ck = column_index(&header, &COL_KINDS);
        let cb = column_index(&header, &COL_BRANCH);
        let cpr = column_index(&header, &COL_PROMO);
        h.kind_column = column_name(&header, ck);
        h.promo_column = column_name(&header, cpr);
        let mut missing = Vec::new();
        if cc.is_none() {
            missing.push("customer_id");
        }
        if cd.is_none() {
            missing.push("order_date");
        }
        if ca.is_none() {
            missing.push("amount");
        }
        if !missing.is_empty() {
            return Err(format!(
                "the orders need the columns {}",
                missing.join(", ")
            ));
        }
        let mut promos: HashSet<String> = HashSet::new();
        let mut products: HashSet<String> = HashSet::new();
        let mut kind_day: HashMap<String, i64> = HashMap::new();
        let mut branch_day: HashMap<String, i64> = HashMap::new();
        let mut lines: HashMap<(String, String), usize> = HashMap::new();
        let mut why = Unread::default();
        let (nc, nd, na) = (
            column_name(&header, cc),
            column_name(&header, cd),
            column_name(&header, ca),
        );
        for row in &rows {
            let id = cell(row, cc);
            let day_cell = cell(row, cd);
            let amount_cell = cell(row, ca);
            let d = parse_day(day_cell);
            if amount_text(amount_cell) == "(" {
                return Err(GO_PANICS.into());
            }
            let a = parse_amount(amount_cell);
            if id.is_empty() {
                why.empty(&nc);
            } else if day_cell.is_empty() {
                why.empty(&nd);
            } else if d.is_none() {
                why.bad(&nd, day_cell, "a date");
            } else if amount_cell.is_empty() {
                why.empty(&na);
            } else if a.is_none() {
                why.bad(&na, amount_cell, "a number");
            }
            let (Some(d), Some(a)) = (d, a) else {
                h.skipped += 1;
                continue;
            };
            if id.is_empty() {
                h.skipped += 1;
                continue;
            }
            let c = h
                .customers
                .entry(id.to_owned())
                .or_insert_with(|| Customer {
                    id: id.to_owned(),
                    ..Customer::default()
                });
            let k = cell(row, ck);
            if !k.is_empty() && (c.kind.is_empty() || d >= kind_day.get(id).copied().unwrap_or(0)) {
                c.kind = k.to_owned();
                kind_day.insert(id.to_owned(), d);
            }
            let b = cell(row, cb);
            if !b.is_empty()
                && (c.branch.is_empty() || d >= branch_day.get(id).copied().unwrap_or(0))
            {
                c.branch = b.to_owned();
                branch_day.insert(id.to_owned(), d);
            }
            let product = cell(row, cp);
            let promo = cell(row, cpr);
            if !product.is_empty() {
                products.insert(product.to_owned());
            }
            if !promo.is_empty() {
                promos.insert(promo.to_owned());
            }
            let oid = cell(row, co);
            if !oid.is_empty() && (cp.is_some() || cpr.is_some()) {
                let key = (id.to_owned(), oid.to_owned());
                if let Some(&i) = lines.get(&key) {
                    if let Some(o) = c.orders.get_mut(i) {
                        o.amount += a;
                        if !product.is_empty() && !o.products.iter().any(|p| p == product) {
                            o.products.push(product.to_owned());
                        }
                        if !promo.is_empty() && !o.promos.iter().any(|p| p == promo) {
                            o.promos.push(promo.to_owned());
                        }
                    }
                    continue;
                }
                lines.insert(key, c.orders.len());
            }
            let mut o = Order {
                day: d,
                amount: a,
                ..Order::default()
            };
            if !product.is_empty() {
                o.products = vec![product.to_owned()];
            }
            if !promo.is_empty() {
                o.promos = vec![promo.to_owned()];
            }
            c.orders.push(o);
            h.orders += 1;
            h.first = h.first.min(d);
            h.last = h.last.max(d);
        }
        h.products = products.len();
        h.promo_names = promos.len();
        if h.orders == 0 {
            return Err(why.explain("order", "orders", rows.len()));
        }
        if !visits.is_empty() {
            let (header, rows) = read_csv(visits).map_err(|e| format!("visits: {e}"))?;
            let cc = column_index(&header, &COL_CUSTOMER);
            let cd = column_index(&header, &COL_VISIT_DAY);
            let co = column_index(&header, &COL_OUTCOME);
            if cc.is_none() || cd.is_none() {
                return Err("the visits need the columns customer_id and visit_date".into());
            }
            let mut why = Unread::default();
            let (nc, nd) = (column_name(&header, cc), column_name(&header, cd));
            for row in &rows {
                let id = cell(row, cc);
                let day_cell = cell(row, cd);
                let d = parse_day(day_cell);
                if id.is_empty() {
                    why.empty(&nc);
                } else if day_cell.is_empty() {
                    why.empty(&nd);
                } else if d.is_none() {
                    why.bad(&nd, day_cell, "a date");
                }
                let Some(d) = d else {
                    h.skipped += 1;
                    continue;
                };
                if id.is_empty() {
                    h.skipped += 1;
                    continue;
                }
                let (yes, known) = ordered(cell(row, co));
                let c = h
                    .customers
                    .entry(id.to_owned())
                    .or_insert_with(|| Customer {
                        id: id.to_owned(),
                        ..Customer::default()
                    });
                c.visits.push(Visit {
                    day: d,
                    ordered: yes,
                    known,
                });
                h.visits += 1;
                h.first = h.first.min(d);
                h.last = h.last.max(d);
            }
            if h.visits == 0 && !rows.is_empty() {
                return Err(why.explain("visit", "visits", rows.len()));
            }
        }
        for c in h.customers.values_mut() {
            c.orders.sort_by_key(|o| o.day);
            c.visits.sort_by_key(|v| v.day);
        }
        h.count_kinds();
        Ok(h)
    }

    /// Go's `countKinds`.
    fn count_kinds(&mut self) {
        if self.kind_column.is_empty() {
            return;
        }
        let kinds: HashSet<String> = self
            .customers
            .values()
            .filter(|c| !c.kind.is_empty())
            .map(|c| go_lower(&c.kind))
            .collect();
        self.kinds = kinds.len();
        let n = self.customers.len();
        if self.kinds > MAX_KINDS || (n >= 20 && self.kinds * 2 > n) {
            self.kind_ignored = true;
            self.kinds = 0;
            for c in self.customers.values_mut() {
                c.kind.clear();
            }
        }
    }

    /// Go's `Recent`: only the last `months` months, counted back from
    /// the last day; months <= 0 keeps it all.
    pub fn recent(&mut self, months: i64) -> Result<(), String> {
        if months <= 0 {
            return Ok(());
        }
        let from = self.last - (months as f64 * MONTH_DAYS) as i64;
        if from <= self.first {
            return Ok(());
        }
        let (mut first, mut orders, mut visits) = (i64::MAX, 0, 0);
        let mut products: HashSet<String> = HashSet::new();
        let mut promos: HashSet<String> = HashSet::new();
        self.customers.retain(|_, c| {
            c.orders.retain(|o| o.day >= from);
            c.visits.retain(|v| v.day >= from);
            if c.orders.is_empty() && c.visits.is_empty() {
                return false;
            }
            first = first.min(c.start());
            orders += c.orders.len();
            visits += c.visits.len();
            for o in &c.orders {
                products.extend(o.products.iter().cloned());
                promos.extend(o.promos.iter().cloned());
            }
            true
        });
        if orders == 0 {
            return Err(format!("no order in the last {months} months"));
        }
        self.first = first;
        self.orders = orders;
        self.visits = visits;
        self.products = products.len();
        self.promo_names = promos.len();
        self.count_kinds();
        Ok(())
    }

    pub fn promoted(&self) -> bool {
        !self.promo_list.is_empty()
    }

    /// Go's `inPromo`: the promo order `o` of `c` was bought under.
    fn in_promo(&self, c: &Customer, o: &Order) -> Option<String> {
        if let Some(p) = o.promos.first() {
            return Some(p.clone());
        }
        if !self.promo_column.is_empty() {
            return None;
        }
        for p in &self.promo_list {
            if p.start > o.day {
                break;
            }
            if o.day <= p.end && p.opens_to(c) {
                return Some(p.name.clone());
            }
        }
        None
    }

    /// Go's `joined`.
    pub(crate) fn joined(&self, c: &Customer, p: &Promo) -> bool {
        let i = search(c.orders.iter().map(|o| o.day), p.start);
        for o in c.orders.iter().skip(i) {
            if o.day > p.end {
                break;
            }
            if self.promo_column.is_empty() || o.promos.contains(&p.name) {
                return true;
            }
        }
        if !self.promo_column.is_empty() {
            return c.orders.iter().any(|o| o.promos.contains(&p.name));
        }
        false
    }

    /// Go's `promoShares`.
    fn promo_shares(&self, c: &Customer, day: i64, f: &mut Features) {
        if self.promo_column.is_empty() && !self.promoted() {
            return;
        }
        let (mut now, mut before) = (0.0, 0.0);
        let mut now_by: HashMap<String, f64> = HashMap::new();
        let mut before_by: HashMap<String, f64> = HashMap::new();
        for o in &c.orders {
            if o.day >= day {
                break;
            }
            let ago = day - o.day;
            if ago > 180 {
                continue;
            }
            let Some(name) = self.in_promo(c, o) else {
                continue;
            };
            if ago <= 90 {
                now += o.amount;
                *now_by.entry(name).or_insert(0.0) += o.amount;
            } else {
                before += o.amount;
                *before_by.entry(name).or_insert(0.0) += o.amount;
            }
        }
        if f.total90 > 0.0 {
            f.promo_share90 = now / f.total90;
        }
        if f.before90 > 0.0 {
            f.promo_share_before = before / f.before90;
        }
        f.promo90 = top(&now_by);
        f.promo_before = top(&before_by);
    }

    /// Go's `withPromos`.
    pub(crate) fn with_promos(&self, c: &Customer, day: i64, n: i64, mut f: Features) -> Features {
        self.promo_shares(c, day, &mut f);
        if !self.promoted() {
            return f;
        }
        f.promos = true;
        f.joined = -1.0;
        f.promo_ratio = 1.0;
        let mut covered = vec![false; usize::try_from(n).unwrap_or(0)];
        let (mut open, mut joined) = (0, 0);
        for p in &self.promo_list {
            if p.start >= day + n {
                break;
            }
            if !p.opens_to(c) {
                continue;
            }
            let mut d = p.start.max(day);
            while d <= p.end && d < day + n {
                if let Some(x) = usize::try_from(d - day)
                    .ok()
                    .and_then(|i| covered.get_mut(i))
                {
                    *x = true;
                }
                d += 1;
            }
            if p.end < day && p.end >= day - 365 && c.start() < p.start {
                open += 1;
                if self.joined(c, p) {
                    joined += 1;
                }
            }
            if p.start < day + n
                && p.end >= day
                && (f.next_promo.is_empty() || p.start < f.next_promo_day)
            {
                f.next_promo = p.name.clone();
                f.next_promo_day = p.start;
            }
        }
        f.promo_days += covered.iter().filter(|v| **v).count() as f64;
        f.promos_open = open;
        f.promos_joined = joined;
        if open > 0 {
            f.joined = joined as f64 / open as f64;
        }
        let (mut inside, mut outside) = (0.0, 0.0);
        let (mut nin, mut nout) = (0, 0);
        for o in &c.orders {
            if o.day >= day {
                break;
            }
            if day - o.day > 365 {
                continue;
            }
            if self.in_promo(c, o).is_some() {
                inside += o.amount;
                nin += 1;
            } else {
                outside += o.amount;
                nout += 1;
            }
        }
        if nin > 0 && nout > 0 && outside > 0.0 {
            f.promo_ratio = go_min(10.0, (inside / nin as f64) / (outside / nout as f64));
        }
        f
    }

    /// Go's `withDaysOff`.
    fn with_days_off(&self, day: i64, n: i64, mut f: Features) -> Features {
        let Some(list) = &self.days_off else {
            return f;
        };
        f.days_off = true;
        f.work_days = n as f64;
        f.to_day_off = FAR_DAY_OFF;
        f.since_day_off = FAR_DAY_OFF;
        for d in list {
            if !d.salesperson.is_empty() {
                continue;
            }
            if d.start as f64 > day as f64 + FAR_DAY_OFF {
                break;
            }
            let mut x = d.start.max(day);
            while x <= d.end && x < day + n {
                f.work_days -= 1.0;
                x += 1;
            }
            if d.start >= day {
                f.to_day_off = go_min(f.to_day_off, (d.start - day) as f64);
            } else if d.end >= day {
                f.to_day_off = 0.0;
            } else {
                f.since_day_off = go_min(f.since_day_off, (day - d.end) as f64);
            }
        }
        f
    }

    /// Go's `describe`.
    pub(crate) fn describe(&self, c: &Customer, day: i64, n: i64, f: Features) -> Features {
        self.with_days_off(day, n, self.with_promos(c, day, n, f))
    }

    /// Go's `Outlook`: customer `id` on day `today` for a window of
    /// `days`; a customer with no history is one of no orders.
    pub fn outlook(&self, id: &str, today: i64, days: i64) -> Outlook {
        let none = Customer {
            id: id.to_owned(),
            ..Customer::default()
        };
        let c = self.customers.get(id).unwrap_or(&none);
        let f = self.describe(c, today, days.max(1), c.at_with(today, self.look));
        let mut boost = 1.0;
        let st = status(&f);
        match st {
            Trend::Stopped => boost = BOOST_STOPPED,
            Trend::Dropping if !after_promo(&f) => boost = BOOST_DROPPING,
            _ => {}
        }
        let mut likely_day = 0;
        if f.gap < NEVER {
            let due = (f.gap - f.since_order).round() as i64;
            if due < 0 {
                likely_day = 1;
            } else if due < days {
                likely_day = due + 1;
            }
        }
        let parts = reason_parts(&f, st, likely_day, today);
        let reason = reasons::word(reasons::ENGLISH, &parts);
        Outlook {
            trend: f.trend,
            features: f,
            boost,
            likely_day,
            parts,
            reason,
        }
    }
}

impl Promo {
    /// Go's `opensTo`.
    pub(crate) fn opens_to(&self, c: &Customer) -> bool {
        (self.kind.is_empty() || equal_fold(&self.kind, &c.kind))
            && (self.branch.is_empty() || equal_fold(&self.branch, &c.branch))
    }
}

/// Go's `top`: the name with the most, ties to the first in order.
fn top(m: &HashMap<String, f64>) -> String {
    let (mut best, mut name) = (0.0, String::new());
    for (k, &v) in m {
        if v > best || (v == best && *k < name) {
            best = v;
            name = k.clone();
        }
    }
    name
}

/// Go's `math.Min`: NaN when either is.
pub fn go_min(a: f64, b: f64) -> f64 {
    if a.is_nan() || b.is_nan() {
        f64::NAN
    } else if a == 0.0 && b == 0.0 {
        if a.is_sign_negative() {
            a
        } else {
            b
        }
    } else if a < b {
        a
    } else {
        b
    }
}

/// Go's `math.Max`.
pub fn go_max(a: f64, b: f64) -> f64 {
    if a.is_nan() || b.is_nan() {
        f64::NAN
    } else if a == 0.0 && b == 0.0 {
        if a.is_sign_negative() {
            b
        } else {
            a
        }
    } else if a > b {
        a
    } else {
        b
    }
}

/// Go's `forecast.ReadPromos`: a promo list by start, or why it can't be
/// read.
pub fn read_promos(b: &[u8]) -> Result<Vec<Promo>, String> {
    let (header, rows) =
        read_csv(&tidy::read(b, false, &[]).csv).map_err(|e| format!("promos: {e}"))?;
    let cn = column_index(&header, &COL_PROMO_NAME);
    let cs = column_index(&header, &COL_PROMO_START);
    let ce = column_index(&header, &COL_PROMO_END);
    if cn.is_none() || cs.is_none() || ce.is_none() {
        return Err("the promos need the columns promo, start_date and end_date".into());
    }
    let cp = column_index(&header, &COL_PRODUCT);
    let ck = column_index(&header, &COL_PROMO_KIND);
    let cb = column_index(&header, &COL_BRANCH);
    let mut out: Vec<Promo> = Vec::new();
    let mut why = Unread::default();
    let (nn, ns, ne) = (
        column_name(&header, cn),
        column_name(&header, cs),
        column_name(&header, ce),
    );
    for row in &rows {
        let name = cell(row, cn);
        let (sc, ec) = (cell(row, cs), cell(row, ce));
        let start = parse_day(sc);
        let end = parse_day(ec);
        if name.is_empty() {
            why.empty(&nn);
        } else if sc.is_empty() {
            why.empty(&ns);
        } else if start.is_none() {
            why.bad(&ns, sc, "a date");
        } else if ec.is_empty() {
            why.empty(&ne);
        } else if end.is_none() {
            why.bad(&ne, ec, "a date");
        } else if end < start {
            why.skip("end before start", format!("{ne} {ec} is before {ns} {sc}"));
        }
        let (Some(start), Some(end)) = (start, end) else {
            continue;
        };
        if name.is_empty() || end < start {
            continue;
        }
        out.push(Promo {
            name: name.to_owned(),
            start,
            end,
            product: cell(row, cp).to_owned(),
            kind: cell(row, ck).to_owned(),
            branch: cell(row, cb).to_owned(),
        });
        if out.len() > MAX_PROMOS {
            return Err(format!("the promo list has more than {MAX_PROMOS} promos"));
        }
    }
    if out.is_empty() {
        return Err(why.explain("promo", "promos", rows.len()));
    }
    out.sort_by_key(|p| p.start);
    Ok(out)
}

/// Go's `forecast.ReadDaysOff`.
pub fn read_days_off(b: &[u8]) -> Result<Vec<DayOff>, String> {
    daysoff::read(b)
}

/// Go's `Features`: one customer's numbers on a day, from what happened
/// before it (the parts the plan's outlook reads).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Features {
    pub since_order: f64,
    pub gap: f64,
    pub orders30: f64,
    pub orders90: f64,
    pub total90: f64,
    pub avg_amount: f64,
    pub trend: f64,
    pub due: f64,
    pub since_visit: f64,
    pub visits30: f64,
    pub visit_no_order: f64,
    pub last_year: f64,
    pub before90: f64,
    pub orders180: f64,
    pub orders365: f64,
    pub promo_days: f64,
    pub joined: f64,
    pub promo_ratio: f64,
    pub promos_open: i64,
    pub promos_joined: i64,
    pub next_promo: String,
    pub next_promo_day: i64,
    pub promos: bool,
    pub promo_share90: f64,
    pub promo_share_before: f64,
    pub promo90: String,
    pub promo_before: String,
    pub work_days: f64,
    pub to_day_off: f64,
    pub since_day_off: f64,
    pub days_off: bool,
    /// How far back the numbers looked, which names their columns.
    pub look: Look,
}

impl Customer {
    /// Go's `AtWith`: c on day `day`, from what came before it, looking
    /// back as `l` says.
    pub fn at_with(&self, day: i64, l: Look) -> Features {
        let l = l.days();
        let mut f = Features {
            since_order: NEVER,
            gap: NEVER,
            since_visit: NEVER,
            look: l,
            ..Features::default()
        };
        let (mut last, mut count, mut sum) = (-1i64, 0i64, 0.0);
        let mut first_year = -1i64;
        for o in &self.orders {
            if o.day >= day {
                break;
            }
            let ago = day - o.day;
            if ago <= l.recent {
                f.orders30 += 1.0;
            }
            if ago <= l.longer {
                f.orders90 += 1.0;
                f.total90 += o.amount;
            } else if ago <= 2 * l.longer {
                f.before90 += o.amount;
            }
            if ago <= 180 {
                f.orders180 += 1.0;
            }
            if (337..=364).contains(&ago) {
                f.last_year += 1.0;
            }
            if ago <= 365 {
                f.orders365 += 1.0;
            }
            if ago <= l.average {
                count += 1;
                sum += o.amount;
                if first_year < 0 {
                    first_year = o.day;
                }
            }
            last = o.day;
        }
        if last >= 0 {
            f.since_order = (day - last).min(365) as f64;
        }
        if count > 0 {
            f.avg_amount = sum / count as f64;
        }
        if count >= 2 && last > first_year {
            f.gap = (last - first_year) as f64 / (count - 1) as f64;
        }
        if f.gap < NEVER {
            f.due = f.since_order / go_max(f.gap, 1.0);
        }
        if f.before90 > 0.0 {
            f.trend = go_max(
                -100.0,
                go_min(300.0, (f.total90 - f.before90) / f.before90 * 100.0),
            );
        } else if f.total90 > 0.0 && self.orders_before(day - l.longer) {
            f.trend = 100.0;
        }
        for v in &self.visits {
            if v.day >= day {
                break;
            }
            let ago = day - v.day;
            f.since_visit = ago.min(365) as f64;
            if ago <= l.recent {
                f.visits30 += 1.0;
            }
            if ago <= l.longer && !self.ordered_on(v) {
                f.visit_no_order += 1.0;
            }
        }
        f
    }

    fn orders_before(&self, day: i64) -> bool {
        self.orders.first().is_some_and(|o| o.day < day)
    }

    /// Go's `orderedOn`.
    fn ordered_on(&self, v: &Visit) -> bool {
        if v.known {
            return v.ordered;
        }
        self.orders.binary_search_by_key(&v.day, |o| o.day).is_ok()
    }

    /// Go's `start`.
    pub(crate) fn start(&self) -> i64 {
        let mut s = i64::MAX;
        if let Some(o) = self.orders.first() {
            s = o.day;
        }
        if let Some(v) = self.visits.first() {
            s = s.min(v.day);
        }
        s
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum Trend {
    Steady,
    Growing,
    Dropping,
    Stopped,
    New,
}

/// Go's `status`.
pub(crate) fn status(f: &Features) -> Trend {
    if f.since_order >= NEVER {
        Trend::New
    } else if f.orders180 >= 3.0
        && f.gap < NEVER
        && f.since_order > 2.0 * f.gap
        && f.since_order > 30.0
    {
        Trend::Stopped
    } else if f.before90 > 0.0 && f.trend <= -30.0 {
        Trend::Dropping
    } else if f.before90 > 0.0 && f.trend >= 30.0 {
        Trend::Growing
    } else {
        Trend::Steady
    }
}

/// Go's `Outlook`: one customer as a plan sees them today.
#[derive(Clone, Debug, PartialEq)]
pub struct Outlook {
    pub features: Features,
    pub boost: f64,
    pub likely_day: i64,
    pub parts: Vec<Part>,
    pub reason: String,
    pub trend: f64,
}

/// Go's `afterPromo`.
fn after_promo(f: &Features) -> bool {
    if f.promo_share_before < 0.5 || f.before90 <= 0.0 {
        return false;
    }
    let usual = f.before90 * (1.0 - f.promo_share_before);
    let now = f.total90 * (1.0 - f.promo_share90);
    usual <= 0.0 || (now - usual) / usual > -0.3
}

/// Go's `itoa`: `strconv.Itoa(int(math.Round(v)))`.
fn itoa(v: f64) -> String {
    (v.round() as i64).to_string()
}

/// Go's `days`: one decimal under 10, none from 10.
fn days(v: f64) -> String {
    if v < 10.0 {
        format!("{v:.1}")
    } else {
        format!("{v:.0}")
    }
}

/// Go's `forecast.Part`.
pub(crate) fn part(code: &str, kv: &[(&str, String)]) -> Part {
    Part {
        code: code.to_owned(),
        values: kv
            .iter()
            .map(|(k, v)| ((*k).to_owned(), v.clone()))
            .collect(),
        ..Part::default()
    }
}

/// Go's `season`.
pub(crate) fn season(f: &Features) -> bool {
    f.last_year >= 2.0 && f.last_year >= 1.5 * f.orders365 * 28.0 / 365.0
}

/// Go's `reasonParts`: up to two short sentences on why to visit.
fn reason_parts(f: &Features, st: Trend, likely_day: i64, today: i64) -> Vec<Part> {
    let mut parts = Vec::new();
    if !f.next_promo.is_empty() && f.promos_open > 0 && f.joined >= 0.5 {
        let (joined, open) = (f.promos_joined.to_string(), f.promos_open.to_string());
        let inn = f.next_promo_day - today;
        if inn > 0 {
            parts.push(part(
                "promo_soon",
                &[
                    ("promo", f.next_promo.clone()),
                    ("days", inn.to_string()),
                    ("n", inn.to_string()),
                    ("joined", joined),
                    ("open", open),
                ],
            ));
        } else {
            parts.push(part(
                "promo_now",
                &[
                    ("promo", f.next_promo.clone()),
                    ("joined", joined),
                    ("open", open),
                ],
            ));
        }
    }
    match st {
        Trend::New => {
            parts.push(part("new", &[]));
            return parts;
        }
        Trend::Stopped => parts.push(part(
            "stopped",
            &[("since", itoa(f.since_order)), ("gap", days(f.gap))],
        )),
        Trend::Dropping => {
            if after_promo(f) {
                parts.push(part(
                    "after_promo",
                    &[("pct", itoa(-f.trend)), ("promo", f.promo_before.clone())],
                ));
            } else {
                parts.push(part("dropping", &[("pct", itoa(-f.trend))]));
            }
        }
        Trend::Growing => {
            if f.promo_share90 >= 0.5 && !f.promo90.is_empty() {
                parts.push(part(
                    "growing_promo",
                    &[("pct", itoa(f.trend)), ("promo", f.promo90.clone())],
                ));
            } else {
                parts.push(part("growing", &[("pct", itoa(f.trend))]));
            }
        }
        Trend::Steady => {}
    }
    if season(f) {
        parts.push(part("season", &[("n", itoa(f.last_year))]));
    }
    if st != Trend::Stopped && f.gap < NEVER {
        let since = itoa(f.since_order);
        if f.due >= 1.0 {
            parts.push(part(
                "due",
                &[("gap", days(f.gap)), ("since", since.clone()), ("n", since)],
            ));
        } else if likely_day > 0 {
            parts.push(part(
                "likely_day",
                &[("day", likely_day.to_string()), ("gap", days(f.gap))],
            ));
        } else {
            parts.push(part(
                "every",
                &[("gap", days(f.gap)), ("since", since.clone()), ("n", since)],
            ));
        }
    }
    if f.visit_no_order >= 3.0 {
        parts.push(part("no_order_visits", &[("n", itoa(f.visit_no_order))]));
    }
    if parts.is_empty() {
        let since = itoa(f.since_order);
        parts.push(part(
            "last_order",
            &[("since", since.clone()), ("n", since)],
        ));
    }
    parts.truncate(2);
    parts
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::panic)]
mod tests {
    use super::*;

    #[test]
    fn amounts_read_as_go_reads_them() {
        assert_eq!(parse_amount("1,234.50"), Some(1234.5));
        assert_eq!(parse_amount("1.234,50"), Some(1234.5));
        // A dot before three digits is a decimal point to Go here.
        assert_eq!(parse_amount("Rp 15.000"), Some(15.0));
        assert_eq!(parse_amount("(12.00)"), Some(-12.0));
        assert_eq!(parse_amount("12,5"), Some(12.5));
        assert_eq!(parse_amount("1,234"), Some(1234.0));
        assert_eq!(parse_amount("$ -3"), Some(-3.0));
        assert_eq!(parse_amount("abc"), None);
        assert_eq!(parse_amount(""), None);
        assert_eq!(go_lower("İX"), "ix");
        assert!(equal_fold("Kelvin", "\u{212a}elvin"));
    }
}
