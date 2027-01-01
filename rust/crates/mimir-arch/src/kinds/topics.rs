// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! Text topics: what a table's texts are about.
//!
//! It finds a few topics, each named by its commonest words, by
//! non-negative matrix factorization of the texts' TF-IDF. A new text gets
//! how much it is about each topic.

use std::cmp::Reverse;
use std::collections::{BTreeSet, HashMap, HashSet};
use std::sync::{Arc, LazyLock};

use ferrostat::linalg::{Cholesky, Matrix};
use mimir_data::gorand::{Pcg, Rand};
use mimir_data::gosort::sort_by;
use mimir_data::schema::{count_words, encode_row, stands_for, words, Column, Detector, TEXT};
use mimir_data::text::go_quote;
use serde::{Deserialize, Serialize};

use super::cells::table_error;
use crate::error::{Error, Result};
use crate::learner::{go_on, ByCells, Cells, How, Keeps, Learned, Learner, Makes, Watch};
use crate::module::{questions, Module};
use crate::tensors::Tensors;

/// The fewest and the most topics a model finds.
const FEWEST: usize = 2;
const MOST: usize = 10;
/// The most texts the topics are found from, and the most words they are
/// made of, which bound the work.
const MOST_TEXTS: usize = 5000;
const MOST_WORDS: usize = 3000;
/// How many words name a topic.
const NAMED_BY: usize = 4;
/// How many of a topic's words tell it from the others.
const TOLD_BY: usize = 5;
/// The fewest texts a table needs, and the fewest words they must share.
const FEWEST_TEXTS: usize = 100;
const FEWEST_WORDS: usize = 10;
/// The fewest texts that a word is in which says what some are about.
const SHARED: usize = 3;
/// How often the factors are improved.
const ROUNDS: usize = 150;

/// Words too common to say what a text is about, in English and
/// Indonesian.
static STOP_WORDS: LazyLock<HashSet<&str>> = LazyLock::new(|| {
    "a about above after again against all also am an and any are as at be because been
	before being below between both but by can could did do does doing down during each few for from further had has
	have having he her here hers herself him himself his how i if in into is it its itself just me more most my myself
	no nor not now of off on once only or other our ours ourselves out over own same she should so some still such than
	that the their theirs them themselves then there these they this those through to too under until up very was we
	were what when where which while who whom why will with would you your yours yourself yourselves get got im ive dont
	didnt cant wont isnt its thats please thanks thank hi hello dear one two would also really much many even like
	yang dan di ke dari ini itu dengan untuk pada adalah tidak ada saya kami kita anda mereka dia akan sudah belum juga
	atau karena jadi bisa harus lagi masih sangat hanya oleh dalam sebagai tersebut para agar namun tapi tetapi bahwa
	saat setelah sebelum sampai seperti lebih kalau jika mau ya nya pun lah kah apa siapa mana kapan bagaimana mengapa
	terima kasih tolong mohon halo hai pak bu ibu bapak kak sih dong deh aja saja gak nggak ga tdk sdh blm yg dgn utk"
        .split_whitespace()
        .collect()
});

/// The shape of a model of topics, which holds its weights too, as the
/// file notes it.
#[derive(Clone, Serialize, Deserialize)]
struct Topics {
    /// The width of a question's text, as the schema encodes it.
    features: usize,
    topics: usize,
    /// Turn a text into how much of it is about each topic: topics numbers
    /// for each feature, and one more for each topic.
    weights: Vec<f32>,
    bias: Vec<f32>,
    /// Scales the log shares, so that a text clearly about one topic says
    /// so: found on texts kept aside. 0 reads as 1.
    #[serde(default, skip_serializing_if = "is_zero")]
    sharp: f64,
}

#[allow(clippy::trivially_copy_pass_by_ref)] // as serde calls it
fn is_zero(v: &f64) -> bool {
    *v == 0.0
}

/// Says how much a text is about each topic: the log of each one's share,
/// which a softmax turns into shares that add up to 1.
impl Module for Topics {
    fn width(&self) -> usize {
        self.features
    }

    fn answers(&self) -> usize {
        self.topics
    }

