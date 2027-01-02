// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! Says when the photos or sounds a model is asked about have stopped looking
//! or sounding like its examples, or it has become less sure of its answers.
//!
//! A photo is not kept with its answer, only the few numbers
//! [`mimir_arch::looks`] tells of it. Each is given a place among the examples
//! with the same answer: 0 when all of those are lighter, say, and 1 when all
//! are darker. One kind of thing may be asked about far more often than it came
//! up in the examples, which is no change in how photos look, and their places
//! stay the same. When the camera changes, they all move one way.
//!
//! How sure a model is has no examples to go by: it is surer of what it learned
//! from than of anything else. So its first answers in use stand in for them.

use std::collections::HashMap;

use mimir_arch::looks;
use mimir_arch::media::{floats, sound_floats, Shown};
use mimir_arch::registry::input;
use mimir_arch::Architecture;
use mimir_data::schema::{is_photo_name, is_sound_name};
use mimir_training::archive::{folder, Archive};
use serde_json::Value;

use super::drift::{Change, MIN_QUESTIONS};
use crate::csv;

/// What a change is of.
pub const PHOTO: &str = "photo";
pub const SOUND: &str = "sound";
pub const ANSWERS: &str = "answers";

/// The name of how sure the model is of its answers, in hundredths.
pub const SURE: &str = "sure";

/// How many of a dataset's photos or sounds are looked at, evenly from all of
/// them, and how many it takes.
const SAMPLE: usize = 1000;
const FEW: usize = 30;

/// How many of a version's first answers say how sure it usually is, and how
/// many it takes.
pub const FIRST: usize = 1000;
const ENOUGH: usize = 300;

/// How far is enough to show on the model's page, and to alert about: of places
/// moved on average, which are 0.5 from the middle at most, and of more at one
/// end than at the other, as a share of all.
const MOVED: (f64, f64) = (0.2, 0.35);
const AT_END: (f64, f64) = (0.1, 0.25);

/// The end of the examples: what is beyond all but these of them. And how many
/// of the first answers were unsure for the model.
const END: f64 = 0.05;
const UNSURE: f64 = 0.1;

/// What was told of many photos, sounds or answers.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Told {
    pub of: String,
    /// What is told of each.
    pub names: Vec<String>,
    /// The answer that goes with each, empty when that isn't known, and its
    /// numbers in the order of `names`.
    pub each: Vec<(String, Vec<f64>)>,
}

impl Told {
    /// Those a data check keeps beside the shapes of the columns.
    pub fn all_from(baseline: &Value) -> Vec<Told> {
        let all = baseline.as_array().into_iter().flatten();
        all.filter_map(Told::from_json).collect()
    }

    fn from_json(v: &Value) -> Option<Told> {
        let texts = |key: &str| -> Option<Vec<String>> {
            let all = v.get(key)?.as_array()?.iter();
            all.map(|t| t.as_str().map(str::to_owned)).collect()
        };
        let answers = texts("answers")?;
        let one = |v: &Value| {
            let (answer, numbers) = v.as_array()?.split_first()?;
            let answer = answers.get(usize::try_from(answer.as_u64()?).ok()?)?;
            let numbers: Option<Vec<f64>> = numbers.iter().map(Value::as_f64).collect();
            Some((answer.clone(), numbers?))
        };
        Some(Told {
            of: v.get("of")?.as_str()?.to_owned(),
            names: texts("names")?,
            each: v.get("each")?.as_array()?.iter().filter_map(one).collect(),
        })
    }

    pub fn json(&self) -> Value {
        let mut answers: Vec<&str> = self.each.iter().map(|(a, _)| a.as_str()).collect();
        answers.sort_unstable();
        answers.dedup();
        let one = |(answer, numbers): &(String, Vec<f64>)| {
            let at = answers.partition_point(|a| *a < answer.as_str());
            let mut all = vec![Value::from(at)];
            all.extend(numbers.iter().map(|n| Value::from(*n)));
            Value::Array(all)
        };
        let each: Vec<Value> = self.each.iter().map(one).collect();
        serde_json::json!({
            "of": self.of, "names": self.names, "answers": answers, "each": each,
        })
    }

