// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! ZIPs of photos and sounds to learn from, as many as are asked for.

use std::fmt::Write as _;
use std::io::Write as _;

use flate2::write::DeflateEncoder;
use flate2::{Compression, Crc};
use image::codecs::png::PngEncoder;
use image::{ExtendedColorType, ImageEncoder, RgbImage};
use mimir_data::gorand::{Pcg, Rand};
use mimir_training::{DatasetKind, Settings, Source};
use serde::{Deserialize, Serialize};

/// How many photos or sounds there are, and how large they are.
#[derive(Clone, Copy, Debug, Default, Serialize, Deserialize)]
pub struct Many {
    pub files: usize,
    /// How many dots a side a photo is.
    pub side: usize,
    /// Above 0, how many of these a piece of it is that is looked at closely.
    #[serde(default)]
    pub piece: usize,
    /// How many of them a step learns from; 0 for as many as usual.
    #[serde(default)]
    pub batch: usize,
}

impl Many {
    pub fn new(files: usize, side: usize) -> Many {
        Many {
            files,
            side,
            ..Many::default()
        }
    }
}

/// What a photo or sound kind learns from, and the settings of a run on it.
pub fn example(name: &str, of: Many) -> (Source, Settings) {
    let kind = match name {
        "sound" => DatasetKind::Sounds,
        "photo-table" => DatasetKind::PhotoTable,
        _ => DatasetKind::Photos,
    };
    let usual = Settings::defaults_for(kind);
    let s = Settings {
        epochs: 1,
        batch_size: if of.batch > 0 {
            of.batch
        } else {
            usual.batch_size
        },
        look_closely: of.piece,
        ..usual
    };
    let mut r = Rand::new(Pcg::new(3, 5));
    let mut files = Vec::with_capacity(of.files + 1);
    let mut csv = String::from("photo,size,colour,answer\n");
    for i in 0..of.files {
        let second = i % 2;
        let (folder, end) = match kind {
            DatasetKind::Sounds => (["hum", "buzz"][second], "wav"),
            _ => (["good", "bad"][second], "png"),
        };
        let name = format!("{folder}/{i}.{end}");
        if kind == DatasetKind::PhotoTable {
            let colour = ["red", "green", "blue"][r.int_n(3)];
            writeln!(csv, "{name},{},{colour},a{second}", r.int_n(90)).unwrap();
        }
        let file = match kind {
            DatasetKind::Sounds => sound(&mut r, 100 + 200 * second),
            _ => photo(&mut r, of.side, second == 1),
        };
        files.push((name, file));
    }
    if kind == DatasetKind::PhotoTable {
        files.push(("data.csv".to_owned(), csv.into_bytes()));
    }
    let src = Source {
        kind,
        file: zip(&files).into(),
        target: match kind {
            DatasetKind::PhotoTable => "answer".into(),
            _ => String::new(),
        },
        ..Source::default()
    };
    (src, s)
}

/// A grey photo with a bright or a dark square somewhere on it.
pub fn photo(r: &mut Rand, side: usize, dark: bool) -> Vec<u8> {
    let n = side as u32;
    let square = (side / 4).max(2) as u32;
    let mut at = || r.int_n(side - square as usize) as u32;
    let (x, y) = (at(), at());
    let (shade, mark) = (110 + (x % 30) as u8, if dark { 20 } else { 235 });
    let img = RgbImage::from_fn(n, n, |i, j| {
        let inside = (x..x + square).contains(&i) && (y..y + square).contains(&j);
        image::Rgb([if inside { mark } else { shade + (i % 8) as u8 }; 3])
    });
    let mut b = Vec::new();
    PngEncoder::new(&mut b)
        .write_image(&img, n, n, ExtendedColorType::Rgb8)
        .unwrap();
    b
}

/// A second of a square wave that turns every so many samples.
fn sound(r: &mut Rand, turns: usize) -> Vec<u8> {
    let loud = 4000 + r.int_n(8000) as i16;
    let samples = (0..16_000).map(|i| if i / turns % 2 == 0 { loud } else { -loud });
    let data: Vec<u8> = samples.flat_map(i16::to_le_bytes).collect();
    let mut b = b"RIFF".to_vec();
    b.extend((36 + data.len() as u32).to_le_bytes());
    b.extend(b"WAVEfmt \x10\0\0\0\x01\0\x01\0");
    b.extend(16_000u32.to_le_bytes());
    b.extend(32_000u32.to_le_bytes());
    b.extend(b"\x02\0\x10\0data");
    b.extend((data.len() as u32).to_le_bytes());
    b.extend(data);
    b
}

/// A ZIP of these files.
pub fn zip(files: &[(String, Vec<u8>)]) -> Vec<u8> {
    let (mut out, mut list) = (Vec::new(), Vec::new());
    for (name, body) in files {
        let at = out.len() as u32;
        let mut e = DeflateEncoder::new(Vec::new(), Compression::fast());
        e.write_all(body).unwrap();
        let data = e.finish().unwrap();
        let mut crc = Crc::new();
        crc.update(body);
        let mut head = Vec::new();
        for n in [20u16, 0, 8, 0, 0x21] {
            head.extend(n.to_le_bytes());
        }
        for n in [crc.sum(), data.len() as u32, body.len() as u32] {
            head.extend(n.to_le_bytes());
        }
        head.extend((name.len() as u16).to_le_bytes());
        head.extend([0; 2]);
        out.extend(b"PK\x03\x04");
        out.extend(&head);
        out.extend(name.as_bytes());
        out.extend(&data);
        list.extend(b"PK\x01\x02\x14\x00");
        list.extend(&head);
        list.extend([0; 10]);
        list.extend(at.to_le_bytes());
        list.extend(name.as_bytes());
    }
    let (at, n) = (out.len() as u32, (files.len() as u16).to_le_bytes());
    out.extend(&list);
    out.extend(b"PK\x05\x06\0\0\0\0");
    out.extend(n);
    out.extend(n);
    out.extend((list.len() as u32).to_le_bytes());
    out.extend(at.to_le_bytes());
    out.extend([0, 0]);
    out
}