    fn run(&self, rows: &[f32], out: &mut [f32]) -> Result<()> {
        questions(self.features, rows)?;
        let sharp = if self.sharp > 0.0 { self.sharp } else { 1.0 } as f32;
        let answers = out.chunks_exact_mut(self.topics);
        for (x, out) in rows.chunks_exact(self.features).zip(answers) {
            out.copy_from_slice(&self.bias);
            for (x, w) in x.iter().zip(self.weights.chunks_exact(self.topics)) {
                // Most words aren't in a text.
                if *x != 0.0 {
                    out.iter_mut().zip(w).for_each(|(o, w)| *o += x * w);
                }
            }
            out.iter_mut().for_each(|o| *o = o.max(1e-3).ln() * sharp);
        }
        Ok(())
    }
}

fn open(shape: &str, _: &Tensors) -> Result<Arc<dyn Module>> {
    let s: Topics = serde_json::from_str(shape)
        .map_err(|e| Error::Weights(format!("a topics model's shape: {e}")))?;
    let size = s.features.checked_mul(s.topics).filter(|n| *n > 0);
    if size != Some(s.weights.len()) || s.bias.len() != s.topics {
        return Err(Error::Weights(format!(
            "a topics model's shape doesn't fit {} features and {} topics",
            s.features, s.topics
        )));
    }
    Ok(Arc::new(s))
}

/// The column of free text to find topics in, and how it is read: the
/// target when it is text, else the one with the most words.
fn text_column(c: &Cells) -> Option<(usize, Column)> {
    let mut best = None;
    let mut most = 0;
    for (j, name) in c.header.iter().enumerate() {
        let cells = || c.rows.iter().map(|r| r.get(j).unwrap_or_default());
        let mut d = Detector::new(std::slice::from_ref(name), &c.kinds);
        cells().for_each(|v| d.add(0, v));
        let found = d.columns(|add| cells().for_each(|v| add(0, v)));
        let Some(column) = found.into_iter().next().filter(|f| f.kind == TEXT) else {
            continue;
        };
        if *name == c.target {
            return Some((j, column));
        }
        let n = cells().map(count_words).sum();
        if n > most {
            (best, most) = (Some((j, column)), n);
        }
    }
    best
}

/// Whether a word may say what a text is about.
fn says(w: &str) -> bool {
    w.chars().count() >= 3 && !STOP_WORDS.contains(w) && !w.bytes().all(|b| b.is_ascii_digit())
}

/// The part of a number that says how many texts have the word that the rest of it
/// stands for.
const COUNT: u64 = 0xffff;

/// What stands for a word: 48 bits that hardly any two share, and a count of 0.
fn number(w: &str) -> u64 {
    stands_for(w) & !COUNT
}

/// How many of the texts have each word, lowest number first, of the words in at
/// least [`SHARED`] of them and at most half.
///
/// Long texts have many words that no other has: to hold every one as it is
/// written would take many times what the texts do.
fn shared(texts: &[&str]) -> Vec<u64> {
    /// So many are kept before those of the same words are added up.
    const FULL: usize = 1 << 20;
    let add_up = |said: &mut Vec<u64>| {
        said.sort_unstable();
        said.dedup_by(|next, all| {
            let same = *next & !COUNT == *all & !COUNT;
            *all += if same { *next & COUNT } else { 0 };
            same
        });
    };
    let mut said = Vec::with_capacity(texts.iter().map(|text| count_words(text)).sum());
    let mut full = FULL;
    for text in texts {
        let words = words(text).into_iter().filter(|w| says(w));
        let mut own: Vec<u64> = words.map(|w| number(&w) + 1).collect();
        own.sort_unstable();
        own.dedup();
        said.extend(own);
        if said.len() >= full {
            add_up(&mut said);
            full = (2 * said.len()).max(FULL);
        }
    }
    add_up(&mut said);
    said.retain(|w| (SHARED..=texts.len() / 2).contains(&((w & COUNT) as usize)));
    said.shrink_to_fit();
    said
}

/// The commonest of the words that the texts share, no more than [`MOST_WORDS`],
/// each with how many texts it is in.
fn vocabulary(texts: &[&str]) -> Vec<(String, usize)> {
    let mut shared = shared(texts);
    let mut commonest = BTreeSet::new();
    for w in texts.iter().flat_map(|text| words(text)) {
        let own = number(&w);
        let at = shared.partition_point(|of| *of < own);
        let Some(of) = shared.get_mut(at).filter(|of| **of & !COUNT == own) else {
            continue;
        };
        // It is taken where it comes first, and counts for nothing after that.
        let n = *of & COUNT;
        *of = own;
        if n > 0 {
            commonest.insert((Reverse(n as usize), w));
        }
        if commonest.len() > MOST_WORDS {
            commonest.pop_last();
        }
    }
    let all = commonest.into_iter();
    all.map(|(Reverse(n), w)| (w, n)).collect()
}