    /// The numbers an answer was kept with, in the order of `names`. None when
    /// it was kept without one of them.
    pub fn of_answer(&self, kept: &Value) -> Option<Vec<f64>> {
        self.names.iter().map(|n| kept.get(n)?.as_f64()).collect()
    }

    /// What changed at least a little in recent questions, the biggest change
    /// first. Each comes with the answer it got.
    pub fn compare(&self, lately: &[(String, Vec<f64>)]) -> Vec<Change> {
        let mut examples: HashMap<&str, Vec<&Vec<f64>>> = HashMap::new();
        for (answer, numbers) in &self.each {
            examples.entry(answer).or_default().push(numbers);
        }
        let mut given: HashMap<&str, Vec<&Vec<f64>>> = HashMap::new();
        for (answer, numbers) in lately {
            let answer = match examples.contains_key(answer.as_str()) {
                true => answer.as_str(),
                false => "",
            };
            // An answer without examples has nothing to be compared with.
            if examples.contains_key(answer) {
                given.entry(answer).or_default().push(numbers);
            }
        }
        if given.values().map(Vec::len).sum::<usize>() < MIN_QUESTIONS {
            return Vec::new();
        }
        let numbers = |of: &[&Vec<f64>], i: usize| -> Vec<f64> {
            of.iter().filter_map(|all| all.get(i).copied()).collect()
        };
        let one = |(i, name): (usize, &String)| {
            let pairs = given.iter().filter_map(|(answer, now)| {
                let were = examples.get(answer)?;
                Some((numbers(were, i), numbers(now, i)))
            });
            self.changed(name, pairs.collect())
        };
        let mut out: Vec<Change> = self.names.iter().enumerate().filter_map(one).collect();
        out.sort_by(|a, b| b.score.total_cmp(&a.score));
        out
    }

    /// How one number changed from the examples. For each answer there are
    /// those of its examples, and those of the questions that got it.
    fn changed(&self, name: &str, answers: Vec<(Vec<f64>, Vec<f64>)>) -> Option<Change> {
        let sure = self.of == ANSWERS;
        let end = if sure { UNSURE } else { END };
        let slack = slack(&self.of, name);
        let (mut n, mut was, mut now, mut moved) = (0.0, 0.0, 0.0, 0.0);
        let (mut first, mut last, mut apart) = (0.0, 0.0, 0.0);
        for (mut were, given) in answers {
            if were.is_empty() {
                continue;
            }
            were.sort_by(f64::total_cmp);
            let (of, many) = (were.len() as f64, given.len() as f64);
            n += many;
            was += many * were.iter().sum::<f64>() / of;
            now += given.iter().sum::<f64>();
            apart += many * many / of;
            for v in given {
                let under = were.partition_point(|w| *w < v - slack) as f64;
                let over = of - were.partition_point(|w| *w <= v + slack) as f64;
                let place = 0.5 + (under - over) / (2.0 * of);
                moved += place - 0.5;
                first += f64::from(u8::from(place < end));
                last += f64::from(u8::from(place > 1.0 - end));
            }
        }
        if n <= 0.0 {
            return None;
        }
        let (was, now) = (tenth(was / n), tenth(now / n));
        // At one end there are as many as at the other unless they moved. Of
        // answers only the unsure ones count, and being surer is no bad sign.
        let (moved, ended) = match sure {
            true => ((moved / n).min(0.0), end - (first / n).max(end)),
            false => (moved / n, (last - first) / n),
        };
        // Chance alone almost never gives this much: examples of one answer
        // that is given more than it has examples tell less.
        let chance = 4.0 * (1.0 / n + apart / (n * n)).sqrt();
        let far = |is: f64, (little, a_lot): (f64, f64), spread: f64| {
            let is = if (now - was) * is > 0.0 {
                is.abs()
            } else {
                0.0
            };
            let real = is >= chance * spread;
            (real && is >= little, real && is >= a_lot, is / a_lot)
        };
        // Places are spread evenly from 0 to 1, and ends are there or not.
        let moved = far(moved, MOVED, (1.0_f64 / 12.0).sqrt());
        let ended = far(ended, AT_END, (2.0 * end).sqrt());
        if !moved.0 && !ended.0 {
            return None;
        }
        let way = if now > was { "more" } else { "less" };
        Some(Change {
            column: name.to_owned(),
            score: (moved.2.max(ended.2) * 1000.0).round() / 1000.0,
            a_lot: moved.1 || ended.1,
            summary: said(&self.of, name, way, was, now),
            of: self.of.clone(),
            way: way.to_owned(),
            was,
            now,
        })
    }
}

