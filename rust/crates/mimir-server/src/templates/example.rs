// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! A catalog template's made-up example data, made as
//! internal/templates/example.go makes it: the same random numbers (Go's
//! math/rand/v2 PCG seeded with the FNV-1a hash of the template's id),
//! drawn in the same order, worked through Go's own math, and written as
//! Go's encoding/csv, image/jpeg and archive/zip write them, so a template
//! gives the same bytes from both servers. testdata/template_examples.json
//! holds the Go code's own output for every template, checked below.

use super::jpeg::{self, Rgba};
use super::zip;
use super::{Column, Template, NUMBER, PHOTOS, PHOTO_TABLE, YES_NO};
use crate::gomath::{erf, exp, pow, tanh};
use crate::gorand::{Pcg, Rand};
use crate::plain::parse_number;
use crate::settings::tidy::write_record;

/// Rows of a table template's example.
pub const EXAMPLE_ROWS: usize = 2000;
/// Rows of a photos-with-details template's example.
pub const EXAMPLE_PHOTO_ROWS: usize = 600;
/// Photos in each folder of a photo template's example.
pub const EXAMPLE_PHOTOS_EACH: usize = 60;

// The column kinds of internal/schema.
const NUMBER_COL: &str = "number";
const CATEGORY: &str = "category";
const YES_NO_COL: &str = "yesno";
const TEXT_COL: &str = "text";
const PHOTO: &str = "photo";

// The model types whose examples are made their own way.
const RECOMMEND: &str = "recommend";
const BEST_ACTION: &str = "best-action";
const PLAN: &str = "plan-ahead";
const NEARBY: &str = "recommend-nearby";
const SURVIVAL: &str = "time-to-event";
const MULTI_LABEL: &str = "multi-label";
const DUPLICATES: &str = "find-duplicates";
const TOGETHER: &str = "goes-together";
const DISCOUNT: &str = "discount-response";
const FEW_ANSWERS: &str = "few-answers";
const UPLIFT: &str = "who-to-target";
const RATING: &str = "rating-scale";
const SEVERAL: &str = "several-numbers";
const ORDER: &str = "put-in-order";
const DETAILS: &str = "pull-details";

/// A template's example: its file name, content type and bytes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Example {
    pub file_name: String,
    pub content_type: &'static str,
    pub data: Vec<u8>,
}

/// Whether this server makes the template's example as the Go server
/// does. Go's math is matched as amd64 works it out, so elsewhere the Go
/// server makes them all; and the photos-with-details ZIPs hold a CSV
/// compressed with Go's compress/flate, which is not ported.
pub fn made_here(t: &Template) -> bool {
    cfg!(target_arch = "x86_64") && t.data != PHOTO_TABLE
}

/// Go's `templates.Example`: the same template always gives the same data.
pub fn example(t: &Template) -> Example {
    example_seeded(t, fnv64a(t.id.as_bytes()))
}

/// [`example`] from another seed, for the tests.
fn example_seeded(t: &Template, seed: u64) -> Example {
    let mut g = Gen {
        t,
        r: Rand::new(Pcg::new(seed, 7)),
        photos: None,
    };
    if t.data == PHOTOS {
        return Example {
            file_name: format!("{}-example.zip", t.id),
            content_type: "application/zip",
            data: g.photos(),
        };
    }
    if t.data == PHOTO_TABLE {
        return Example {
            file_name: format!("{}-example.zip", t.id),
            content_type: "application/zip",
            data: g.photo_table(),
        };
    }
    let records = match t.arch.as_str() {
        RECOMMEND => g.picks(EXAMPLE_ROWS),
        BEST_ACTION => g.actions(EXAMPLE_ROWS),
        PLAN => g.journeys(EXAMPLE_ROWS),
        NEARBY => g.nearby(EXAMPLE_ROWS),
        SURVIVAL => g.survival(EXAMPLE_ROWS),
        MULTI_LABEL => g.lines(EXAMPLE_ROWS),
        DUPLICATES => g.accounts(EXAMPLE_ROWS / 4),
        TOGETHER => g.baskets(EXAMPLE_ROWS),
        FEW_ANSWERS => g.few_answers(EXAMPLE_ROWS * 2),
        UPLIFT => g.campaign(EXAMPLE_ROWS * 2),
        RATING => g.ratings(EXAMPLE_ROWS),
        ORDER => g.lists(EXAMPLE_ROWS),
        SEVERAL => g.several(EXAMPLE_ROWS),
        DETAILS => g.messages(EXAMPLE_ROWS),
        _ => g.table(EXAMPLE_ROWS),
    };
    let name = if t.table.is_empty() { &t.id } else { &t.table };
    Example {
        file_name: format!("{name}-example.csv"),
        content_type: "text/csv",
        data: csv(&records),
    }
}

/// Go's 64-bit FNV-1a.
fn fnv64a(b: &[u8]) -> u64 {
    b.iter().fold(0xcbf2_9ce4_8422_2325, |h, &c| {
        (h ^ u64::from(c)).wrapping_mul(0x0100_0000_01b3)
    })
}

/// Records as Go's `csv.Writer` writes them.
fn csv(records: &[Vec<String>]) -> Vec<u8> {
    let mut out = String::new();
    for r in records {
        write_record(&mut out, r);
    }
    out.into_bytes()
}

/// The photos a photos-with-details table names as it is made: each
/// photo's name and its answer's index.
type Pics = Vec<(String, usize)>;

struct Gen<'a> {
    t: &'a Template,
    r: Rand,
    /// While a photos-with-details table is made: the photos' name prefix
    /// and the photos named so far.
    photos: Option<(String, Pics)>,
}

/// An empty column, for a template with none (Go's `Column{}`).
static NO_COLUMN: Column = Column {
    name: String::new(),
    kind: String::new(),
    meaning: String::new(),
    examples: Vec::new(),
    optional: false,
};