/// Numbers most of which are 0: those of each row that aren't, with their
/// columns.
type Sparse = Vec<Vec<(usize, f64)>>;

/// Texts as TF-IDF rows over a vocabulary, each scaled to length 1.
struct Bag {
    vocabulary: Vec<String>,
    rows: Sparse,
}

impl Bag {
    /// Reads texts over the words of their [`vocabulary`].
    fn of(texts: &[&str]) -> Bag {
        let vocabulary = vocabulary(texts);
        let rare = |n: usize| (texts.len() as f64 / n as f64).ln();
        let place: HashMap<&str, (usize, f64)> = vocabulary
            .iter()
            .enumerate()
            .map(|(k, (w, n))| (w.as_str(), (k, rare(*n))))
            .collect();
        // The texts are read once more for this, as all of their words take many
        // times what those that count do.
        let row = |text: &&str| {
            let words = words(text);
            let known = words.iter().filter_map(|w| place.get(w.as_str()).copied());
            let mut known: Vec<(usize, f64)> = known.collect();
            known.sort_unstable_by_key(|(k, _)| *k);
            let same = known.chunk_by(|a, b| a.0 == b.0);
            let mut row: Vec<(usize, f64)> = same
                .filter_map(|same| {
                    let (k, rare) = *same.first()?;
                    Some((k, (1.0 + (same.len() as f64).ln()) * rare))
                })
                .collect();
            row.shrink_to_fit();
            let length = row.iter().map(|(_, v)| v * v).sum::<f64>().sqrt();
            row.iter_mut().for_each(|(_, v)| *v /= length);
            row
        };
        let rows = texts.iter().map(row).collect();
        Bag {
            vocabulary: vocabulary.into_iter().map(|(w, _)| w).collect(),
            rows,
        }
    }

    /// The same by word: the texts that have each.
    fn by_word(&self) -> Sparse {
        let mut texts = vec![0; self.vocabulary.len()];
        for (k, _) in self.rows.iter().flatten() {
            if let Some(n) = texts.get_mut(*k) {
                *n += 1;
            }
        }
        let mut out: Sparse = texts.into_iter().map(Vec::with_capacity).collect();
        for (i, row) in self.rows.iter().enumerate() {
            for &(k, v) in row {
                if let Some(word) = out.get_mut(k) {
                    word.push((i, v));
                }
            }
        }
        out
    }
}

/// How much of each text is each topic, and how much each word is of each,
/// k numbers a text and a word.
#[derive(Default)]
struct Factors {
    k: usize,
    texts: Vec<f64>,
    words: Vec<f64>,
}

impl Factors {
    /// Factors the rows of a bag, by_word the other way round, into k
    /// topics, all numbers at least 0, by multiplicative updates on the
    /// squared error.
    fn of(rows: &Sparse, by_word: &Sparse, k: usize, w: &dyn Watch) -> Result<Factors> {
        let mut r = Rand::new(Pcg::new(k as u64, 107));
        let (n, v) = (rows.len(), by_word.len());
        let scale = (1.0 / (k * v) as f64).sqrt();
        let mut next = || scale * (0.5 + r.float64());
        let texts = (0..n * k).map(|_| next()).collect();
        let mut words = vec![0.0; v * k];
        for t in 0..k {
            for word in words.iter_mut().skip(t).step_by(k) {
                *word = next();
            }
        }
        let mut f = Factors { k, texts, words };
        for round in 0..ROUNDS {
            if round % 10 == 0 {
                go_on(w)?;
            }
            improve(&mut f.texts, rows, &f.words, k);
            improve(&mut f.words, by_word, &f.texts, k);
        }
        Ok(f)
    }

    /// How much text i is about each topic.
    fn text(&self, i: usize) -> &[f64] {
        self.texts
            .get(i * self.k..(i + 1) * self.k)
            .unwrap_or_default()
    }

    /// The topic text i is most about; none when it is about none.
    fn main(&self, i: usize) -> Option<usize> {
        let some = self.text(i).iter().enumerate().filter(|(_, v)| **v > 1e-6);
        // The first of those as large.
        some.rev().max_by(|a, b| a.1.total_cmp(b.1)).map(|(t, _)| t)
    }

