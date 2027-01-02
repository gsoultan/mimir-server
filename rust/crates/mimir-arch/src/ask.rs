// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! From a question's fields to the numbers a model reads, as its examples
//! were.

use std::collections::HashMap;

use mimir_data::schema::{encode_row, parse_number, Column, NUMBER};
use mimir_data::text::go_quote;

use crate::error::{Error, Result};
use crate::media::{Shown, MOST_SCENE_SIZE, SCENE_SIZE};
use crate::registry::{input, Architecture};

/// The numbers of the photo and sound of a question, already read, since
/// each kind reads its own.
#[derive(Clone, Copy, Debug, Default)]
pub struct Files<'a> {
    pub photo: &'a [u8],
    pub sound: &'a [u8],
    /// How the model is shown the photo: as its own file notes it
    /// ([`Tensors::shown`](crate::tensors::Tensors::shown)).
    pub shown: Shown,
    /// How many dots each way the whole of the photo has for a model that finds
    /// or outlines things, as its own shape says: fewer for one from before.
    pub side: Option<usize>,
}

impl Files<'_> {
    fn side(&self) -> usize {
        let side = self
            .side
            .filter(|side| (1..=MOST_SCENE_SIZE).contains(side));
        side.unwrap_or(SCENE_SIZE)
    }
}

fn bad<T>(m: impl Into<String>) -> Result<T> {
    Err(Error::Question(m.into()))
}

/// Turns fields, by column name, and a photo or a sound into the numbers a
/// model of kind a reads. cols are the model's columns; a model taught
/// before columns had kinds has only features, each a number.
pub fn encode(
    a: &Architecture,
    cols: &[Column],
    features: &[String],
    fields: &HashMap<String, String>,
    files: Files<'_>,
) -> Result<Vec<f32>> {
    match a.input.as_str() {
        input::SCENE => {
            if files.photo.is_empty() {
                return bad("This model finds things in a photo. Send one.");
            }
            let scene = files.shown.scene(files.photo, files.side());
            return scene
                .map(|pixels| crate::media::floats(&pixels))
                .or_else(|_| bad("That photo can't be read. Send a JPG, PNG or GIF."));
        }
        input::SOUND => {
            if files.sound.is_empty() {
                return bad("This model listens to a sound. Send one.");
            }
            return crate::media::sound(files.sound)
                .map(|s| crate::media::sound_floats(&s))
                .or_else(|_| bad("That sound can't be read. Send a WAV file."));
        }
        input::TENSOR => return bad("This model reads numbers; send them as input."),
        input::IMAGE if a.fixed() => return bad("This model reads numbers; send them as input."),
        _ => {}
    }
    let mut out = Vec::new();
    if a.input == input::IMAGE || a.input == input::PHOTO_TABLE {
        if files.photo.is_empty() {
            return bad("This model looks at a photo. Send one.");
        }
        out = match files.shown.photo(files.photo, a.photo_size()) {
            Ok(px) => crate::media::floats(&px),
            Err(_) => return bad("That photo can't be read. Send a JPG, PNG or GIF."),
        };
    }
    if a.input == input::IMAGE {
        return Ok(out);
    }
    let named: Vec<Column>;
    let cols = if cols.is_empty() {
        named = features
            .iter()
            .map(|f| Column {
                name: f.clone(),
                kind: NUMBER.into(),
                ..Column::default()
            })
            .collect();
        &named
    } else {
        cols
    };
    // The first by name, so the answer is the same every time.
    if let Some(name) = fields
        .keys()
        .filter(|n| !cols.iter().any(|c| c.name == **n))
        .min()
    {
        return bad(format!(
            "This model has no column called {}.",
            go_quote(name)
        ));
    }
    let of = |c: &Column| fields.get(&c.name).map_or("", String::as_str);
    for c in cols {
        let v = of(c).trim();
        if c.kind == NUMBER && !v.is_empty() {
            let p = c.plain(v);
            // Nothing left of it, as of N/A: nothing is known.
            if !p.is_empty() && parse_number(&p).is_none() {
                return bad(format!(
                    "{} needs a number; {} isn't one.",
                    c.name,
                    go_quote(v)
                ));
            }
        }
    }
    let cells: Vec<String> = cols.iter().map(|c| of(c).to_owned()).collect();
    encode_row(&mut out, cols, &cells, |_| {});
    Ok(out)
}