impl<'a> Gen<'a> {
    /// The answer column (Go's `Template.Answer`).
    fn answer(&self) -> &'a Column {
        self.t.columns.last().unwrap_or(&NO_COLUMN)
    }

    /// The input column at `i`, or an empty one.
    fn input(&self, i: usize) -> &'a Column {
        self.t.inputs().get(i).unwrap_or(&NO_COLUMN)
    }

    /// A weight between 0.5 and 1.5, either way round.
    fn weight(&mut self) -> f64 {
        let size = 0.5 + self.r.float64();
        let sign = 1 - 2 * self.r.int_n(2) as i64;
        size * sign as f64
    }

    /// The values the answer column takes in the examples.
    fn answers(&self) -> Vec<String> {
        let mut out = distinct(&self.answer().examples);
        if self.t.kind == YES_NO {
            let (mut yes, mut no) = ("yes".to_owned(), "no".to_owned());
            for e in &out {
                match yes_no(e) {
                    Some(true) => yes = e.clone(),
                    Some(false) => no = e.clone(),
                    None => {}
                }
            }
            return vec![no, yes];
        }
        if out.len() < 2 {
            out.push("other".to_owned());
        }
        out
    }

    /// The template's column names.
    fn header(&self) -> Vec<String> {
        self.t.columns.iter().map(|c| c.name.clone()).collect()
    }

    /// Rows of made-up data: each input gets a hidden score per row and
    /// the answer is a weighted mix of them, with some noise.
    fn table(&mut self, rows: usize) -> Vec<Vec<String>> {
        let mut out = vec![self.header()];
        let inputs = self.t.inputs();
        let answers = self.answers();
        let classes = if self.t.kind == NUMBER {
            1
        } else {
            answers.len()
        };
        let mut weights = vec![vec![0.0; inputs.len()]; classes];
        for w in &mut weights {
            for (j, input) in inputs.iter().enumerate() {
                w[j] = self.weight();
                if self.t.arch == DISCOUNT && input.name.contains("discount") {
                    w[j] = 1.5; // a bigger discount closes more deals
                }
            }
        }
        let answer = self.answer();
        let (lo, hi, whole, positive) = number_range(&answer.examples);
        let norm = (inputs.len().max(1) as f64).sqrt();
        for i in 0..rows {
            let z: Vec<f64> = inputs.iter().map(|_| self.r.norm_float64()).collect();
            let mut score = vec![0.0; classes];
            for (c, s) in score.iter_mut().enumerate() {
                for (j, input) in inputs.iter().enumerate() {
                    if reads(input) {
                        *s += weights[c][j] * z[j];
                    }
                }
                *s = *s / norm + 0.35 * self.r.norm_float64();
            }
            let mut at = 0; // the answer's index, for picking text and photos
            let value = if self.t.kind == NUMBER {
                let v = (lo + hi) / 2.0 + score[0] * (hi - lo) / 2.0;
                at = nearest(&answer.examples, v);
                format_number(v, whole, positive)
            } else {
                if self.t.kind == YES_NO {
                    if score[0] > 1.0 {
                        at = 1; // about one row in six says yes
                    }
                } else {
                    for c in 0..score.len() {
                        if score[c] > score[at] {
                            at = c;
                        }
                    }
                }
                answers[at].clone()
            };
            let mut rec = Vec::with_capacity(self.t.columns.len());
            for (j, input) in inputs.iter().enumerate() {
                rec.push(self.cell(input, z[j], &value, i, at));
            }
            rec.push(value);
            out.push(rec);
        }
        out
    }

    /// Order lines for a recommend template: customers in a few groups of
    /// similar taste, each working through a list of its own.
    fn picks(&mut self, rows: usize) -> Vec<Vec<String>> {
        const CUSTOMERS: usize = 200;
        const PRODUCTS: usize = 60;
        const TASTES: usize = 6;
        const FAVOURITES: usize = 12;
        let inputs = self.t.inputs();
        let people = names(&self.input(0).examples, "C-", CUSTOMERS);
        let items = names(&self.answer().examples, "P-", PRODUCTS);
        let fav: Vec<Vec<usize>> = (0..TASTES)
            .map(|_| self.r.perm(PRODUCTS).into_iter().take(FAVOURITES).collect())
            .collect();
        let mut lists: Vec<Vec<usize>> = vec![Vec::new(); CUSTOMERS];
        for list in &mut lists {
            let k = self.r.int_n(TASTES);
            for i in self.r.perm(FAVOURITES) {
                list.push(fav[k][i]);
                if self.r.float64() < 0.15 {
                    list.push(self.r.int_n(PRODUCTS)); // now and then, something else
                }
            }
        }
        let mut next = vec![0; CUSTOMERS];
        let mut out = vec![self.header()];
        for _ in 0..rows {
            let c = ((CUSTOMERS as f64 * pow(self.r.float64(), 1.3)) as usize).min(CUSTOMERS - 1);
            let p = lists[c][next[c] % lists[c].len()];
            next[c] += 1;
            let mut rec = vec![people[c].clone()];
            for input in inputs.iter().skip(1) {
                let z = 2.0 * self.r.float64() - 1.0;
                rec.push(self.cell(input, z, &items[p], 0, 0));
            }
            rec.push(items[p].clone());
            out.push(rec);
        }
        out
    }

    /// Order lines for a goes-together template: products in sets bought
    /// together, an order taking two to five of a set.
    fn baskets(&mut self, rows: usize) -> Vec<Vec<String>> {
        const PRODUCTS: usize = 60;
        const SETS: usize = 10;
        const EACH: usize = 6;
        let inputs = self.t.inputs();
        let items = names(&self.answer().examples, "P-", PRODUCTS);
        let prefix = prefix(&self.input(0).examples, "O-");
        let mut out = vec![self.header()];
        let mut left = rows;
        let mut order = 0;
        while left > 0 {
            order += 1;
            let set = self.r.int_n(SETS);
            let n = 2 + self.r.int_n(4);
            let mut lines: Vec<usize> = self.r.perm(EACH)[..n]
                .iter()
                .map(|k| set * EACH + k)
                .collect();
            if self.r.float64() < 0.3 {
                lines.push(self.r.int_n(PRODUCTS));
            }
            let id = format!("{prefix}{}", 1000 + order);
            for p in lines {
                let mut rec = vec![id.clone()];
                for input in inputs.iter().skip(1) {
                    let z = 2.0 * self.r.float64() - 1.0;
                    rec.push(self.cell(input, z, &items[p], 0, 0));
                }
                rec.push(items[p].clone());
                out.push(rec);
                left = left.saturating_sub(1);
            }
        }
        out
    }

    /// A log for a best-action template: a situation, an action picked at
    /// random, and how it turned out.
    fn actions(&mut self, rows: usize) -> Vec<Vec<String>> {
        let inputs = self.t.inputs();
        let (reward, situation) = match inputs.split_last() {
            Some((r, s)) => (r, s),
            None => (&NO_COLUMN, inputs),
        };
        let acts = self.answers();
        let mut weights = Vec::with_capacity(acts.len());
        let mut bias = Vec::with_capacity(acts.len());
        for _ in &acts {
            bias.push(0.6 * self.r.norm_float64());
            weights.push(situation.iter().map(|_| self.weight()).collect::<Vec<_>>());
        }
        let (lo, hi, whole, positive) = number_range(&reward.examples);
        let norm = (situation.len().max(1) as f64).sqrt();
        let mut out = vec![self.header()];
        for i in 0..rows {
            let a = self.r.int_n(acts.len());
            let mut s = bias[a];
            let mut rec = Vec::with_capacity(self.t.columns.len());
            for (j, input) in situation.iter().enumerate() {
                let z = self.r.norm_float64();
                if reads(input) {
                    s += 1.5 * weights[a][j] * z / norm;
                }
                rec.push(self.cell(input, z, &acts[a], i, a));
            }
            let chance = 1.0 / (1.0 + exp(0.8 - s));
            let got = if reward.kind == NUMBER_COL {
                format_number(lo + chance * (hi - lo), whole, positive)
            } else if self.r.float64() < chance {
                "yes".to_owned()
            } else {
                "no".to_owned()
            };
            rec.push(got);
            rec.push(acts[a].clone());
            out.push(rec);
        }
        out
    }

    /// Journeys for a plan-ahead template: a hidden mood, shown as the
    /// first category of the situation, sets what each step brings.
    fn journeys(&mut self, rows: usize) -> Vec<Vec<String>> {
        const MONTHS: usize = 12;
        let inputs = self.t.inputs();
        if inputs.len() < 5 {
            return self.table(rows);
        }
        let situation = &inputs[2..inputs.len() - 2];
        let reward = &inputs[inputs.len() - 2];
        let acts = self.answers();
        let mood_at = situation
            .iter()
            .position(|c| c.kind == CATEGORY && distinct(&c.examples).len() >= 2);
        let mut levels = 3;
        let mut moods = Vec::new();
        if let Some(m) = mood_at {
            moods = distinct(&situation[m].examples);
            levels = moods.len();
        }
        let (lo, hi, whole, positive) = number_range(&reward.examples);
        let mut out = vec![self.header()];
        let who = distinct(&inputs[0].examples);
        let prefix = who.first().map_or("c-", |w| trim_digits(w)).to_owned();
        let mut written = 0;
        let mut c = 0;
        while written < rows {
            let mut mood = 1 + self.r.int_n(levels) as i64;
            let mut zs: Vec<f64> = situation.iter().map(|_| self.r.norm_float64()).collect();
            let mut month = 1;
            while month <= MONTHS && written < rows {
                let a = self.r.int_n(acts.len());
                let mut share = mood as f64 / levels as f64;
                let mut next = mood;
                match a {
                    0 => {
                        share += 0.2;
                        if self.r.float64() < 0.7 {
                            next -= 1;
                        }
                    }
                    1 => {
                        share -= 0.1;
                        if self.r.float64() < 0.7 {
                            next += 1;
                        }
                    }
                    _ => {
                        if self.r.float64() < 0.2 {
                            next -= 1;
                        }
                    }
                }
                next = next.min(levels as i64);
                let mut rec = vec![format!("{prefix}{}", 1000 + c), month.to_string()];
                for (j, input) in situation.iter().enumerate() {
                    if Some(j) == mood_at {
                        let m = usize::try_from(mood - 1).unwrap_or(0);
                        rec.push(moods.get(m).cloned().unwrap_or_default());
                        continue;
                    }
                    zs[j] = 0.8 * zs[j] + 0.6 * self.r.norm_float64();
                    rec.push(self.cell(input, zs[j], &acts[a], written, a));
                }
                let got = lo + go_max(0.0, share + 0.05 * self.r.norm_float64()) * (hi - lo) / 1.2;
                let ended = next <= 0;
                rec.push(format_number(got, whole, positive));
                rec.push(if ended { "yes" } else { "no" }.to_owned());
                rec.push(acts[a].clone());
                out.push(rec);
                written += 1;
                if ended {
                    break;
                }
                mood = next;
                month += 1;
            }
            c += 1;
        }
        out
    }

    /// Order lines for a recommend-nearby template: customers around the
    /// example places, buying what their category buys and what is local.
    fn nearby(&mut self, rows: usize) -> Vec<Vec<String>> {
        let inputs = self.t.inputs();
        let mut cats = distinct(&self.input(1).examples);
        if cats.is_empty() {
            cats = vec!["retail".to_owned()];
        }
        let (lats, lons) = (&self.input(2).examples, &self.input(3).examples);
        let mut places: Vec<(f64, f64)> = Vec::new();
        for (lat, lon) in lats.iter().zip(lons) {
            if let (Some(lat), Some(lon)) = (parse_number(lat), parse_number(lon)) {
                if !places.iter().any(|p| p.0 == lat && p.1 == lon) {
                    places.push((lat, lon));
                }
            }
        }
        if places.is_empty() {
            places.push((0.0, 0.0));
        }
        let mut products = distinct(&self.answer().examples);
        let more = 60_usize.saturating_sub(products.len());
        products.extend(names(&[], "SKU-", more));
        let n = products.len();
        let core: Vec<Vec<usize>> = cats
            .iter()
            .map(|_| self.r.perm(n).into_iter().take(5.min(n)).collect())
            .collect();
        let local: Vec<Vec<Vec<usize>>> = places
            .iter()
            .map(|_| {
                cats.iter()
                    .map(|_| self.r.perm(n).into_iter().take(3.min(n)).collect())
                    .collect()
            })
            .collect();
        let customers = (rows / 5).max(10);
        let people = names(&self.input(0).examples, "C-", customers);
        let mut out = vec![self.header()];
        for person in &people {
            let c = self.r.int_n(places.len());
            let k = self.r.int_n(cats.len());
            // About 10 km around the centre.
            let lat = places[c].0 + 0.06 * self.r.norm_float64();
            let lon = places[c].1 + 0.06 * self.r.norm_float64();
            let likes: Vec<usize> = core[k].iter().chain(&local[c][k]).copied().collect();
            let mut picked = vec![false; n];
            for _ in 0..3 + self.r.int_n(5) {
                let mut p = likes[self.r.int_n(likes.len())];
                if self.r.float64() < 0.1 {
                    p = self.r.int_n(n);
                }
                if picked[p] {
                    continue;
                }
                picked[p] = true;
                let mut rec = vec![
                    person.clone(),
                    cats[k].clone(),
                    format!("{lat:.5}"),
                    format!("{lon:.5}"),
                ];
                for input in inputs.iter().skip(4) {
                    let z = 2.0 * self.r.float64() - 1.0;
                    rec.push(self.cell(input, z, &products[p], 0, 0));
                }
                rec.push(products[p].clone());
                out.push(rec);
            }
        }
        out
    }

    /// Rows for a time-to-event template: how soon it happens follows the
    /// other inputs; each row is watched for a while.
    fn survival(&mut self, rows: usize) -> Vec<Vec<String>> {
        let inputs = self.t.inputs();
        let (watched, situation) = match inputs.split_last() {
            Some((w, s)) => (w, s),
            None => (&NO_COLUMN, inputs),
        };
        let (lo, hi, _, _) = number_range(&watched.examples);
        // The usual time is a third of the way into the watch.
        let typical = lo + (hi - lo) / 3.0;
        let weights: Vec<f64> = situation.iter().map(|_| self.weight()).collect();
        let norm = (situation.len().max(1) as f64).sqrt();
        let mut out = vec![self.header()];
        for i in 0..rows {
            let mut rec = Vec::with_capacity(self.t.columns.len());
            let mut score = 0.0;
            for (j, input) in situation.iter().enumerate() {
                let z = self.r.norm_float64();
                if reads(input) {
                    score += weights[j] * z / norm;
                }
                rec.push(self.cell(input, z, "", i, 0));
            }
            let when = self.r.exp_float64() * typical * exp(-1.2 * score);
            let mut watch = lo + self.r.float64() * (hi - lo);
            let mut happened = "no";
            if when <= watch {
                watch = when;
                happened = "yes";
            }
            rec.push(format_number(go_max(watch, 0.5), false, true));
            rec.push(happened.to_owned());
            out.push(rec);
        }
        out
    }

    /// One input cell from its hidden score z.
    fn cell(&mut self, c: &Column, z: f64, answer: &str, row: usize, at: usize) -> String {
        match c.kind.as_str() {
            NUMBER_COL => {
                let (lo, hi, whole, positive) = number_range(&c.examples);
                format_number((lo + hi) / 2.0 + z * (hi - lo) / 2.0, whole, positive)
            }
            YES_NO_COL => if z > 0.4 { "yes" } else { "no" }.to_owned(),
            CATEGORY => {
                let vals = distinct(&c.examples);
                if vals.is_empty() {
                    return String::new();
                }
                let k = (normal(z) * vals.len() as f64) as usize;
                vals[k.min(vals.len() - 1)].clone()
            }
            TEXT_COL => self.text(c, answer, at),
            PHOTO => match &mut self.photos {
                Some((prefix, pics)) => {
                    let name = format!("{prefix}{:05}.jpg", row + 1);
                    pics.push((name.clone(), at));
                    format!("photos/{name}")
                }
                None => String::new(),
            },
            _ => String::new(),
        }
    }

    /// A message for a row: mostly the example written next to the same
    /// answer, mixed with the others.
    fn text(&mut self, c: &Column, answer: &str, at: usize) -> String {
        const FILLER: [&str; 8] = [
            "please",
            "today",
            "again",
            "thanks",
            "this week",
            "as soon as possible",
            "for the second time",
            "on site",
        ];
        let ans = &self.answer().examples;
        let mut same = Vec::new();
        let mut all = Vec::new();
        for (k, e) in c.examples.iter().enumerate() {
            if e.is_empty() {
                continue;
            }
            all.push(e);
            if (self.t.kind == NUMBER && k == at)
                || (self.t.kind != NUMBER && ans.get(k).is_some_and(|a| a == answer))
            {
                same.push(e);
            }
        }
        if all.is_empty() {
            return String::new();
        }
        let mut base = all[self.r.int_n(all.len())].clone();
        if !same.is_empty() && self.r.float64() < 0.8 {
            base = same[self.r.int_n(same.len())].clone();
        }
        if self.r.float64() < 0.5 {
            base.push_str(", ");
            base.push_str(FILLER[self.r.int_n(FILLER.len())]);
        }
        base
    }

    /// Rows for a multi-label template, whose answer lists several values
    /// separated by semicolons.
    fn lines(&mut self, rows: usize) -> Vec<Vec<String>> {
        let inputs = self.t.inputs();
        let mut labels: Vec<String> = Vec::new();
        for e in &self.answer().examples {
            for v in e.split(';') {
                let v = v.trim();
                if !v.is_empty() && !labels.iter().any(|l| l == v) {
                    labels.push(v.to_owned());
                }
            }
        }
        let weights: Vec<Vec<f64>> = labels
            .iter()
            .map(|_| inputs.iter().map(|_| self.weight()).collect())
            .collect();
        let norm = (inputs.len().max(1) as f64).sqrt();
        let mut out = vec![self.header()];
        for i in 0..rows {
            let z: Vec<f64> = inputs.iter().map(|_| self.r.norm_float64()).collect();
            let mut got = Vec::new();
            for (l, name) in labels.iter().enumerate() {
                let mut s = 0.0;
                for (j, input) in inputs.iter().enumerate() {
                    if input.kind != TEXT_COL {
                        s += weights[l][j] * z[j];
                    }
                }
                s = s / norm + 0.4 * self.r.norm_float64();
                if s > 0.2 {
                    got.push(name.as_str());
                }
            }
            let mut rec = Vec::with_capacity(self.t.columns.len());
            for (j, input) in inputs.iter().enumerate() {
                rec.push(self.cell(input, z[j], "", i, 0));
            }
            rec.push(got.join("; "));
            out.push(rec);
        }
        out
    }

    /// A customer master for a duplicate finder: each business once, and
    /// about one in six again under another spelling.
    fn accounts(&mut self, rows: usize) -> Vec<Vec<String>> {
        const FIRST: [&str; 16] = [
            "Maju", "Sinar", "Sumber", "Cahaya", "Mitra", "Karya", "Berkah", "Indah", "Jaya",
            "Abadi", "Makmur", "Sentosa", "Mulia", "Prima", "Agung", "Lestari",
        ];
        const SECOND: [&str; 12] = [
            "Jaya",
            "Abadi",
            "Rejeki",
            "Makmur",
            "Sejahtera",
            "Bersama",
            "Utama",
            "Mandiri",
            "Sentosa",
            "Perkasa",
            "Gemilang",
            "Lancar",
        ];
        const FORMS: [&str; 4] = ["PT", "CV", "Toko", "UD"];
        const STREETS: [&str; 8] = [
            "Sudirman",
            "Ahmad Yani",
            "Diponegoro",
            "Gatot Subroto",
            "Merdeka",
            "Pahlawan",
            "Veteran",
            "Asia Afrika",
        ];
        const CITIES: [&str; 6] = [
            "Jakarta", "Surabaya", "Bandung", "Medan", "Semarang", "Makassar",
        ];
        #[derive(Clone, Default)]
        struct Biz {
            name: String,
            form: String,
            street: String,
            city: String,
            phone: String,
            mail: String,
        }
        let ids = names(&self.answer().examples, "C-", rows);
        let mut out = vec![self.header()];
        let mut made: Vec<Biz> = Vec::new();
        for id in &ids {
            let twin = made.len() > 10 && self.r.int_n(6) == 0;
            let b = if twin {
                let mut b = made[self.r.int_n(made.len())].clone();
                b.name = match self.r.int_n(3) {
                    0 => format!("{}, {}", b.name, b.form), // the legal form at the end
                    1 => format!("{} {}", b.form, b.name).to_uppercase(),
                    _ => format!("{}. {}", b.form, b.name).to_lowercase(),
                };
                b.phone = b.phone.replace(' ', "-");
                b.street = b.street.replacen("Jl. ", "Jalan ", 1);
                b
            } else {
                let first = FIRST[self.r.int_n(FIRST.len())];
                let second = SECOND[self.r.int_n(SECOND.len())];
                let name = format!("{first} {second} {}", 1 + self.r.int_n(99));
                let form = FORMS[self.r.int_n(FORMS.len())].to_owned();
                let street = STREETS[self.r.int_n(STREETS.len())];
                let street = format!("Jl. {street} {}", 1 + self.r.int_n(200));
                let city = CITIES[self.r.int_n(CITIES.len())].to_owned();
                let area = 21 + self.r.int_n(70);
                let mid = self.r.int_n(1000);
                let end = self.r.int_n(10000);
                let mail = format!("{}@mail.co.id", name.replace(' ', "").to_lowercase());
                let b = Biz {
                    name,
                    form,
                    street,
                    city,
                    phone: format!("0{area} {mid:03} {end:04}"),
                    mail,
                };
                made.push(b.clone());
                b
            };
            let name = if twin {
                b.name.clone()
            } else {
                format!("{} {}", b.form, b.name)
            };
            let mut rec: Vec<String> = self
                .t
                .inputs()
                .iter()
                .map(|input| match input.name.as_str() {
                    "customer_name" => name.clone(),
                    "address" => b.street.clone(),
                    "city" => b.city.clone(),
                    "phone" => b.phone.clone(),
                    "email" => b.mail.clone(),
                    _ => String::new(),
                })
                .collect();
            rec.push(id.clone());
            out.push(rec);
        }
        out
    }

    /// A table template's rows with only one answer in ten filled in.
    /// (Go writes the table as CSV and reads it back first, which gives
    /// the same records: no cell holds a carriage return.)
    fn few_answers(&mut self, rows: usize) -> Vec<Vec<String>> {
        let mut all = self.table(rows);
        for (i, r) in all.iter_mut().skip(1).enumerate() {
            if i % 10 != 0 {
                if let Some(last) = r.last_mut() {
                    last.clear();
                }
            }
        }
        all
    }

    /// Rows for a who-to-target template: the situation, whether each got
    /// the action, and whether it turned out well.
    fn campaign(&mut self, rows: usize) -> Vec<Vec<String>> {
        let inputs = self.t.inputs();
        let situation = inputs.split_last().map_or(inputs, |(_, s)| s);
        let weights: Vec<f64> = situation.iter().map(|_| self.weight()).collect();
        let norm = (situation.len().max(1) as f64).sqrt();
        let mut out = vec![self.header()];
        for i in 0..rows {
            let mut rec = Vec::with_capacity(self.t.columns.len());
            let mut base = 0.0;
            let mut lift = 0.0;
            for (j, input) in situation.iter().enumerate() {
                let z = self.r.norm_float64();
                if reads(input) {
                    base += weights[j] * z / norm;
                    if j == 0 {
                        lift = z;
                    }
                }
                rec.push(self.cell(input, z, "", i, 0));
            }
            let got = self.r.int_n(2) == 0;
            let mut p = 1.0 / (1.0 + exp(-(base - 1.0)));
            if got {
                p += 0.25 * tanh(lift);
            }
            let well = self.r.float64() < p;
            rec.push(if got { "yes" } else { "no" }.to_owned());
            rec.push(if well { "yes" } else { "no" }.to_owned());
            out.push(rec);
        }
        out
    }

    /// Rows for a rating template, whose answers come lowest first.
    fn ratings(&mut self, rows: usize) -> Vec<Vec<String>> {
        let inputs = self.t.inputs();
        let steps = self.answers();
        let weights: Vec<f64> = inputs.iter().map(|_| self.weight()).collect();
        let norm = (inputs.len().max(1) as f64).sqrt();
        let k = steps.len() as f64;
        let mut out = vec![self.header()];
        for i in 0..rows {
            let mut rec = Vec::with_capacity(self.t.columns.len());
            let mut score = 0.0;
            for (j, input) in inputs.iter().enumerate() {
                let z = self.r.norm_float64();
                if reads(input) {
                    score += weights[j] * z / norm;
                }
                rec.push(self.cell(input, z, "", i, 0));
            }
            let at = ((k - 1.0) / 2.0 + (score + 0.3 * self.r.norm_float64()) * (k - 1.0) / 3.0)
                .round() as i64;
            let at = at.clamp(0, steps.len() as i64 - 1);
            rec.push(steps[usize::try_from(at).unwrap_or(0)].clone());
            out.push(rec);
        }
        out
    }

    /// Rows whose answer and Also columns are each a weighted mix of the
    /// other columns.
    fn several(&mut self, rows: usize) -> Vec<Vec<String>> {
        let cols = &self.t.columns;
        let answer = &self.answer().name;
        let answered = |c: &Column| &c.name == answer || self.t.also.contains(&c.name);
        let reads_from: Vec<usize> = (0..cols.len()).filter(|&j| !answered(&cols[j])).collect();
        let marks: Vec<bool> = cols.iter().map(answered).collect();
        let mut weights: Vec<Vec<f64>> = vec![Vec::new(); cols.len()];
        for (j, w) in weights.iter_mut().enumerate() {
            if marks[j] {
                *w = reads_from.iter().map(|_| self.weight()).collect();
            }
        }
        let norm = (reads_from.len().max(1) as f64).sqrt();
        let mut out = vec![self.header()];
        for i in 0..rows {
            let mut z = vec![0.0; cols.len()];
            for &j in &reads_from {
                z[j] = self.r.norm_float64();
            }
            let mut rec = vec![String::new(); cols.len()];
            for (j, c) in cols.iter().enumerate() {
                if !marks[j] {
                    rec[j] = self.cell(c, z[j], "", i, 0);
                    continue;
                }
                let mut score = 0.0;
                for (k, &r) in reads_from.iter().enumerate() {
                    if reads(&cols[r]) {
                        score += weights[j][k] * z[r];
                    }
                }
                score = score / norm + 0.1 * self.r.norm_float64();
                let (lo, hi, whole, positive) = number_range(&c.examples);
                rec[j] = format_number((lo + hi) / 2.0 + score * (hi - lo) / 2.0, whole, positive);
            }
            out.push(rec);
        }
        out
    }

    /// Rows shown together in lists of 8 to 12, the first column naming
    /// the list.
    fn lists(&mut self, rows: usize) -> Vec<Vec<String>> {
        let inputs = self.t.inputs();
        let reads_from = inputs.get(1..).unwrap_or(&[]);
        let weights: Vec<f64> = reads_from.iter().map(|_| self.weight()).collect();
        let answer = self.answer();
        let (lo, hi, whole, positive) = number_range(&answer.examples);
        let norm = (reads_from.len().max(1) as f64).sqrt();
        let mut out = vec![self.header()];
        let mut list = 0;
        let mut i = 0;
        while i < rows {
            let shift = self.r.norm_float64() * 0.5;
            let size = 8 + self.r.int_n(5);
            let mut k = 0;
            while k < size && i < rows {
                let mut rec = vec![format!("S-{:05}", 10001 + list)];
                let mut score = 0.0;
                for (j, input) in reads_from.iter().enumerate() {
                    let z = self.r.norm_float64();
                    if reads(input) {
                        score += weights[j] * z / norm;
                    }
                    rec.push(self.cell(input, z, "", i, 0));
                }
                score += shift + 0.3 * self.r.norm_float64();
                rec.push(format_number(
                    (lo + hi) / 2.0 + score * (hi - lo) / 2.0,
                    whole,
                    positive,
                ));
                out.push(rec);
                k += 1;
                i += 1;
            }
            list += 1;
        }
        out
    }

    /// Customer messages in English and Indonesian, each naming an order
    /// number, most an amount and an email address.
    fn messages(&mut self, rows: usize) -> Vec<Vec<String>> {
        const NAMES: [&str; 12] = [
            "sari", "budi", "dewi", "agus", "maria", "john", "lina", "rina", "tom", "putri",
            "andi", "nina",
        ];
        const HOSTS: [&str; 5] = [
            "gmail.com",
            "yahoo.co.id",
            "outlook.com",
            "mail.com",
            "kantor.co.id",
        ];
        let r = &mut self.r;
        let mut out = vec![self.t.columns.iter().map(|c| c.name.clone()).collect()];
        for _ in 0..rows {
            let order = match r.int_n(10) {
                0 => String::new(),
                1..=3 => format!("SO{}", 100_000 + r.int_n(900_000)),
                _ => format!("INV-{:05}", r.int_n(100_000)),
            };
            let mut email = String::new();
            if r.int_n(4) != 0 {
                let sep = ["", ".", "_"][r.int_n(3)];
                let name = NAMES[r.int_n(NAMES.len())];
                let n = r.int_n(100);
                let host = HOSTS[r.int_n(HOSTS.len())];
                email = format!("{name}{sep}{n}@{host}");
                if r.int_n(3) == 0 {
                    let first = NAMES[r.int_n(NAMES.len())];
                    let last = NAMES[r.int_n(NAMES.len())];
                    let host = HOSTS[r.int_n(HOSTS.len())];
                    email = format!("{first}.{}@{host}", &last[..1]);
                }
            }
            let mut amount = String::new();
            if r.int_n(3) != 0 {
                let whole = 5 + r.int_n(995);
                amount = format!("Rp {whole}.{:03}", 500 * r.int_n(2));
            }
            let mobile = 11 + r.int_n(9);
            let phone = format!("08{mobile}{:08}", r.int_n(100_000_000));
            let day = 1 + r.int_n(28);
            let date = format!("{day}/{}/2026", 1 + r.int_n(12));
            let mut parts: Vec<String> = Vec::new();
            let en = r.int_n(2) == 0;
            // Two of each three lines name the order only; Go's Sprintf
            // adds the date it was also given at the end.
            let extra = format!("%!(EXTRA string={date})");
            if order.is_empty() && en {
                parts.push(format!("Hello, I can't log in since {date}."));
            } else if order.is_empty() {
                parts.push(format!("Halo, saya tidak bisa masuk sejak {date}."));
            } else if en {
                parts.push(match r.int_n(3) {
                    0 => format!("Hi, my order {order} placed on {date} hasn't arrived."),
                    1 => format!("Order #{order} came damaged, the box was open.{extra}"),
                    _ => format!("Where is order {order}? It's been a week.{extra}"),
                });
            } else {
                parts.push(match r.int_n(3) {
                    0 => format!("Halo, pesanan saya {order} dari tanggal {date} belum sampai."),
                    1 => format!("Tolong cek invoice {order}, barangnya rusak.{extra}"),
                    _ => format!("Nomor pesanan {order} salah kirim, mohon dibantu.{extra}"),
                });
            }
            if !amount.is_empty() {
                let pay = r.int_n(2);
                parts.push(match (en, pay) {
                    (true, 0) => format!("I paid {amount} for it."),
                    (true, _) => format!("Please refund {amount}."),
                    (false, 0) => format!("Total {amount} sudah saya transfer."),
                    (false, _) => format!("Mohon refund {amount}."),
                });
            }
            if r.int_n(2) == 0 {
                let ticket = 1000 + r.int_n(9000);
                parts.push(match r.int_n(3) {
                    0 => format!("Call me at {phone}."),
                    1 => format!("WA {phone}"),
                    _ => format!("Ticket {ticket} from last week."),
                });
            }
            if !email.is_empty() {
                parts.push(match r.int_n(3) {
                    0 => format!("Reply to {email}"),
                    1 => format!("Email saya: {email}"),
                    _ => format!("You can reach me at {email}."),
                });
            }
            parts.push(["Thanks", "Terima kasih", "Thank you!", "Salam"][r.int_n(4)].to_owned());
            let message = parts.join(" ");
            let rec = self
                .t
                .columns
                .iter()
                .map(|c| match c.name.as_str() {
                    "order_no" => order.clone(),
                    "email" => email.clone(),
                    "amount" => amount.clone(),
                    _ => message.clone(),
                })
                .collect();
            out.push(rec);
        }
        out
    }
}

