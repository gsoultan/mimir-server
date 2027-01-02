// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! What says which examples are kept aside for scoring: what each one holds.
//!
//! Every example draws a ticket, a number worked out from what it holds, the
//! run's seed and which of several equal ones it is, and a run keeps those with
//! the lowest aside (see [`split`](crate::examples::split)). A ticket has
//! nothing to do with the other examples. So one kept aside once is kept aside
//! by every later pass too, whether rows were added, went or are read in
//! another order, and what a pass learned can be scored fairly on what a later
//! one keeps aside.
//!
//! How many are kept aside does go by how many examples there are, so the
//! highest ticket kept aside moves a little with that. The few examples near it
//! may change sides: with a thousand rows about one in a hundred of those kept
//! aside, with more rows fewer. An example that was changed since, a row with
//! another number in it, is a new one and draws a new ticket.
//!
//! A ticket must never come out differently in a later version of this server
//! or on another machine: the models people have would then be scored on rows
//! they learned from.

use mimir_data::table::Table;

use crate::error::{Error, Result};
use crate::examples::{fnv1a, Inputs, SAMPLE};
use crate::holdout::Rows;
use crate::memory::narrow;
use crate::renew::ByName;
use crate::settings::Settings;

/// Ends each cell of a row, so that `a,bc` isn't `ab,c`.
const END: u8 = 0x1f;

/// The tickets of a table's rows that have an answer, in the file's order. It
/// gives none when they aren't what says which rows a run with settings s keeps
/// aside. csv is what the table was read from.
///
/// It reads a row at a time and holds a few numbers of each, of which a table
/// has at most [`MAX_ROWS`](mimir_data::table::MAX_ROWS).
pub(crate) fn of_table(t: &Table, csv: &[u8], s: &Settings, seed: u64) -> Result<Vec<u64>> {
    if !say(s, &t.when) {
        return Ok(Vec::new());
    }
    if !s.keep_together.is_empty() {
        return together(t, csv, &s.keep_together, seed);
    }
    Ok(draw(rows(t, csv)?, seed))
}

/// The same for rows that each come with a photo: those of `kept`, places among
/// the rows that have an answer, whose dots are in photos.
pub(crate) fn of_photo_table(
    t: &Table,
    csv: &[u8],
    kept: &[usize],
    photos: &Inputs,
    s: &Settings,
    seed: u64,
) -> Result<Vec<u64>> {
    if !say(s, &t.when) {
        return Ok(Vec::new());
    }
    if !s.keep_together.is_empty() {
        let mut tickets = together(t, csv, &s.keep_together, seed)?;
        narrow(&mut tickets, kept);
        return Ok(tickets);
    }
    let mut held = rows(t, csv)?;
    narrow(&mut held, kept);
    for (row, photo) in held.iter_mut().zip(files(photos)) {
        *row = mix(*row) ^ photo;
    }
    Ok(draw(held, seed))
}

/// The same for photos and sounds, whose folders say what they are.
pub(crate) fn of_files(inputs: &Inputs, s: &Settings, seed: u64) -> Vec<u64> {
    if !say(s, &[]) {
        return Vec::new();
    }
    draw(files(inputs), seed)
}

/// The same for the pieces of photos looked at closely, `counts` of each
/// photo in turn: every piece draws its photo's ticket, so a photo's pieces
/// are kept aside together and none of a photo scored on was learned from.
pub(crate) fn of_pieces(photos: &[u64], counts: &[usize], s: &Settings, seed: u64) -> Vec<u64> {
    if !say(s, &[]) {
        return Vec::new();
    }
    let drawn = draw(photos.to_vec(), seed);
    let each = drawn.iter().zip(counts);
    each.flat_map(|(&t, &n)| std::iter::repeat_n(t, n))
        .collect()
}

/// Whether tickets say what a run with settings s keeps aside. They don't when
/// it keeps nothing aside or, of rows with dates, the latest.
fn say(s: &Settings, when: &[i64]) -> bool {
    s.hold_out > 0.0 && !s.by_count && when.is_empty()
}

