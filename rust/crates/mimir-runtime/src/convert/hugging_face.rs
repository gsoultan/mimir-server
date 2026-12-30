// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! Reads a ZIP of a Hugging Face Transformers model folder.

use std::borrow::Cow;

use mim::import::{
    from_hugging_face, merge, parse_safetensors, HfFiles, Source, SourceTensor, LLAMA_ARCHITECTURES,
};

use serde_json::Value;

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

/// The highest id of a token that the importer takes, and the most bytes it
/// makes of each up to the highest there is: it names those left out.
const MAX_ID: u64 = 1 << 24;
const PER_ID: u64 = 220;

/// The settings files beside the weights, in the order [`Side`] keeps them.
const SIDE_FILES: [&str; 6] = [
    "config.json",
    "generation_config.json",
    "preprocessor_config.json",
    "tokenizer.json",
    "tokenizer_config.json",
    "config_sentence_transformers.json",
];

/// How many bytes of memory reading a ZIP may still take. They are counted
/// before they are taken: what is packed may be a thousand times its size,
/// and the importer makes hundreds of bytes of one of a text.
struct Room(u64);

impl Room {
    /// Takes `n` bytes of it, or says that they aren't there.
    fn take(&mut self, n: u64) -> bool {
        let left = self.0.checked_sub(n);
        self.0 = left.unwrap_or(self.0);
        left.is_some()
    }

    /// Takes the `n` bytes that reading `what` needs.
    fn read(&mut self, what: &str, n: u64) -> Result<()> {
        if self.take(n) {
            return Ok(());
        }
        unsupported(format_args!(
            "{what} takes {} MB of memory to read, more than this server has to spare; try again \
             when it is less busy",
            megabytes(n)
        ))
    }
}

/// Bytes as whole megabytes, a part of one counting as one.
fn megabytes(n: u64) -> u64 {
    n.div_ceil(1 << 20)
}

/// The most bytes that the importer makes of a JSON text, by what stands in
/// it: a tree, then the lists and texts of the model it describes. Each is a
/// little more than long lists of nothing else were measured to take.
fn made_of(json: &[u8]) -> u64 {
    let each = json.iter().map(|b| match b {
        b'{' => 640,  // a map, whose first part has room for 11 entries
        b':' => 240,  // an entry, in parts that are half full
        b'[' => 144,  // a list, with room for 4 items
        b',' => 112,  // an item, and the merge of two tokens it may be
        b'\\' => 640, // any of these, as a list of ids can be a text itself
        _ => 4,       // a text, copied up to the file that is written
    });
    each.sum()
}

/// The highest whole number in a JSON text that can be the id of a token,
/// besides those in its strings.
fn highest_id(json: &[u8]) -> u64 {
    let mut highest = 0;
    let mut quoted = false;
    for part in json.split(|&b| b == b'"') {
        if quoted {
            // A quote after a backslash doesn't end the string, unless that
            // is one of two.
            let slashes = part.iter().rev().take_while(|&&b| b == b'\\').count();
            quoted = slashes % 2 == 1;
            continue;
        }
        let other = |b: &u8| !matches!(b, b'0'..=b'9' | b'.' | b'e' | b'E' | b'+' | b'-');
        let numbers = part.split(other).map(std::str::from_utf8);
        let ids = numbers.filter_map(|n| n.ok()?.parse().ok().filter(|n| *n <= MAX_ID));
        highest = ids.fold(highest, u64::max);
        quoted = true;
    }
    highest
}

/// The most bytes that the importer writes anew of a weight, whatever model
/// it is of: it turns those of queries and keys around, and widens those of
/// norms.
fn rewritten(t: &SourceTensor<'_>) -> u64 {
    let times = match t.name.as_str() {
        n if n.ends_with("q_proj.weight") || n.ends_with("k_proj.weight") => 1,
        n if n.ends_with("norm.weight") => 2,
        _ => 0,
    };
    times * t.data.len() as u64
}