impl Gen<'_> {
    /// A ZIP of photo folders.
    fn photos(&mut self) -> Vec<u8> {
        let t = self.t;
        let mut z = zip::Writer::new();
        for (c, f) in t.folders.iter().enumerate() {
            for i in 0..EXAMPLE_PHOTOS_EACH {
                let name = format!("{}-example/{}/{}-{:03}.jpg", t.id, f.name, f.name, i + 1);
                let jpg = jpeg::encode(&self.picture(c, t.folders.len()), 85);
                z.add(&name, zip::STORE, &jpg, &jpg);
            }
        }
        z.finish()
    }

    /// A ZIP of a data.csv and the photos it names.
    fn photo_table(&mut self) -> Vec<u8> {
        let mut prefix = "photo".to_owned();
        for c in &self.t.columns {
            if let Some(base) = c.examples.first().filter(|_| c.kind == PHOTO) {
                let base = base.rsplit('/').next().unwrap_or(base);
                prefix = trim_digits(base.strip_suffix(".jpg").unwrap_or(base)).to_owned();
            }
        }
        self.photos = Some((prefix, Vec::new()));
        let table = csv(&self.table(EXAMPLE_PHOTO_ROWS));
        let pics = self.photos.take().map(|(_, p)| p).unwrap_or_default();
        let mut z = zip::Writer::new();
        // Go deflates data.csv (compress/flate, level 5), which is not
        // ported: stored here, these examples are left to the Go server
        // (`made_here`).
        z.add("data.csv", zip::STORE, &table, &table);
        let classes = self.answers().len();
        for (name, answer) in pics {
            let jpg = jpeg::encode(&self.picture(answer, classes), 85);
            z.add(&format!("photos/{name}"), zip::STORE, &jpg, &jpg);
        }
        z.finish()
    }

    /// A made-up photo for answer c of n: a background and a shape whose
    /// colour and form depend on the answer, at a random place.
    fn picture(&mut self, c: usize, n: usize) -> Rgba {
        const SIDE: usize = 64;
        let mut img = Rgba::new(SIDE, SIDE);
        let hue = c as f64 / n.max(1) as f64;
        let bg = hsv(hue + 0.5, 0.15, 0.9);
        let fg = hsv(hue, 0.7, 0.55);
        let cx = (SIDE / 2 + self.r.int_n(17)) as i64 - 8;
        let cy = (SIDE / 2 + self.r.int_n(17)) as i64 - 8;
        let rad = (12 + self.r.int_n(8)) as f64;
        for y in 0..SIDE {
            for x in 0..SIDE {
                let dx = (x as i64 - cx) as f64;
                let dy = (y as i64 - cy) as f64;
                let inside = match c % 3 {
                    0 => dx * dx + dy * dy < rad * rad,                // a round spot
                    1 => dx.abs() < rad * 0.8 && dy.abs() < rad * 0.8, // a square
                    _ => (x + y + c * 5) % 14 < 5 && dx.abs() < rad && dy.abs() < rad, // stripes
                };
                let col = if inside { fg } else { bg };
                let j = self.r.int_n(25) as i64 - 12;
                img.set(
                    x,
                    y,
                    [jitter(col[0], j), jitter(col[1], j), jitter(col[2], j), 255],
                );
            }
        }
        img
    }
}

