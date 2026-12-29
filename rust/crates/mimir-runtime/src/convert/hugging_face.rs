// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! Reads a ZIP of a Hugging Face Transformers model folder.

use std::borrow::Cow;

use mim::import::{
    from_hugging_face, merge, parse_safetensors, HfFiles, Source, LLAMA_ARCHITECTURES,
};

use super::zip::{list, Entry, Fault};
use super::{build_language, refused, unsupported};
use crate::error::Result;

/// The most files a ZIP may hold; a model folder has a few.
const MAX_ENTRIES: u64 = 1 << 12;

/// The largest settings file. They are small JSON files.
const MAX_SIDE_FILE: u64 = 64 << 20;

/// The most bytes of weights unpacked from one ZIP. Weights stored without
/// compression are read in place and don't count.
pub const MAX_UNPACKED: u64 = 4 << 30;

/// The settings files beside the weights, in the order [`Side`] keeps them.
const SIDE_FILES: [&str; 6] = [
    "config.json",
    "generation_config.json",
    "preprocessor_config.json",
    "tokenizer.json",
    "tokenizer_config.json",
    "config_sentence_transformers.json",
];

/// Reads a ZIP of a model folder: its config.json, the side files beside it
/// and its safetensors weights, describes the model with them, and passes
/// it to then.
pub(super) fn open<T>(b: &[u8], then: impl FnOnce(&Source<'_>) -> Result<T>) -> Result<T> {
    let files = match list(b, MAX_ENTRIES) {
        None => return unsupported("the ZIP can't be read: zip: not a valid zip file"),
        Some(Err(n)) => {
            return unsupported(format_args!(
                "the ZIP holds {n} files; a model folder has a few"
            ))
        }
        Some(Ok(files)) => files,
    };
    // The folder is the shallowest one with a config.json.
    let configs = files.iter().filter(|f| f.base() == "config.json");
    let depth = |f: &&Entry| f.folder().split('/').filter(|d| !d.is_empty()).count();
    let Some(folder) = configs.min_by_key(depth).map(Entry::folder) else {
        return unsupported("the ZIP has no config.json; ZIP the whole Hugging Face model folder");
    };
    let inside = || files.iter().filter(|f| f.folder() == folder);
    let side = |f: Option<&Entry>| f.map(|f| settings(b, f)).transpose();
    let read = |name: &str| side(inside().find(|f| f.base() == name));
    // 1_Pooling/config.json of a sentence-transformers model.
    let pooling = side(files.iter().find(|f| {
        let up = f.folder().strip_suffix("1_Pooling");
        f.base() == "config.json"
            && up.is_some_and(|up| up.strip_suffix('/').unwrap_or(up) == folder && up != "/")
    }))?;
    let mut found: [Option<Cow<'_, [u8]>>; SIDE_FILES.len()] = Default::default();
    for (to, name) in found.iter_mut().zip(SIDE_FILES) {
        *to = read(name)?;
    }
    let mut weights: Vec<&Entry> = inside()
        .filter(|f| f.name.ends_with(".safetensors"))
        .collect();
    if weights.is_empty() {
        return unsupported(
            "the folder has no .safetensors weights; download the model's safetensors files \
             with it",
        );
    }
    weights.sort_by(|a, b| a.name.cmp(&b.name));
    let unpacked = unpack(b, &weights)?;

    let mut parts = Vec::with_capacity(weights.len());
    for (f, data) in weights.iter().zip(&unpacked) {
        match parse_safetensors(data) {
            Ok(s) => parts.push(s),
            Err(e) => return unsupported(format_args!("{}: {}", f.base(), e.detail())),
        }
    }
    let mut source = merge(parts).or_else(|e| refused(&e))?;
    let [config, generation_config, preprocessor, tokenizer, tokenizer_config, sentence_transformers] =
        &found;
    let described = from_hugging_face(
        &mut source,
        &HfFiles {
            config: config.as_deref(),
            tokenizer: tokenizer.as_deref(),
            tokenizer_config: tokenizer_config.as_deref(),
            generation_config: generation_config.as_deref(),
            preprocessor: preprocessor.as_deref(),
            sentence_transformers: sentence_transformers.as_deref(),
            pooling: pooling.as_deref(),
        },
    );
    let arch = described.or_else(|e| refused(&e))?;
    if LLAMA_ARCHITECTURES.contains(&arch) {
        // A language model gets the forward pass a GGUF one does.
        build_language(&mut source, arch)?;
    }
    then(&source)
}

/// The bytes of a settings file.
fn settings<'a>(zip: &'a [u8], f: &Entry) -> Result<Cow<'a, [u8]>> {
    let name = f.base();
    if f.size > MAX_SIDE_FILE {
        let size = f.size >> 20;
        return unsupported(format_args!(
            "{name} is {size} MB, too large for a settings file"
        ));
    }
    f.bytes(zip).or_else(|e| match e {
        Fault::Damaged => unsupported(format_args!("{name} can't be read: zip: checksum error")),
        Fault::Unknown(why) => unsupported(format_args!("{name} can't be read: {why}")),
    })
}

/// The bytes of the weights, unpacked where they are compressed.
fn unpack<'a>(zip: &'a [u8], weights: &[&Entry]) -> Result<Vec<Cow<'a, [u8]>>> {
    let packed = weights.iter().filter(|f| !f.stored());
    let size = packed.fold(0u64, |n, f| n.saturating_add(f.size));
    if size > MAX_UNPACKED {
        return unsupported(format_args!(
            "the ZIP holds {} GB of compressed weights; ZIP the folder without compressing it",
            size >> 30
        ));
    }
    let bytes = weights.iter().map(|f| {
        let name = f.base();
        f.bytes(zip).or_else(|e| match e {
            Fault::Damaged => unsupported(format_args!("{name} is damaged in the ZIP")),
            Fault::Unknown(why) => unsupported(format_args!("{name} can't be read: {why}")),
        })
    });
    bytes.collect()
}