/// Reads a ZIP of a model folder: its config.json, the side files beside it
/// and its safetensors weights, describes the model with them, and passes
/// it to then. That takes at most `room` bytes of memory besides the ZIP.
/// The `held` bytes that the ZIP itself takes count too where its weights
/// are packed.
pub(super) fn open<T>(
    b: &[u8],
    room: u64,
    held: u64,
    then: impl FnOnce(&Source<'_>) -> Result<T>,
) -> Result<T> {
    let mut room = Room(room);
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
    let mut side = |f: Option<&Entry>| f.map(|f| settings(b, f, &mut room)).transpose();
    // 1_Pooling/config.json of a sentence-transformers model.
    let pooling = side(files.iter().find(|f| {
        let up = f.folder().strip_suffix("1_Pooling");
        f.base() == "config.json"
            && up.is_some_and(|up| up.strip_suffix('/').unwrap_or(up) == folder && up != "/")
    }))?;
    let mut found: [Option<Cow<'_, [u8]>>; SIDE_FILES.len()] = Default::default();
    for (to, name) in found.iter_mut().zip(SIDE_FILES) {
        *to = side(inside().find(|f| f.base() == name))?;
    }
    let [config, generation_config, preprocessor, tokenizer, tokenizer_config, sentence_transformers] =
        &found;
    // A vocabulary is as long as config.json says, or goes up to the highest
    // id in tokenizer.json.
    let ids = [config, tokenizer]
        .into_iter()
        .flatten()
        .map(|b| highest_id(b));
    room.read("its vocabulary", ids.max().unwrap_or(0) * PER_ID)?;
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
    let unpacked = unpack(b, held, &weights, &mut room)?;

    let mut parts = Vec::with_capacity(weights.len());
    for (f, data) in weights.iter().zip(&unpacked) {
        room.read(f.base(), made_of(header(data)))?;
        match parse_safetensors(data) {
            Ok(s) => {
                room.read(f.base(), s.tensors.iter().map(rewritten).sum())?;
                parts.push(s);
            }
            Err(e) => return unsupported(format_args!("{}: {}", f.base(), e.detail())),
        }
    }
    let mut source = merge(parts).or_else(|e| refused(&e))?;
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
    let arch = described.or_else(|e| unsupported(why(&e, config.as_deref())))?;
    if LLAMA_ARCHITECTURES.contains(&arch) {
        // A language model gets the forward pass a GGUF one does.
        build_language(&mut source, arch)?;
    }
    then(&source)
}

/// Why the mim crate can't describe the model. What people meet most, a
/// folder of another kind of model, is said in this server's own words.
fn why(e: &mim::Error, config: Option<&[u8]>) -> String {
    let detail = e.detail();
    if detail == "there is no tokenizer.json" {
        return "no tokenizer.json".to_owned();
    }
    if !(detail.starts_with("config.json: model ") && detail.contains(" is not known")) {
        return detail.to_owned();
    }
    let config: Value = config
        .and_then(|b| serde_json::from_slice(b).ok())
        .unwrap_or_default();
    format!(
        "model {} of type {}: only Whisper, CLIP, the Llama, Mistral, Qwen 2 and 3, Gemma 2 and 3 \
         and Phi 3 language models and BERT, XLM-RoBERTa and Nomic BERT encoders are known",
        plain(config.get("architectures")),
        plain(config.get("model_type")),
    )
}

/// A JSON value without quotes, a missing one as `<nil>`.
fn plain(v: Option<&Value>) -> String {
    match v {
        None | Some(Value::Null) => "<nil>".to_owned(),
        Some(Value::String(s)) => s.clone(),
        Some(Value::Array(all)) => {
            let all: Vec<_> = all.iter().map(|v| plain(Some(v))).collect();
            format!("[{}]", all.join(" "))
        }
        Some(v) => v.to_string(),
    }
}

/// The bytes of a settings file.
fn settings<'a>(zip: &'a [u8], f: &Entry, room: &mut Room) -> Result<Cow<'a, [u8]>> {
    let name = f.base();
    if f.size > MAX_SIDE_FILE {
        let size = f.size >> 20;
        return unsupported(format_args!(
            "{name} is {size} MB, too large for a settings file"
        ));
    }
    if !f.stored() {
        room.read(name, f.size)?;
    }
    let b = f.bytes(zip).or_else(|e| match e {
        Fault::Damaged => unsupported(format_args!("{name} can't be read: zip: checksum error")),
        Fault::Unknown(why) => unsupported(format_args!("{name} can't be read: {why}")),
    })?;
    room.read(name, made_of(&b))?;
    Ok(b)
}

/// The bytes of the weights, unpacked where they are compressed. The ZIP
/// itself takes `held` bytes of memory.
fn unpack<'a>(
    zip: &'a [u8],
    held: u64,
    weights: &[&Entry],
    room: &mut Room,
) -> Result<Vec<Cow<'a, [u8]>>> {
    let packed = weights.iter().filter(|f| !f.stored());
    let size = packed.fold(0u64, |n, f| n.saturating_add(f.size));
    if size > MAX_UNPACKED {
        return unsupported(format_args!(
            "the ZIP holds {} GB of compressed weights; ZIP the folder without compressing it",
            size >> 30
        ));
    }
    if size > 0 && !room.take(size.saturating_add(held)) {
        return unsupported(format_args!(
            "unpacking its weights takes {} MB of memory, more than this server has to spare; \
             ZIP the folder without compressing it and upload that",
            megabytes(size)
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

/// The JSON at the start of a safetensors file, which says how long it is.
fn header(weights: &[u8]) -> &[u8] {
    let whole = || {
        let (size, rest) = weights.split_first_chunk()?;
        rest.get(..usize::try_from(u64::from_le_bytes(*size)).ok()?)
    };
    whole().unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_highest_id_stands_outside_the_texts() {
        let json = br#"{"a":7,"900":3,"\"901":4,"b\\":12,"c":-13,"d":[14.5,1e3],"e":99999999}"#;
        assert_eq!(highest_id(json), 12);
        assert_eq!(highest_id(b"[1, 16777216,16777217 ]"), MAX_ID);
        assert_eq!(highest_id(b""), 0);
    }
}