/// How much nobody would notice: examples can be as alike as photos without any
/// colour.
fn slack(of: &str, name: &str) -> f64 {
    match (of, name) {
        (ANSWERS, _) => 0.0,
        (_, "pitch") => 10.0,
        _ => 1.0,
    }
}

fn tenth(v: f64) -> f64 {
    (v * 10.0).round() / 10.0
}

/// What a change is called when it is listed by name, as columns are.
pub fn called(c: &Change) -> String {
    let name = match (c.of.as_str(), c.column.as_str()) {
        ("", name) => name,
        (ANSWERS, _) => "how sure it is",
        (_, "light") => "how light they are",
        (_, "contrast") => "their contrast",
        (_, "colour") => "how colourful they are",
        (_, "warmth") => "their tint",
        (_, "sharpness") => "how sharp they are",
        (_, "loudness") => "how loud they are",
        (_, "pitch") => "their pitch",
        (_, "silence") => "how much silence is in them",
        (_, name) => name,
    };
    name.to_owned()
}

/// What changed, in a sentence, with the averages there were and are.
fn said(of: &str, name: &str, way: &str, was: f64, now: f64) -> String {
    let (was, now) = (whole(was), whole(now));
    let (unit, more, less) = match (of, name) {
        (ANSWERS, _) => {
            return format!(
                "It is less sure of its answers than it was at first: {now}% on average, against {was}%."
            )
        }
        (_, "light") => ("%", "Lighter", "Darker"),
        (_, "contrast") => ("%", "More contrast", "Flatter"),
        (_, "colour") => ("%", "More colourful", "Paler"),
        (_, "warmth") => ("", "Redder", "Bluer"),
        (_, "sharpness") => ("", "Sharper or grainier", "Blurrier"),
        (_, "loudness") => (" dB", "Louder", "Quieter"),
        (_, "pitch") => (" Hz", "Higher", "Lower"),
        _ => ("%", "More silence", "Less silence"),
    };
    let how = if way == "more" { more } else { less };
    match unit {
        // Nobody can picture these numbers.
        "" => format!("{how} than the examples."),
        _ => format!("{how} than the examples: {now}{unit} on average, against {was}{unit}."),
    }
}

fn whole(f: f64) -> String {
    // No -0.
    format!("{}", f.round() as i64)
}

/// What is told of a photo or sound that was asked about, to keep with its
/// answer; empty for other questions.
pub fn kept(a: &Architecture, given: &[f32]) -> Vec<(&'static str, f64)> {
    let names = looks::told(a).iter().copied();
    names.zip(looks::of(a, given)).collect()
}

/// How sure an answer was, as it is compared.
pub fn sure(confidence: f64) -> Vec<f64> {
    vec![tenth(100.0 * confidence)]
}

/// How sure a version usually is, from its first answers. None while there are
/// few.
pub fn first(answers: Vec<(String, Vec<f64>)>) -> Option<Told> {
    (answers.len() >= ENOUGH).then(|| Told {
        of: ANSWERS.to_owned(),
        names: vec![SURE.to_owned()],
        each: answers,
    })
}