/// A number for what each row with an answer holds: its answer, and its cells
/// in the columns the model reads, as they are in the file.
///
/// The columns go by their names, so that their order doesn't matter. One the
/// model doesn't read, such as a number for every row, may change freely.
fn rows(t: &Table, csv: &[u8]) -> Result<Vec<u64>> {
    let read = t.columns.iter().filter(|c| c.width() > 0).map(|c| &c.name);
    let mut names: Vec<String> = read.chain([&t.target]).cloned().collect();
    names.sort_unstable();
    let mut file = Rows::of(csv)?;
    let of = ByName::of(&file.header, &names);
    let answer = ByName::of(&file.header, std::slice::from_ref(&t.target));
    let mut held = Vec::with_capacity(t.rows);
    while let Some(row) = file.read()? {
        // Reading the table left these out.
        if answer.cells(row).all(str::is_empty) {
            continue;
        }
        let cells = of.cells(row);
        held.push(fnv1a(cells.flat_map(|c| c.bytes().chain([END]))));
    }
    Ok(held)
}

/// The same ticket for every row with the same value in this column, so that
/// all of them come out on one side. It has nothing to do with what else a row
/// holds, so one added later goes where its value's others are. Rows without a
/// value have nothing in common and draw one each, by what they hold.
fn together(t: &Table, csv: &[u8], column: &str, seed: u64) -> Result<Vec<u64>> {
    let mut file = Rows::of(csv)?;
    if !file.header.iter().any(|h| h == column) {
        let column = mimir_data::text::go_quote(column);
        return Err(Error::Table(format!(
            "there is no {column} column to keep rows together by"
        )));
    }
    let of = ByName::of(&file.header, &[t.target.clone(), column.to_owned()]);
    let mut tickets = draw(rows(t, csv)?, seed);
    let mut all = tickets.iter_mut();
    while let Some(row) = file.read()? {
        let mut cells = of.cells(row);
        if cells.next().is_none_or(str::is_empty) {
            continue;
        }
        let value = cells.next().unwrap_or_default();
        if let Some(one) = all.next().filter(|_| !value.is_empty()) {
            *one = ticket(seed, fnv1a(value.bytes().chain([END])), 0);
        }
    }
    Ok(tickets)
}

/// A number for what each photo or sound holds: its dots, or its samples. Not
/// its answer, so that one put in another folder stays on its side.
fn files(inputs: &Inputs) -> Vec<u64> {
    match inputs {
        Inputs::Photos { pixels, size, .. } => {
            let photos = pixels.chunks((*size).max(1));
            photos.map(|dots| fnv1a(dots.iter().copied())).collect()
        }
        Inputs::Sounds { samples, size } => {
            let sounds = samples.chunks((*size * SAMPLE).max(1));
            sounds.map(|one| fnv1a(one.iter().copied())).collect()
        }
        Inputs::Rows { .. } => Vec::new(),
    }
}

/// Draws a ticket for each example from the number for what it holds. The
/// second of several equal ones draws another than the first, so that some of a
/// table that repeats are kept aside and not all or none.
fn draw(mut held: Vec<u64>, seed: u64) -> Vec<u64> {
    let mut order: Vec<usize> = (0..held.len()).collect();
    // Equal ones stay in the order they came in.
    order.sort_by_key(|&i| held.get(i).copied());
    let (mut before, mut nth) = (None, 0);
    for i in order {
        let Some(one) = held.get_mut(i) else {
            continue;
        };
        nth = if before == Some(*one) { nth + 1 } else { 0 };
        before = Some(*one);
        *one = ticket(seed, *one, nth);
    }
    held
}

/// The ticket of the nth example that holds this. It is a whole number every
/// reader of JSON reads as it is, and never 0, which says there is none.
fn ticket(seed: u64, held: u64, nth: u64) -> u64 {
    let drawn = mix(mix(mix(seed) ^ held).wrapping_add(nth));
    (drawn >> 11).max(1)
}