    /// Topic t's words, the weightiest first.
    fn top_words(&self, t: usize, most: usize) -> Vec<usize> {
        let mut by: Vec<(usize, f64)> = self
            .words
            .iter()
            .skip(t)
            .step_by(self.k)
            .copied()
            .enumerate()
            .collect();
        // Words that weigh the same come as Go's sort leaves them, as a
        // topic's name shows.
        sort_by(&mut by, |a, b| a.1 > b.1);
        by.into_iter().take(most).map(|(j, _)| j).collect()
    }

    /// Whether every topic is the main one of at least 3 in 100 texts, and
    /// shares at most one of its first words with another.
    fn good(&self) -> bool {
        let n = self.texts.len() / self.k.max(1);
        let mut count = vec![0; self.k];
        for t in (0..n).filter_map(|i| self.main(i)) {
            if let Some(c) = count.get_mut(t) {
                *c += 1;
            }
        }
        if count.iter().any(|c| c * 100 < 3 * n) {
            return false;
        }
        let top: Vec<Vec<usize>> = (0..self.k).map(|t| self.top_words(t, TOLD_BY)).collect();
        top.iter().enumerate().all(|(a, own)| {
            top.iter()
                .skip(a + 1)
                .all(|other| other.iter().filter(|j| own.contains(j)).count() <= 1)
        })
    }

    /// Names each topic by its first words, and tells apart two that would
    /// be called the same.
    fn names(&self, vocabulary: &[String]) -> Vec<String> {
        let mut seen: HashMap<String, usize> = HashMap::new();
        (0..self.k)
            .map(|t| {
                let top = self.top_words(t, NAMED_BY);
                let words = top.iter().filter_map(|j| vocabulary.get(*j));
                let name = words.cloned().collect::<Vec<_>>().join(", ");
                let n = seen.entry(name.clone()).or_default();
                *n += 1;
                if *n > 1 {
                    format!("{name} ({n})")
                } else {
                    name
                }
            })
            .collect()
    }
}

/// Brings own, k numbers a row, nearer to making x with other: own *
/// (x other) / (own other' other).
fn improve(own: &mut [f64], x: &Sparse, other: &[f64], k: usize) {
    let mut gram = vec![0.0; k * k];
    for row in other.chunks_exact(k) {
        for (a, line) in row.iter().zip(gram.chunks_exact_mut(k)) {
            line.iter_mut().zip(row).for_each(|(g, b)| *g += a * b);
        }
    }
    let mut toward = vec![0.0; k];
    for (own, x) in own.chunks_exact_mut(k).zip(x) {
        toward.fill(0.0);
        for (j, v) in x {
            let of = other.get(j * k..(j + 1) * k).unwrap_or_default();
            toward.iter_mut().zip(of).for_each(|(s, o)| *s += v * o);
        }
        for (t, (toward, line)) in toward.iter().zip(gram.chunks_exact(k)).enumerate() {
            let made: f64 = own.iter().zip(line).map(|(o, g)| o * g).sum();
            if let Some(o) = own.get_mut(t) {
                *o *= toward / (made + 1e-10);
            }
        }
    }
}

/// The topics of a bag: of 2 to 10, the most that are good, and 2 when
/// none are.
fn find(bag: &Bag, w: &dyn Watch) -> Result<Factors> {
    let by_word = bag.by_word();
    let mut best = Factors::default();
    for k in FEWEST..=MOST {
        let f = Factors::of(&bag.rows, &by_word, k, w)?;
        w.progress(k - FEWEST + 1, MOST - FEWEST + 2);
        if best.k == 0 || f.good() {
            best = f;
        }
    }
    Ok(best)
}

/// Texts as a question holds them, and how much each is about each topic.
struct Texts {
    x: Vec<f32>,
    features: usize,
    shares: Vec<f64>,
    topics: usize,
}

impl Texts {
    fn new(texts: &[&str], column: &Column, f: &Factors) -> Texts {
        let mut x = Vec::with_capacity(texts.len() * column.width());
        for text in texts {
            let cell = [(*text).to_owned()];
            encode_row(&mut x, std::slice::from_ref(column), &cell, |_| {});
        }
        let shares = (0..texts.len()).flat_map(|i| {
            let all: f64 = f.text(i).iter().sum();
            f.text(i)
                .iter()
                .map(move |v| if all > 0.0 { v / all } else { 0.0 })
        });
        Texts {
            x,
            features: column.width(),
            shares: shares.collect(),
            topics: f.k,
        }
    }