/// Where a table beside photos says which photo is which: its columns with the
/// answer and with the photo.
pub struct Beside {
    pub answer: String,
    pub photo: String,
}

/// How the photos or sounds a model learned from look or sound, from its
/// dataset's ZIP. None when there are too few. Its photos are looked at as the
/// model is `shown` those it is asked about, as another way of shrinking them
/// alone makes them sharper. `labels` are the answers the model gives.
pub fn examples(
    a: &Architecture,
    shown: Shown,
    zip: &[u8],
    labels: &[String],
    beside: Option<&Beside>,
) -> Result<Option<Told>, String> {
    let names = looks::told(a);
    if names.is_empty() {
        return Ok(None);
    }
    let sounds = a.input == input::SOUND;
    let zip = Archive::open(zip).map_err(|e| e.to_string())?;
    let all: Vec<(&str, String)> = match beside {
        Some(at) => rows(&zip, at)?,
        None => {
            let is = if sounds { is_sound_name } else { is_photo_name };
            let all: Vec<&str> = zip.names().filter(|n| is(n)).collect();
            let some = all.iter().step_by(step(all.len()));
            some.map(|n| (*n, folder(n).unwrap_or("").to_owned()))
                .collect()
        }
    };
    let mut each = Vec::new();
    for (name, answer) in all {
        let given = match sounds {
            true => zip.sound(name).map(|s| sound_floats(&s)),
            false => {
                let photo = zip.photo_as(shown, name, a.photo_size());
                photo.map(|p| floats(&p))
            }
        };
        // One that can't be read wasn't learned from.
        let Ok(given) = given else { continue };
        let answer = match labels.contains(&answer) {
            true => answer,
            false => String::new(),
        };
        each.push((answer, looks::of(a, &given)));
    }
    Ok((each.len() >= FEW).then(|| Told {
        of: if sounds { SOUND } else { PHOTO }.to_owned(),
        names: names.iter().map(|n| (*n).to_owned()).collect(),
        each,
    }))
}

/// Of so many, every which one makes the sample.
fn step(all: usize) -> usize {
    all.div_ceil(SAMPLE).max(1)
}