/// Makes numbers that are near each other come out far apart (the last step of
/// SplitMix64), and no two of them the same.
fn mix(v: u64) -> u64 {
    let v = v.wrapping_add(0x9e37_79b9_7f4a_7c15);
    let v = (v ^ (v >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
    let v = (v ^ (v >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
    v ^ (v >> 31)
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use std::collections::{BTreeSet, HashMap};
    use std::ops::Range;

    use mimir_arch::Unwatched;

    use crate::examples::Examples;
    use crate::load::{load, Source};
    use crate::settings::DatasetKind;
    use crate::task::SEED;

    use super::*;

    fn settings() -> Settings {
        Settings {
            hold_out: 0.2,
            batch_size: 8,
            ..Settings::default()
        }
    }

    /// The tickets of a table whose answers are in `y`, by what each row holds:
    /// its cells in these columns.
    fn drawn(csv: &str, columns: &[&str]) -> Vec<(Vec<String>, u64)> {
        let src = Source {
            file: csv.to_owned().into(),
            target: "y".into(),
            ..Source::default()
        };
        let t = src.table().unwrap();
        let tickets = of_table(&t, &src.file, &settings(), SEED).unwrap();
        assert_eq!(tickets.len(), t.rows);
        let mut file = Rows::of(&src.file).unwrap();
        let names: Vec<String> = columns.iter().map(|&c| c.to_owned()).collect();
        let of = ByName::of(&file.header, &names);
        let mut rows = Vec::new();
        while let Some(row) = file.read().unwrap() {
            let row: Vec<String> = of.cells(row).map(str::to_owned).collect();
            if row.last().is_some_and(|y| !y.is_empty()) {
                rows.push(row);
            }
        }
        let mut all: Vec<_> = rows.into_iter().zip(tickets).collect();
        all.sort_unstable();
        all
    }

    /// n rows of two numbers and a word, a tenth of them copies of another, as
    /// a table with its columns and rows as `write` puts them.
    fn table(n: usize, head: &str, write: impl Fn(usize, [String; 4]) -> String) -> String {
        let row = |i: usize| {
            let of = if i % 10 == 9 { i - 5 } else { i };
            let word = ["red", "green", "blue"][of % 3];
            let y = ["no", "yes"][of * 7 % 13 % 2];
            let cells = [
                (of * 37 % 1009).to_string(),
                format!("{:.2}", of as f64 / 7.0),
                word.into(),
                y.into(),
            ];
            write(i, cells)
        };
        let rows: String = (0..n).map(row).collect();
        format!("{head}\n{rows}")
    }

    /// A row keeps its ticket whatever else changes: other rows, their order,
    /// the columns' order, spaces, and what the model doesn't read.
    #[test]
    fn a_row_keeps_its_ticket() {
        const READ: [&str; 4] = ["a", "b", "c", "y"];
        let plain = |_: usize, [a, b, c, y]: [String; 4]| format!("{a},{b},{c},{y}\n");
        let was = drawn(&table(300, "a,b,c,y", plain), &READ);
        let all: BTreeSet<u64> = was.iter().map(|r| r.1).collect();
        assert_eq!(all.len(), 300, "copies draw their own");

        let mut turned = table(300, "a,b,c,y", plain);
        let lines: Vec<&str> = turned.lines().skip(1).collect();
        let lines: Vec<&str> = lines.into_iter().rev().collect();
        turned = format!("a,b,c,y\n{}\n", lines.join("\n"));
        assert_eq!(drawn(&turned, &READ), was, "the rows turned round");

        let moved = table(300, " c, y,b , a", |_, [a, b, c, y]| {
            format!("{c}, {y} ,{b},  {a}\n")
        });
        assert_eq!(drawn(&moved, &READ), was, "the columns moved");

        // Numbered in another way, and with rows that have no answer.
        let numbered = table(300, "No,a,b,c,y", |i, [a, b, c, y]| {
            let none = if i % 50 == 0 {
                format!("{},1,2,red,\n", 1300 + i)
            } else {
                String::new()
            };
            format!("{none}{},{a},{b},{c},{y}\n", 1000 - i)
        });
        assert_eq!(drawn(&numbered, &READ), was, "the rows numbered");

        // More rows: those from before are all still there.
        let more = drawn(&table(400, "a,b,c,y", plain), &READ);
        let more: HashMap<u64, Vec<String>> = more.into_iter().map(|(r, t)| (t, r)).collect();
        assert_eq!(more.len(), 400);
        for (row, ticket) in &was {
            assert_eq!(more.get(ticket), Some(row), "a row added");
        }
    }

    /// What was once drawn is drawn by every later version, on every machine.
    #[test]
    fn tickets_stay_what_they_are() {
        let csv = "a,b,y\n1,2,no\n3.50,x y,yes\n1,2,no\n4,é,yes\n5,z,no\n6,z,no\n7,z,no\n8,z,no\n9,z,no\n9,,no\n";
        let tickets: Vec<u64> = {
            let src = Source {
                file: csv.to_owned().into(),
                ..Source::default()
            };
            of_table(&src.table().unwrap(), &src.file, &settings(), SEED).unwrap()
        };
        let first = [
            5_833_313_084_186_193,
            4_366_859_802_357_365,
            1_254_187_031_319_814,
            7_962_182_081_278_556,
        ];
        assert_eq!(tickets[..4], first);
        let photos = Inputs::Photos {
            pixels: vec![1, 2, 3, 4, 5, 6].into(),
            size: 3,
            x: Vec::new(),
            width: 0,
        };
        assert_eq!(
            of_files(&photos, &settings(), SEED),
            [1_065_250_336_561_676, 8_334_939_349_593_845]
        );
        let sounds = Inputs::Sounds {
            samples: [1_i16, -2, 300, -400].map(i16::to_le_bytes).concat().into(),
            size: 2,
        };
        assert_eq!(
            of_files(&sounds, &settings(), SEED),
            [1_174_269_754_369_331, 5_531_059_663_925_706]
        );
        // Another seed draws others.
        assert_ne!(
            of_files(&sounds, &settings(), 7),
            of_files(&sounds, &settings(), SEED)
        );
    }

    /// Tickets are drawn only when they say what is kept aside.
    #[test]
    fn some_runs_need_none() {
        let mut csv = String::from("signup,x,y\n");
        for i in 0..60 {
            csv.push_str(&format!(
                "2026-01-{:02},{},{}\n",
                i % 28 + 1,
                i * 7 % 60,
                i % 2
            ));
        }
        let none = |csv: &str, s: &Settings| {
            let src = Source {
                file: csv.to_owned().into(),
                ..Source::default()
            };
            let t = src.table().unwrap();
            of_table(&t, &src.file, s, SEED).unwrap().is_empty()
        };
        assert!(none(&csv, &settings()), "the latest rows are kept aside");
        let plain = csv.replace("2026-", "").replace("signup", "place");
        assert!(!none(&plain, &settings()));
        for s in [
            Settings {
                hold_out: 0.0,
                ..settings()
            },
            Settings {
                by_count: true,
                ..settings()
            },
        ] {
            assert!(none(&plain, &s));
        }
    }

    /// The rows a run learns from and those it keeps aside, by their numbers,
    /// which are all different.
    fn parted(rows: Range<usize>, s: &Settings) -> (BTreeSet<u32>, BTreeSet<u32>) {
        let rows: String = rows
            .map(|i| format!("{}.5,{}\n", i, ["no", "yes"][i % 3 % 2]))
            .collect();
        let src = Source {
            kind: DatasetKind::Table,
            file: format!("x,y\n{rows}").into(),
            ..Source::default()
        };
        let a = mimir_arch::lookup("table-forest").unwrap();
        let l = load(&src, a, s, SEED, &Unwatched).unwrap();
        let of = |e: &Examples| {
            let mut row = Vec::new();
            e.rows().iter().for_each(|&i| e.write(i, &mut row));
            row.into_iter().map(|x| x as u32).collect::<BTreeSet<u32>>()
        };
        (of(&l.train), of(l.test.as_ref().unwrap()))
    }

    /// Of the rows a later pass keeps aside, hardly any are rows an earlier one
    /// learned from, however many were added or went in between.
    #[test]
    fn hardly_any_row_changes_sides() {
        let s = settings();
        let (learned, aside) = parted(0..1000, &s);
        assert_eq!((learned.len(), aside.len()), (800, 200));
        for (rows, known) in [
            (0..1000, 0),
            (0..1001, 0),
            (0..1005, 1),
            (0..1100, 0),
            (0..2000, 3),
            (0..5000, 15),
            (100..1000, 5),
            (500..1500, 0),
        ] {
            let (_, later) = parted(rows.clone(), &s);
            assert_eq!(later.len(), rows.len() / 5);
            let found = later.intersection(&learned).count();
            assert_eq!(found, known, "of {} for {rows:?}", later.len());
            assert!(known * 100 <= later.len() * 3);
        }

        // Where how many there are says which, it is three in four.
        let s = Settings {
            by_count: true,
            ..s
        };
        let (learned, _) = parted(0..1000, &s);
        let (_, later) = parted(0..1100, &s);
        let known = later.intersection(&learned).count();
        assert!(known * 100 > later.len() * 70, "{known}");
    }
}