fn jitter(v: u8, n: i64) -> u8 {
    (i64::from(v) + n).clamp(0, 255) as u8
}

/// A colour from hue (0 to 1, wrapping), saturation and value.
fn hsv(h: f64, s: f64, v: f64) -> [u8; 3] {
    let h = (h % 1.0) * 6.0;
    let i = h.floor();
    let f = h - i;
    let (p, q, t) = (v * (1.0 - s), v * (1.0 - s * f), v * (1.0 - s * (1.0 - f)));
    let (r, g, b) = match i as i64 {
        0 => (v, t, p),
        1 => (q, v, p),
        2 => (p, v, t),
        3 => (p, q, v),
        4 => (t, p, v),
        _ => (v, p, q),
    };
    [(r * 255.0) as u8, (g * 255.0) as u8, (b * 255.0) as u8]
}

/// Whether a column's hidden score feeds the answer: all but text and
/// photos.
fn reads(c: &Column) -> bool {
    c.kind != TEXT_COL && c.kind != PHOTO
}

/// The examples, each once.
fn distinct(examples: &[String]) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for e in examples {
        if !e.is_empty() && !out.contains(e) {
            out.push(e.clone());
        }
    }
    out
}

/// Go's `strings.TrimRight(s, "0123456789")`.
fn trim_digits(s: &str) -> &str {
    s.trim_end_matches(|c: char| c.is_ascii_digit())
}