    /// Learns to turn the texts from the one at from on into their shares,
    /// by a ridge regression.
    fn learn(&self, from: usize) -> Result<Topics> {
        let (f, k) = (self.features, self.topics);
        let x = self.x.get(from * f..).unwrap_or_default();
        let y = self.shares.get(from * k..).unwrap_or_default();
        // The last column, always 1, is for the bias.
        let mut rows = Vec::with_capacity(x.len() + x.len() / f.max(1));
        for row in x.chunks_exact(f) {
            rows.extend(row.iter().map(|v| f64::from(*v)));
            rows.push(1.0);
        }
        let x = Matrix::from_vec(x.len() / f, f + 1, rows)?;
        let mut gram = x.gram();
        for (j, g) in gram.as_mut_slice().iter_mut().step_by(f + 2).enumerate() {
            // The bias isn't held down.
            *g += if j < f { 1.0 } else { 1e-9 };
        }
        let gram = Cholesky::new(&gram)?;
        let x = x.transpose();
        let solved: Vec<Vec<f64>> = (0..k)
            .map(|t| {
                let own: Vec<f64> = y.iter().skip(t).step_by(k).copied().collect();
                gram.solve(&x.matvec(&own)?)
            })
            .collect::<ferrostat::Result<_>>()?;
        let of = |j: usize| {
            solved
                .iter()
                .map(move |s| s.get(j).map_or(0.0, |v| *v as f32))
        };
        Ok(Topics {
            features: f,
            topics: k,
            weights: (0..f).flat_map(of).collect(),
            bias: of(f).collect(),
            sharp: 0.0,
        })
    }

    /// How far the shares m gives the first n texts, made sharper, are from
    /// their own: the Kullback-Leibler divergence.
    fn apart(&self, answers: &[f32], sharp: f64) -> f64 {
        let k = self.topics;
        let one = |(row, own): (&[f32], &[f64])| {
            let top = f64::from(row.iter().copied().fold(f32::NEG_INFINITY, f32::max));
            let part = |v: &f32| (sharp * (f64::from(*v) - top)).exp();
            let all: f64 = row.iter().map(part).sum();
            let some = row.iter().zip(own).filter(|(_, q)| **q > 0.0);
            some.map(|(v, q)| q * (q / (part(v) / all).max(1e-12)).ln())
                .sum::<f64>()
        };
        let texts = answers.chunks_exact(k).zip(self.shares.chunks_exact(k));
        texts.map(one).sum()
    }
}

/// What column j says in each row where it says a few words.
fn texts(c: &Cells, j: usize) -> Vec<&str> {
    let said = c.rows.iter().filter_map(|r| r.get(j));
    said.filter(|v| count_words(v) >= 2).collect()
}

/// Those of texts the topics are found from, in the order they are read.
fn sample<'a>(texts: &[&'a str]) -> Vec<&'a str> {
    let order = Rand::new(Pcg::new(109, 113)).perm(texts.len());
    let some = order.iter().take(MOST_TEXTS);
    some.filter_map(|&i| texts.get(i).copied()).collect()
}

/// What [`topics`] makes of a table, beside the words of the texts it finds
/// the topics from, which take as much as they are long.
fn makes(c: &Cells) -> Makes {
    let Some((at, column)) = text_column(c) else {
        return Makes::default();
    };
    let sample = sample(&texts(c, at));
    Makes {
        rows: sample.len(),
        width: column.width(),
        beside: sample.iter().map(|v| v.len()).sum(),
        ..Makes::default()
    }
}

