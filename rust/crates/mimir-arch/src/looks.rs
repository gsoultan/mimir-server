// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! How a photo looks, or a sound sounds, in a few numbers: how light it is,
//! how sharp, how loud. They tell when what a model is asked about has stopped
//! looking like what it learned from, without keeping anyone's photos.
//!
//! They are taken of what the model is given, a small square of a photo or a
//! second of a sound, so what it can't see doesn't count.

use crate::media::SOUND_RATE;
use crate::registry::{input, Architecture};

/// What is told of a photo. `light` goes from 0 for black to 100 for white;
/// `contrast` is how far its dots are from that, and `colour` how far from
/// grey. `warmth` is how much more red than blue there is, below 0 for more
/// blue. `sharpness` is how much two dots next to each other differ, out of
/// how much all do.
pub const PHOTO: [&str; 5] = ["light", "contrast", "colour", "warmth", "sharpness"];

/// What is told of a sound: its `loudness` in decibels, 0 for the loudest
/// there is, its `pitch` in hertz, and how much of it is `silence`, in
/// hundredths.
pub const SOUND: [&str; 3] = ["loudness", "pitch", "silence"];

/// The loudness of no sound at all.
const SILENT: f64 = -96.0;

/// A sound is listened to in parts of 20 milliseconds. One that is 20 decibels
/// under the loudest is silence.
const PARTS: usize = SOUND_RATE as usize / 50;
const HUSHED: f64 = 0.1;

/// What is told of the questions of a kind of model, if anything.
pub fn told(a: &Architecture) -> &'static [&'static str] {
    match a.input.as_str() {
        input::IMAGE | input::PHOTO_TABLE if !a.fixed() => &PHOTO,
        input::SOUND => &SOUND,
        _ => &[],
    }
}

/// How what a model of this kind is given looks or sounds, in the order of
/// [`told`]. Empty for other kinds.
pub fn of(a: &Architecture, given: &[f32]) -> Vec<f64> {
    let told = told(a);
    if told == PHOTO {
        let dots = a.photo_size() * a.photo_size();
        return photo(given, a.photo_size(), dots).map_or_else(Vec::new, Vec::from);
    }
    if told == SOUND {
        return Vec::from(sound(given));
    }
    Vec::new()
}

/// Of a photo as planes of red, green and blue, each from 0 to 1.
fn photo(given: &[f32], side: usize, dots: usize) -> Option<[f64; 5]> {
    let (r, rest) = given.split_at_checked(dots)?;
    let (g, rest) = rest.split_at_checked(dots)?;
    let b = rest.get(..dots)?;
    if dots == 0 {
        return None;
    }
    let (mut light, mut square, mut colour, mut warmth) = (0.0, 0.0, 0.0, 0.0);
    let mut grey = Vec::with_capacity(dots);
    for ((&r, &g), &b) in r.iter().zip(g).zip(b) {
        // How light each colour looks to people.
        let l = 0.299 * r + 0.587 * g + 0.114 * b;
        grey.push(l);
        let l = f64::from(l);
        light += l;
        square += l * l;
        colour += f64::from(r.max(g).max(b) - r.min(g).min(b));
        warmth += f64::from(r - b);
    }
    let n = dots as f64;
    let light = light / n;
    let contrast = (square / n - light * light).max(0.0).sqrt();
    let across = grey
        .chunks_exact(side)
        .flat_map(|row| row.iter().zip(row.iter().skip(1)));
    let down = grey.iter().zip(grey.iter().skip(side));
    let steps: f64 = across
        .chain(down)
        .map(|(a, b)| f64::from(a - b).powi(2))
        .sum();
    let steps = (steps / (2 * side * side.saturating_sub(1)).max(1) as f64).sqrt();
    Some([
        tenth(100.0 * light),
        tenth(100.0 * contrast),
        tenth(100.0 * colour / n),
        tenth(100.0 * warmth / n),
        // One with next to nothing on it has no sharpness to speak of.
        tenth(100.0 * steps / contrast.max(0.02)),
    ])
}