/// Photos that rows of the table beside them name, evenly from all of them,
/// each with its row's answer.
fn rows<'a>(zip: &'a Archive<'_>, at: &Beside) -> Result<Vec<(&'a str, String)>, String> {
    let (path, table) = zip.table().map_err(|e| e.to_string())?;
    let mut r = csv::Reader::new(&table);
    r.trim_leading_space = true;
    let mut rec = csv::Record::default();
    let mut all: Vec<(String, String)> = Vec::new();
    let mut places = None;
    loop {
        match r.read_into(&mut rec) {
            csv::Step::Record => {}
            csv::Step::End => break,
            csv::Step::Broken(e) => return Err(e.to_string()),
        }
        let cells = rec.fields();
        let Some((answer, photo)) = places else {
            let find = |name: &str| {
                let is = |h: &String| h.strip_prefix('\u{feff}').unwrap_or(h).trim() == name;
                cells.iter().position(is)
            };
            places = Some((find(&at.answer), find(&at.photo)));
            continue;
        };
        let cell = |i: Option<usize>| i.and_then(|i| cells.get(i)).map_or("", |c| c.trim());
        if !cell(photo).is_empty() {
            all.push((cell(photo).to_owned(), cell(answer).to_owned()));
        }
    }
    let step = step(all.len());
    let some = all.into_iter().step_by(step);
    Ok(some
        .filter_map(|(photo, answer)| Some((zip.find(&path, &photo)?, answer)))
        .collect())
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::indexing_slicing)]

    use super::*;

    /// 400 numbers from `low` up, a hundred steps over and over.
    fn around(low: f64, step: f64) -> impl Iterator<Item = f64> {
        (0..400).map(move |i| low + step * f64::from(i * 37 % 100))
    }

    fn of(answer: &str, numbers: impl Iterator<Item = f64>) -> Vec<(String, Vec<f64>)> {
        numbers.map(|n| (answer.to_owned(), vec![n])).collect()
    }

    fn light(each: Vec<(String, Vec<f64>)>) -> Told {
        Told {
            of: PHOTO.into(),
            names: vec!["light".into()],
            each,
        }
    }

    #[test]
    fn a_change_is_said_in_plain_words() {
        let base = light(of("", around(40.0, 0.2)));
        let said = |now: Vec<(String, Vec<f64>)>| {
            let c = base.compare(&now).remove(0);
            assert!(c.a_lot, "{c:?}");
            (c.way, c.summary)
        };
        assert_eq!(
            said(of("cat", around(60.0, 0.2))),
            (
                "more".into(),
                "Lighter than the examples: 70% on average, against 50%.".into()
            )
        );
        // One camera in three broke.
        let mut some = of("cat", around(40.0, 0.2));
        some.extend(of("cat", around(0.0, 0.2).take(200)));
        assert_eq!(
            said(some),
            (
                "less".into(),
                "Darker than the examples: 37% on average, against 50%.".into()
            )
        );
        // The same, or all of them like some of the examples, is no reason to
        // worry; and a few questions don't tell.
        assert_eq!(base.compare(&of("cat", around(40.0, 0.2))), []);
        assert_eq!(base.compare(&of("cat", around(47.0, 0.01))), []);
        let few = of("cat", around(0.0, 0.1).take(MIN_QUESTIONS - 1));
        assert_eq!(base.compare(&few), []);
    }

    #[test]
    fn asking_more_about_one_kind_is_no_change() {
        let mut each = of("night", around(0.0, 0.2));
        each.extend(of("day", around(60.0, 0.2)));
        let base = light(each);
        assert_eq!(base.compare(&of("night", around(0.0, 0.2))), []);
        assert_eq!(base.compare(&of("day", around(60.0, 0.2))), []);

        // Days as dark as its nights are one, though it has seen photos like it.
        let dark = base.compare(&of("day", around(0.0, 0.2)));
        assert_eq!(
            dark[0].summary,
            "Darker than the examples: 10% on average, against 70%."
        );
        // An answer without examples is compared with nothing.
        assert_eq!(base.compare(&of("dusk", around(0.0, 0.2))), []);
    }

    #[test]
    fn only_being_less_sure_is_told() {
        let sure_of = |low: f64| -> Vec<(String, Vec<f64>)> {
            let all = around(low, 0.002).map(|c| ("cat".to_owned(), sure(c)));
            all.collect()
        };
        let few = sure_of(0.7).into_iter().take(ENOUGH - 1);
        assert_eq!(first(few.collect()), None);
        let base = first(sure_of(0.7)).unwrap();
        assert_eq!(base.compare(&sure_of(0.7)), []);
        assert_eq!(base.compare(&sure_of(0.8)), [], "surer is no bad sign");
        assert_eq!(
            base.compare(&sure_of(0.5))[0].summary,
            "It is less sure of its answers than it was at first: 60% on average, against 80%."
        );
    }

    #[test]
    fn they_are_kept_as_they_are() {
        let told = Told {
            of: SOUND.into(),
            names: vec!["loudness".into(), "pitch".into()],
            each: vec![
                ("owl".into(), vec![-20.5, 400.0]),
                (String::new(), vec![-30.0, 90.0]),
                ("frog".into(), vec![-9.0, 1200.0]),
            ],
        };
        // Beside columns of a table, which are no such thing.
        let kept = serde_json::json!([{"name": "age", "kind": "number"}, told.json()]);
        assert_eq!(Told::all_from(&kept), std::slice::from_ref(&told));
        let asked = serde_json::json!({"pitch": 90, "loudness": -3.5, "new": 1});
        assert_eq!(told.of_answer(&asked), Some(vec![-3.5, 90.0]));
        assert_eq!(told.of_answer(&serde_json::json!({"pitch": 90})), None);
    }

    fn png(light: u8) -> Vec<u8> {
        let mut out = std::io::Cursor::new(Vec::new());
        image::RgbImage::from_pixel(8, 8, image::Rgb([light; 3]))
            .write_to(&mut out, image::ImageFormat::Png)
            .unwrap();
        out.into_inner()
    }

    #[test]
    fn examples_come_from_folders_or_the_table_beside_them() {
        let kind = mimir_arch::lookup("photo-cnn").unwrap();
        let mut zip = crate::templates::zip::Writer::new();
        let mut table = String::from("size,photo,kind\n");
        for i in 0..40_u8 {
            let b = png(if i % 2 == 0 { 0 } else { 255 });
            zip.add(&format!("photos/{i}.png"), 0, &b, &b);
            table += &format!("{i}, {i}.png ,{}\n", ["black", "white"][usize::from(i % 2)]);
        }
        zip.add("data.csv", 0, table.as_bytes(), table.as_bytes());
        let zip = zip.finish();
        let labels = ["black".to_owned(), "white".to_owned()];
        let beside = Beside {
            answer: "kind".into(),
            photo: "photo".into(),
        };
        let told = examples(kind, Shown::Upright, &zip, &labels, Some(&beside))
            .unwrap()
            .unwrap();
        assert_eq!((told.of.as_str(), told.each.len()), (PHOTO, 40));
        for (answer, numbers) in &told.each {
            assert_eq!(numbers[0], if answer == "black" { 0.0 } else { 100.0 });
        }
        // Without it their folder would be the answer, which is none here.
        let told = examples(kind, Shown::Upright, &zip, &labels, None)
            .unwrap()
            .unwrap();
        assert!(told.each.iter().all(|(answer, _)| answer.is_empty()));

        let mut bad = crate::templates::zip::Writer::new();
        bad.add("black/1.jpg", 0, b"no photo", b"no photo");
        assert_eq!(
            examples(kind, Shown::Upright, &bad.finish(), &labels, None),
            Ok(None)
        );
        assert!(examples(kind, Shown::Upright, b"no zip", &labels, None).is_err());
        let table = mimir_arch::lookup("table-forest").unwrap();
        assert_eq!(
            examples(table, Shown::Upright, b"no zip", &labels, None),
            Ok(None)
        );
        assert_eq!(kept(table, &[1.0]), []);
    }

    /// Else every model from before photos were shrunk another way would warn
    /// that the photos it is asked about had changed.
    #[test]
    fn examples_are_looked_at_as_the_model_is_shown_photos() {
        let kind = mimir_arch::lookup("photo-cnn").unwrap();
        let fine = image::RgbImage::from_fn(400, 400, |x, y| {
            image::Rgb(
                [if (x * x + y * y) / 900 % 2 == 0 {
                    0
                } else {
                    255
                }; 3],
            )
        });
        let mut photo = std::io::Cursor::new(Vec::new());
        fine.write_to(&mut photo, image::ImageFormat::Png).unwrap();
        let photo = photo.into_inner();
        let mut zip = crate::templates::zip::Writer::new();
        for i in 0..FEW {
            zip.add(&format!("rings/{i}.png"), 0, &photo, &photo);
        }
        let zip = zip.finish();
        let mut seen = Vec::new();
        for shown in [Shown::AsSaved, Shown::Upright] {
            let asked = floats(&shown.photo(&photo, kind.photo_size()).unwrap());
            let asked: Vec<f64> = kept(kind, &asked).into_iter().map(|(_, n)| n).collect();
            let told = examples(kind, shown, &zip, &["rings".to_owned()], None);
            let told = told.unwrap().unwrap();
            assert!(told.each.iter().all(|(_, numbers)| *numbers == asked));
            seen.push(asked);
        }
        assert_ne!(seen[0], seen[1]);
    }
}