/// Finds what a table's texts are about.
fn topics(c: &Cells, w: &dyn Watch) -> Result<Learned> {
    let Some((at, column)) = text_column(c) else {
        return table_error("no column holds free text, like a message, review or note; add one, or pick another kind of model");
    };
    let name = go_quote(&column.name);
    let texts = texts(c, at);
    if texts.len() < FEWEST_TEXTS {
        return table_error(format!("only {} rows of {name} have a few words of text; at least {FEWEST_TEXTS} are needed to find topics", texts.len()));
    }
    let sample = sample(&texts);
    go_on(w)?;
    let bag = Bag::of(&sample);
    if bag.vocabulary.len() < FEWEST_WORDS {
        return table_error(format!("the texts of {name} share too few words to find topics in; topics need words that come up in several texts"));
    }
    let f = find(&bag, w)?;
    // A question reads the text as the schema encodes it; a regression from
    // that to each text's topic shares answers it.
    let all = Texts::new(&sample, &column, &f);
    let (mut accuracy, mut sharp) = (0.0, 1.0);
    // Scored on texts kept aside: how often the answer's main topic is the
    // one the texts were found to be most about.
    let aside = sample.len() / 5;
    if aside >= 20 {
        let m = all.learn(aside)?;
        let asked = all.x.get(..aside * all.features).unwrap_or_default();
        let answers = m.ask(asked)?;
        let known: Vec<bool> = answers
            .chunks_exact(f.k)
            .enumerate()
            .filter_map(|(i, row)| Some(super::auto::best(row) == f.main(i)?))
            .collect();
        let right = known.iter().filter(|r| **r).count();
        accuracy = right as f64 / known.len().max(1) as f64;
        // The sharpness whose shares are nearest the texts' own.
        let mut nearest = f64::INFINITY;
        for s in [1.0, 1.5, 2.0, 3.0, 4.0, 6.0, 8.0] {
            let apart = all.apart(&answers, s);
            if apart < nearest {
                (nearest, sharp) = (apart, s);
            }
        }
    }
    go_on(w)?;
    let m = Topics {
        sharp,
        ..all.learn(0)?
    };
    w.progress(1, 1);
    Ok(Learned {
        model: Tensors::new().with_shape(serde_json::to_string(&m)?),
        columns: vec![column],
        labels: f.names(&bag.vocabulary),
        accuracy,
        ..Learned::default()
    })
}

pub static TOPICS: Learner = Learner {
    how: How::Cells(ByCells {
        learn: topics,
        makes,
        keeps: |_| Keeps::Any,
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

    #[test]
    fn a_bag_leaves_out_what_says_nothing() {
        let texts = [
            "the late parcel",
            "a late refund 2024",
            "late parcel, late refund",
            "refund the parcel",
            "good shop",
            "good staff",
            "good price",
        ];
        let b = Bag::of(&texts);
        assert_eq!(b.vocabulary, ["good", "late", "parcel", "refund"]);
        assert_eq!(b.rows[0].len(), 2);
        // Two of three words in it, one of them twice.
        assert_eq!(b.rows[2].iter().map(|r| r.0).collect::<Vec<_>>(), [1, 2, 3]);
        assert!(b.rows[2][0].1 > b.rows[2][1].1);
        let length: f64 = b.rows[2].iter().map(|r| r.1 * r.1).sum();
        assert!((length - 1.0).abs() < 1e-12);
    }

    /// Words that a few texts share are told from the many more that one has for
    /// itself.
    #[test]
    fn a_bag_has_the_words_that_enough_texts_share() {
        let mut r = Rand::new(Pcg::new(5, 7));
        let mut own = 0;
        let mut said = |_| {
            let mut said = String::new();
            for _ in 0..60 {
                own += 1;
                said.push_str(&format!("shared{} own{own} ", r.int_n(2000)));
            }
            said
        };
        let texts: Vec<String> = (0..200).map(&mut said).collect();
        let texts: Vec<&str> = texts.iter().map(String::as_str).collect();
        let with = |w: &str| {
            let has = texts.iter().filter(|t| t.split(' ').any(|own| own == w));
            has.count()
        };
        let mut shared: Vec<(usize, String)> = (0..2000)
            .map(|i| format!("shared{i}"))
            .map(|w| (with(&w), w))
            .filter(|(n, _)| *n >= 3)
            .collect();
        shared.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.cmp(&b.1)));
        let shared: Vec<String> = shared.into_iter().map(|(_, w)| w).collect();
        assert!((500..2000).contains(&shared.len()), "{}", shared.len());
        assert_eq!(Bag::of(&texts).vocabulary, shared);
    }

    #[test]
    fn says_what_a_table_lacks() {
        let mut c = Cells {
            header: vec!["n".into()],
            rows: (0..200).map(|i| [i.to_string()]).collect(),
            ..Cells::default()
        };
        let why = |c: &Cells| topics(c, &Unwatched).unwrap_err().to_string();
        assert!(why(&c).contains("no column holds free text"), "{}", why(&c));
        c.rows = (0..50)
            .map(|i| [format!("the parcel number {i} came very late again to me")])
            .collect();
        assert!(why(&c).contains("only 50 rows of \"n\""), "{}", why(&c));
    }
}
