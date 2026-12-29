// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! Uploads turned into Mimir Model files, byte for byte as the Go server
//! turns them, and refused in its words.
#![allow(clippy::unwrap_used)]

mod common;

use std::fs;
use std::io::{self, Write};
use std::sync::atomic::{AtomicU32, Ordering};

use base64::Engine;
use common::{answers, close, converted, map, path, test_file};
use flate2::write::DeflateEncoder;
use flate2::{Compression, Crc};
use mimir_runtime::convert::{self, detect, file, file_within, to_mim, Format};
use mimir_runtime::{
    encoder_kind, is_language_model, media_kind, Cancel, Error, LanguageModel, ModelFile, Sampling,
};
use serde::Deserialize;

fn base64(s: &str) -> Vec<u8> {
    base64::prelude::BASE64_STANDARD.decode(s).unwrap()
}

#[derive(Deserialize)]
struct Case {
    file: String,
    bytes: Option<String>,
    format: String,
    error: String,
    #[serde(default)]
    size: usize,
    #[serde(default)]
    sha256: String,
    #[serde(default)]
    language: bool,
    #[serde(default)]
    encoder: String,
    #[serde(default)]
    media: String,
}

/// What this server says of a file whose bytes are broken where the Go
/// server says `go`: the two importers find such damage in their own words.
fn ours(go: &str) -> String {
    [
        ("protobuf: bad length in field 2", "protobuf: a bad varint"),
        (
            "unsupported version 2021161080",
            "version 2021161080 is not supported",
        ),
    ]
    .iter()
    .fold(go.to_owned(), |s, (go, ours)| s.replace(go, ours))
}

#[test]
fn files_become() {
    for c in answers::<Vec<Case>>("convert.json") {
        let b = match c.file.as_str() {
            "" => base64(c.bytes.as_deref().unwrap_or("")),
            name => test_file(name),
        };
        let name = detect(&b).map_or("", Format::name);
        assert_eq!(name, c.format, "{}", c.file);
        match to_mim(&b) {
            Err(e) => {
                assert!(matches!(e, Error::Unsupported(_)));
                assert_eq!(e.to_string(), ours(&c.error), "{}", c.file);
            }
            Ok((made, _)) => {
                assert_eq!(c.error, "", "{}", c.file);
                let made = made.unwrap_or(b);
                let sum = mim::Sha256::digest(&made);
                let sum: String = sum.iter().map(|b| format!("{b:02x}")).collect();
                assert_eq!((made.len(), sum), (c.size, c.sha256), "{}", c.file);
                assert_eq!(is_language_model(&made), c.language);
                assert_eq!(encoder_kind(&made), c.encoder);
                assert_eq!(media_kind(&made), c.media);
            }
        }
    }
}

#[derive(Deserialize)]
struct Cnn {
    #[serde(alias = "Runs")]
    runs: Vec<Run>,
}

#[derive(Deserialize)]
struct Run {
    inputs: Tensors,
    outputs: Tensors,
}

#[derive(Deserialize)]
struct Tensors {
    x: Option<Numbers>,
    probs: Option<Numbers>,
}

#[derive(Deserialize)]
struct Numbers {
    shape: Vec<usize>,
    data: String,
}

impl Numbers {
    fn floats(&self) -> Vec<f32> {
        let b = base64(&self.data);
        let (words, _) = b.as_chunks();
        words.iter().map(|w| f32::from_le_bytes(*w)).collect()
    }
}

/// A small network answers what onnxruntime answered for the same input.
#[test]
fn an_onnx_model_answers_as_it_did() {
    let b = converted("tiny-cnn.onnx");
    assert_eq!(to_mim(&b).unwrap(), (None, Format::Mim));
    let model = ModelFile::open(map(&b)).unwrap();
    assert_eq!(model.spec().input_shape, [3, 16, 16]);
    let want: Cnn = serde_json::from_slice(&test_file("tiny-cnn.json")).unwrap();
    assert!(want
        .runs
        .iter()
        .any(|r| r.inputs.x.as_ref().unwrap().shape[0] > 1));
    for run in want.runs {
        let x = run.inputs.x.unwrap();
        let got = model.run(&x.floats(), x.shape[0]).unwrap();
        close("a batch", &got, &run.outputs.probs.unwrap().floats(), 1e-4);
    }
}