/// The letters before the number of the first example that has some,
/// such as C- of C-1042, or `fallback`.
fn prefix<'a>(examples: &'a [String], fallback: &'a str) -> &'a str {
    examples
        .iter()
        .map(|e| (e, trim_digits(e)))
        .find(|(e, p)| !p.is_empty() && p.len() != e.len())
        .map_or(fallback, |(_, p)| p)
}

/// n names like the examples: their letters, then 1001, 1002 and on.
fn names(examples: &[String], fallback: &str, n: usize) -> Vec<String> {
    let prefix = prefix(examples, fallback);
    (0..n).map(|i| format!("{prefix}{}", 1001 + i)).collect()
}

/// Go's builtin `max` for two float64s: NaN wins, and +0 is above -0.
fn go_max(a: f64, b: f64) -> f64 {
    if a.is_nan() || b.is_nan() {
        f64::NAN
    } else if a == b {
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

/// Go's builtin `min` for two float64s: NaN wins, and -0 is below +0.
fn go_min(a: f64, b: f64) -> f64 {
    if a.is_nan() || b.is_nan() {
        f64::NAN
    } else if a == b {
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

/// Example numbers' range, widened when they are all the same, whether
/// they are whole, and whether none is negative.
fn number_range(examples: &[String]) -> (f64, f64, bool, bool) {
    let (mut lo, mut hi, mut whole, mut positive) = (f64::INFINITY, f64::NEG_INFINITY, true, true);
    for e in examples {
        let Some(f) = parse_number(e) else {
            continue;
        };
        lo = go_min(lo, f);
        hi = go_max(hi, f);
        whole = whole && !e.contains('.');
        positive = positive && f >= 0.0;
    }
    if lo == f64::INFINITY {
        return (0.0, 1.0, false, true);
    }
    if hi - lo < 1e-9 {
        let pad = go_max(lo.abs() * 0.3, 1.0);
        lo -= pad;
        hi += pad;
    }
    (lo, hi, whole, positive)
}

/// A number as Go's `strconv.FormatFloat` writes it, whole or with two
/// decimals. (Rust's fixed formatting rounds the exact value, ties to
/// even, as Go's does.)
fn format_number(v: f64, whole: bool, positive: bool) -> String {
    let v = if positive { go_max(v, 0.0) } else { v };
    if whole {
        format!("{:.0}", v.round())
    } else {
        format!("{v:.2}")
    }
}

/// The index of the example closest to v.
fn nearest(examples: &[String], v: f64) -> usize {
    let (mut best, mut at) = (f64::INFINITY, 0);
    for (i, e) in examples.iter().enumerate() {
        if let Some(f) = parse_number(e) {
            if (f - v).abs() < best {
                best = (f - v).abs();
                at = i;
            }
        }
    }
    at
}

/// The share of a standard normal below z.
fn normal(z: f64) -> f64 {
    0.5 * (1.0 + erf(z / std::f64::consts::SQRT_2))
}

/// Yes or no words.
fn yes_no(v: &str) -> Option<bool> {
    match v.trim().to_lowercase().as_str() {
        "yes" | "y" | "true" | "1" => Some(true),
        "no" | "n" | "false" | "0" => Some(false),
        _ => None,
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::panic)]
mod tests {
    use super::*;
    use sha2::{Digest, Sha256};

    fn hex(b: &[u8]) -> String {
        b.iter().map(|x| format!("{x:02x}")).collect()
    }

    fn data() -> serde_json::Value {
        serde_json::from_str(include_str!("../../testdata/template_examples.json")).unwrap()
    }

    /// Every catalog template's example, as Go 1.27 made it on amd64.
    #[test]
    #[cfg(target_arch = "x86_64")]
    fn examples_as_go_makes_them() {
        let d = data();
        let (_, all) = super::super::all();
        let mut bad = Vec::new();
        let mut made = 0;
        for t in all.iter().filter(|t| made_here(t)) {
            let want = &d["fma"]["examples"][&t.id];
            let got = example(t);
            if got.file_name != want["name"].as_str().unwrap()
                || got.content_type != want["type"].as_str().unwrap()
                || got.data.len() as u64 != want["len"].as_u64().unwrap()
                || hex(&Sha256::digest(&got.data)) != want["sha256"].as_str().unwrap()
            {
                bad.push(t.id.clone());
            }
            made += 1;
        }
        assert!(bad.is_empty(), "{} differ: {bad:?}", bad.len());
        // All but the three photos-with-details templates.
        assert_eq!((made, all.len()), (97, 100));
    }

    /// The generators from other seeds, and with the other `math.Exp` path.
    #[test]
    #[cfg(target_arch = "x86_64")]
    fn examples_from_other_seeds_and_paths() {
        let d = data();
        let (_, all) = super::super::all();
        let seeds = d["fma"]["seeds"].as_object().unwrap();
        assert_eq!(seeds.len(), 3);
        let mut checked = 0;
        for (seed, want) in seeds {
            let seed: u64 = seed.parse().unwrap();
            for t in all.iter().filter(|t| made_here(t)) {
                let Some(want) = want.get(&t.id) else {
                    continue;
                };
                let got = example_seeded(t, seed);
                assert_eq!(
                    hex(&Sha256::digest(&got.data)),
                    want.as_str().unwrap(),
                    "{} seed {seed}",
                    t.id
                );
                checked += 1;
            }
        }
        assert_eq!(checked, 3 * 85 + 12);
        crate::gomath::tests::with_fma(false, || {
            for t in all.iter().filter(|t| made_here(t)) {
                let want = &d["nofma"]["examples"][&t.id];
                let got = example(t);
                assert_eq!(
                    hex(&Sha256::digest(&got.data)),
                    want["sha256"].as_str().unwrap(),
                    "{} without FMA",
                    t.id
                );
            }
        });
    }

    #[test]
    fn fnv_as_go_hashes() {
        assert_eq!(
            fnv64a(b"survival-churn"),
            data()["fma"]["fnv"].as_u64().unwrap()
        );
    }
}