/// Of a sound as samples from -1 to 1.
fn sound(given: &[f32]) -> [f64; 3] {
    let n = given.len().max(1) as f64;
    let middle = given.iter().map(|&v| f64::from(v)).sum::<f64>() / n;
    let level = |part: &[f32]| {
        let sum: f64 = part.iter().map(|&v| (f64::from(v) - middle).powi(2)).sum();
        (sum / part.len().max(1) as f64).sqrt()
    };
    let loud = level(given);
    let parts: Vec<f64> = given.chunks(PARTS).map(level).collect();
    let most = parts.iter().copied().fold(0.0, f64::max);
    if most <= 0.0 {
        return [SILENT, 0.0, 100.0];
    }
    let hushed = parts.iter().filter(|p| **p < HUSHED * most).count();
    // A tone goes through the middle twice each time it swings.
    let over = |v: &f32| f64::from(*v) > middle;
    let swings = given
        .iter()
        .zip(given.iter().skip(1))
        .filter(|(a, b)| over(a) != over(b))
        .count();
    let pitch = swings as f64 / 2.0 / (n / f64::from(SOUND_RATE));
    [
        tenth((20.0 * loud.log10()).max(SILENT)),
        pitch.round(),
        tenth(100.0 * hushed as f64 / parts.len() as f64),
    ]
}

fn tenth(v: f64) -> f64 {
    (v * 10.0).round() / 10.0
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;
    use crate::lookup;

    /// A photo whose dots are `dot` of their place.
    fn dots(a: &Architecture, dot: impl Fn(usize, usize) -> [f32; 3]) -> Vec<f32> {
        let side = a.photo_size();
        let of = |c: usize| {
            let dot = &dot;
            (0..side).flat_map(move |y| (0..side).map(move |x| dot(x, y)[c]))
        };
        of(0).chain(of(1)).chain(of(2)).collect()
    }

    #[test]
    fn a_photo_is_told_in_five_numbers() {
        let a = lookup("photo-cnn").unwrap();
        assert_eq!(told(a), PHOTO);
        assert_eq!(of(a, &dots(a, |_, _| [0.5; 3])), [50.0, 0.0, 0.0, 0.0, 0.0]);
        // Warm and dark, without a thing on it.
        let warm = of(a, &dots(a, |_, _| [0.4, 0.2, 0.1]));
        assert_eq!(warm, [24.8, 0.0, 30.0, 30.0, 0.0]);
        // The same stripes, sharp and smeared out.
        let stripe = |x: usize| if x / 8 % 2 == 0 { 0.2 } else { 0.8 };
        let sharp = of(a, &dots(a, |x, _| [stripe(x); 3]));
        let smeared = |x: usize| (x.saturating_sub(4)..x + 4).map(stripe).sum::<f32>() / 8.0;
        let smeared = of(a, &dots(a, |x, _| [smeared(x); 3]));
        assert_eq!(sharp[..2], [50.0, 30.0]);
        assert!(sharp[4] > 1.5 * smeared[4], "{sharp:?} {smeared:?}");
        // Less than a photo is no photo.
        assert!(of(a, &[0.5; 30]).is_empty());
    }

    #[test]
    fn a_sound_is_told_in_three_numbers() {
        let a = crate::registry::all()
            .iter()
            .find(|a| a.input == input::SOUND)
            .unwrap();
        assert_eq!(told(a), SOUND);
        let second = SOUND_RATE as usize;
        let tone = |hertz: f32, level: f32, long: usize| -> Vec<f32> {
            let at = |i: usize| i as f32 / SOUND_RATE as f32;
            let of = |i| (std::f32::consts::TAU * hertz * at(i)).sin() * level;
            (0..second)
                .map(|i| if i < long { of(i) } else { 0.0 })
                .collect()
        };
        let [loud, pitch, silence] = sound(&tone(440.0, 1.0, second));
        assert_eq!((loud, silence), (-3.0, 0.0));
        assert!((435.0..=445.0).contains(&pitch), "{pitch}");
        let half = sound(&tone(440.0, 0.1, second / 2));
        assert!((-26.5..=-25.5).contains(&half[0]), "{half:?}");
        assert_eq!(half[2], 50.0);
        assert_eq!(of(a, &[0.0; 800]), [SILENT, 0.0, 100.0]);
        assert_eq!(sound(&[]), [SILENT, 0.0, 100.0]);
    }

    #[test]
    fn other_kinds_are_told_nothing() {
        let a = lookup("table-forest").unwrap();
        assert!(told(a).is_empty() && of(a, &[1.0, 2.0]).is_empty());
    }
}