/// A file on disk gives the same bytes as one in memory, and one that is a
/// Mimir Model file already is only checked.
#[test]
fn a_file_is_converted_from_disk() {
    let dir = std::env::temp_dir().join(format!("mimir-convert-{}", std::process::id()));
    fs::create_dir_all(&dir).unwrap();
    for name in ["tiny-cnn.onnx", "tiny-llama.gguf", "tiny-whisper.zip"] {
        let want = converted(name);
        let mut got = Vec::new();
        assert_ne!(file(&path(name), &mut got).unwrap(), Format::Mim);
        assert_eq!(got, want, "{name}");
        let mim = dir.join("model.mim");
        fs::write(&mim, &want).unwrap();
        let mut none = Vec::new();
        assert_eq!(file(&mim, &mut none), Ok(Format::Mim));
        assert!(none.is_empty());
    }
    let missing = file(&dir.join("missing"), io::sink()).unwrap_err();
    assert!(matches!(missing, Error::Other(_)), "{missing}");
    fs::remove_dir_all(&dir).unwrap();

    /// A disk that is full.
    struct Full;
    impl Write for Full {
        fn write(&mut self, _: &[u8]) -> io::Result<usize> {
            Err(io::Error::other("no space left on device"))
        }
        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }
    let full = file(&path("tiny-llama.gguf"), Full).unwrap_err();
    let text = "convert: write gguf as .mim: no space left on device";
    assert_eq!(full.to_string(), text);
}

#[test]
fn a_damaged_file_is_refused() {
    let mut b = converted("tiny-cnn.onnx");
    let at = b.len() - 100;
    b[at] ^= 0x40; // one bit of a weight
    let e = to_mim(&b).unwrap_err();
    assert!(
        matches!(&e, Error::Unsupported(m) if m.contains("the file is damaged: its ")
        && m.ends_with(" doesn't match the checksum written with it; upload it again")),
        "{e}"
    );
}

/// A ZIP of files, packed or stored.
fn zip(files: &[(&str, &[u8])], pack: bool) -> Vec<u8> {
    let (mut out, mut list) = (Vec::new(), Vec::new());
    for (name, body) in files {
        let at = out.len() as u32;
        let mut data = body.to_vec();
        if pack {
            let mut e = DeflateEncoder::new(Vec::new(), Compression::fast());
            e.write_all(body).unwrap();
            data = e.finish().unwrap();
        }
        let mut crc = Crc::new();
        crc.update(body);
        let mut head = Vec::new();
        for n in [20u16, 0, if pack { 8 } else { 0 }, 0, 0] {
            head.extend(n.to_le_bytes());
        }
        for n in [crc.sum(), data.len() as u32, body.len() as u32] {
            head.extend(n.to_le_bytes());
        }
        head.extend((name.len() as u16).to_le_bytes());
        head.extend(0u16.to_le_bytes());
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

#[test]
fn a_zip_that_is_no_model_folder_is_refused() {
    let weights = b"\x08\0\0\0\0\0\0\0{}      ";
    for pack in [false, true] {
        for (files, want) in [
            (vec![("model.safetensors", &b"x"[..])], "the ZIP has no config.json; ZIP the whole Hugging Face model folder"),
            (vec![("config.json", b"{}"), ("tokenizer.json", b"{}")], "the folder has no .safetensors weights; download the model's safetensors files with it"),
            (vec![("a/config.json", b"{}"), ("model.safetensors", weights)], "the folder has no .safetensors weights; download the model's safetensors files with it"),
            (vec![("m/model.safetensors", weights), ("m/config.json", br#"{"model_type":"gpt2","architectures":["GPT2LMHeadModel"]}"#)], "model [GPT2LMHeadModel] of type gpt2: only Whisper, CLIP, the Llama, Mistral, Qwen 2 and 3, Gemma 2 and 3 and Phi 3 language models and BERT, XLM-RoBERTa and Nomic BERT encoders are known"),
            (vec![("m/model.safetensors", weights), ("m/config.json", b"{}")], "model <nil> of type <nil>: only Whisper"),
            (vec![("model.safetensors", weights), ("config.json", br#"{"model_type":"clip"}"#)], "convert: unsupported model: no tokenizer.json"),
        ] {
            let e = to_mim(&zip(&files, pack)).unwrap_err();
            assert!(matches!(e, Error::Unsupported(_)), "{e}");
            assert!(e.to_string().contains(want), "{e}");
        }
        // Damage shows wherever it is.
        let files = [
            ("config.json", &b"{\"model_type\":\"whisper\"}"[..]),
            ("model.safetensors", weights),
        ];
        let good = zip(&files, pack);
        for at in 0..good.len() {
            let mut b = good.clone();
            b[at] ^= 0x11;
            assert!(to_mim(&b).is_err());
            assert!(to_mim(&good[..at]).is_err());
        }
    }
    let many: Vec<_> = (0..5000).map(|_| ("x", &b""[..])).collect();
    let e = to_mim(&zip(&many, false)).unwrap_err();
    assert_eq!(
        e.reason(),
        "the ZIP holds 5000 files; a model folder has a few"
    );
}

const MB: usize = 1 << 20;

/// What a ZIP on disk becomes with `room` bytes of memory to spare, or why
/// it is refused.
fn within(room: usize, b: &[u8]) -> Result<Vec<u8>, String> {
    static NEXT: AtomicU32 = AtomicU32::new(0);
    let n = NEXT.fetch_add(1, Ordering::Relaxed);
    let name = format!("mimir-within-{}-{n}.zip", std::process::id());
    let path = std::env::temp_dir().join(name);
    fs::write(&path, b).unwrap();
    let mut out = Vec::new();
    let done = file_within(&path, room as u64, &mut out);
    fs::remove_file(&path).unwrap();
    done.map(|_| out).map_err(|e| {
        assert!(matches!(e, Error::Unsupported(_)), "{e}");
        e.reason()
    })
}

/// A ZIP of a model folder with these files.
fn folder(config: &str, tokenizer: &str, weights: &[u8], pack: bool) -> Vec<u8> {
    let files = [
        ("config.json", config.as_bytes()),
        ("tokenizer.json", tokenizer.as_bytes()),
        ("model.safetensors", weights),
    ];
    zip(&files, pack)
}

/// A safetensors file with this header and as many zeros after it.
fn weights(header: &str, zeros: usize) -> Vec<u8> {
    let mut out = (header.len() as u64).to_le_bytes().to_vec();
    out.extend(header.as_bytes());
    out.resize(out.len() + zeros, 0);
    out
}

/// One of a single weight of that many zeros.
fn weight(name: &str, zeros: usize) -> Vec<u8> {
    let n = zeros / 4;
    let about = format!(r#"{{"dtype":"F32","shape":[{n}],"data_offsets":[0,{zeros}]}}"#);
    weights(&format!(r#"{{"{name}":{about}}}"#), zeros)
}

/// What is wrong with the folders below when there is memory to read them.
const BERT: &str = r#"{"model_type":"bert"}"#;
const NO_BERT: &str = "bert: hidden_size is missing";

/// A small ZIP can unpack to a thousand times its size, which is refused
/// before it does where there is no memory for it.
#[test]
fn a_zip_is_unpacked_only_where_there_is_memory_for_it() {
    let clip = test_file("tiny-clip.zip");
    assert_eq!(within(2 * MB, &clip).unwrap(), converted("tiny-clip.zip"));

    let zeros = weight("w", 8 * MB - 100);
    let packed = folder(BERT, "{}", &zeros, true);
    assert!(packed.len() < 100_000);
    assert_eq!(
        within(7 * MB, &packed).unwrap_err(),
        "unpacking its weights takes 8 MB of memory, more than this server has to spare; ZIP the \
         folder without compressing it and upload that"
    );
    assert_eq!(within(9 * MB, &packed).unwrap_err(), NO_BERT);
    let stored = folder(BERT, "{}", &zeros, false);
    assert_eq!(within(MB, &stored).unwrap_err(), NO_BERT);
}

/// Settings and names become many times their size, packed or not, and a
/// single high id becomes a vocabulary of all below it.
#[test]
fn settings_are_read_only_where_there_is_memory_for_them() {
    let one = weight("w", 4);
    let maps = format!(r#"{{"x":[{}0]}}"#, r#"{"":0},"#.repeat(10_000));
    let names: Vec<_> = (0..4000)
        .map(|n| format!(r#""{n}":{{"dtype":"F32","shape":[0],"data_offsets":[0,0]}}"#))
        .collect();
    let names = weights(&format!("{{{}}}", names.join(",")), 0);
    let norm = weight("model.norm.weight", 3 * MB);
    let sized = r#"{"model_type":"bert","vocab_size":16000000}"#;
    for (config, tokenizer, weights, takes) in [
        (BERT, &*maps, &one, "tokenizer.json takes 10 MB"),
        (
            BERT,
            r#"{"a":16000000}"#,
            &one,
            "its vocabulary takes 3357 MB",
        ),
        (sized, "{}", &one, "its vocabulary takes 3357 MB"),
        (BERT, "{}", &names, "model.safetensors takes 10 MB"),
        (BERT, "{}", &norm, "model.safetensors takes 6 MB"),
    ] {
        for pack in [false, true] {
            let zip = folder(config, tokenizer, weights, pack);
            let why = within(4 * MB, &zip).unwrap_err();
            let end = " of memory to read, more than this server has to spare; try again when it \
                       is less busy";
            assert_eq!(why.strip_suffix(end), Some(takes), "{why}");
            assert_eq!(within(4000 * MB, &zip).unwrap_err(), NO_BERT);
        }
    }
    // A number in a text is no id.
    let texts = folder(BERT, r#"{"16000000":1,"\"16000000":2}"#, &one, true);
    assert_eq!(within(4 * MB, &texts).unwrap_err(), NO_BERT);
}

/// The size a ZIP gives is what is counted, so a file that has more in it,
/// or less, is damaged.
#[test]
fn a_zip_unpacks_to_the_size_it_says() {
    let good = folder(BERT, "{}", &weight("w", 8 * MB), true);
    let list = good.windows(4).rposition(|b| b == b"PK\x01\x02").unwrap();
    for (size, room) in [(100, MB), (8 * MB, 16 * MB), (3000 * MB, 4000 * MB)] {
        let mut b = good.clone();
        b[list + 24..list + 28].copy_from_slice(&(size as u32).to_le_bytes());
        let why = within(room, &b).unwrap_err();
        assert_eq!(why, "model.safetensors is damaged in the ZIP", "{size}");
    }
}

/// Whatever is broken in a file, converting it fails or gives a file; it
/// never panics.
#[test]
fn broken_files_are_refused_without_a_panic() {
    let mut seed = 7u32;
    let mut next = |n: usize| {
        seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
        (seed >> 8) as usize % n
    };
    for name in ["tiny-cnn.onnx", "tiny.gguf", "tiny-clip.zip"] {
        let good = test_file(name);
        for _ in 0..150 {
            let mut b = good.clone();
            for _ in 0..=next(4) {
                // Most of what matters is near the front or the end.
                let at = next(b.len().min(2000));
                let at = if next(2) == 0 { at } else { b.len() - 1 - at };
                b[at] = next(256) as u8;
            }
            if let Err(e) = to_mim(&b) {
                assert!(matches!(e, Error::Unsupported(_)), "{name}: {e}");
            }
        }
    }
    assert_eq!(mimir_runtime::panics(), 0);
}

/// A model taught from scratch has weights and metadata alone; it gets the
/// graph a converted one has.
#[test]
fn a_language_model_gets_its_graph() {
    let whole = converted("tiny-llama.gguf");
    let f = mim::File::parse(&whole).unwrap();
    let md = f.metadata().unwrap().to_owned().encode().unwrap();
    let mut w = mim::Writer::new();
    // What building the graph adds is told by its name.
    for t in f.tensors().filter(|t| !t.name.starts_with("mim.")) {
        w.add_tensor(t.name, t.dtype, t.shape.dims(), f.tensor_data(&t))
            .unwrap();
    }
    w.add_section(mim::SectionKind::METADATA, false, &md)
        .unwrap();
    let bare = w.to_vec().unwrap();
    assert!(!is_language_model(&bare));
    let made = convert::language(&bare).unwrap();
    assert!(is_language_model(&made));
    let write = |b: &[u8]| {
        let s = Sampling {
            max_tokens: 8,
            ..Sampling::default()
        };
        let lm = LanguageModel::open(map(b)).unwrap();
        lm.generate(&Cancel::new(), "The cat", s).unwrap()
    };
    assert_eq!(write(&made), write(&whole));
    let cnn = convert::language(&converted("tiny-cnn.onnx")).unwrap_err();
    assert_eq!(
        cnn.reason(),
        "a language model of the \"\" architecture can't be built"
    );
}
