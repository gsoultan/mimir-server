// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! Turns ONNX and GGUF model files into Mimir Model (.mim) files, so the
//! server only ever stores and runs its own format.
//!
//! An ONNX model of the convolutional subset the mim crate's importer
//! knows keeps its graph and runs as it is. A GGUF language model of an
//! architecture in [`LLAMA_ARCHITECTURES`] (Llama 1 to 3, TinyLlama,
//! Mistral, SmolLM, Qwen 2, 2.5 and 3, Gemma 2 and 3, Phi 3 and 4) gets the
//! forward pass the mim crate builds for it, with its weights kept byte for
//! byte in their quantization. A ZIP of a Hugging Face Transformers folder,
//! its config.json, tokenizer.json and safetensors weights, gets the
//! metadata ferrostat runs it by: Whisper (speech to text), CLIP (photo
//! search by words), text encoders (BERT, XLM-RoBERTa, Nomic BERT), and the
//! same language model families as GGUF, which also get their forward
//! pass. Anything else fails with an error that says why.
//!
//! A conversion works from the uploaded file where it lies on the disk (see
//! [`open_weights`]) and writes the result tensor by tensor, so it takes no
//! more memory for a larger file. Weights that are compressed in a ZIP are
//! unpacked into memory, at most [`MAX_UNPACKED`] bytes of them.
//! [`file_within`] refuses a ZIP that takes more memory than it is told
//! there is, before it takes it.

mod hugging_face;
mod zip;

use std::fmt;
use std::io::{self, Write};
use std::path::Path;

use mim::import::{
    build_llama, parse_gguf, parse_onnx, LlamaConfig, LlamaOptions, Source, SourceTensor,
    LLAMA_ARCHITECTURES,
};
use mim::{Code, File, SectionKind, Value, Writer};

use crate::cache::{mapped, open_weights};
use crate::error::{Error, Result};
use crate::language::quoted;
use crate::safe;

pub use hugging_face::MAX_UNPACKED;

/// The kind of file an upload is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Format {
    Mim,
    Onnx,
    Gguf,
    Safetensors,
    /// A ZIP of a Hugging Face model folder.
    Zip,
}

impl Format {
    /// Its name, as the API and the audit log write it.
    pub fn name(self) -> &'static str {
        match self {
            Format::Mim => "mim",
            Format::Onnx => "onnx",
            Format::Gguf => "gguf",
            Format::Safetensors => "safetensors",
            Format::Zip => "zip",
        }
    }
}

impl fmt::Display for Format {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.name())
    }
}

/// The longest conversation, in tokens, a converted language model holds. A
/// model trained for less keeps its own length; one trained for more is cut
/// to this, so its key-value cache stays a reasonable size: from about 50 MB
/// (Qwen 2.5 0.5B) and 130 MB (Llama 3.2 1B) to 470 MB (Qwen 3 0.6B) for each
/// chat written at once.
pub const CONTEXT: usize = 4096;

/// How many conversations a converted language model's key-value cache holds
/// at once on a GPU, each up to [`CONTEXT`] tokens long. The server then
/// writes the answers of that many chats in one run per token, which a GPU
/// does in about the time of one. On processors, where a run of several
/// answers costs about as much as running them one after another, a model
/// has one slot and the server gives each chat a cache of its own instead
/// (see [`language_slots`]).
pub const SLOTS: usize = 4;

/// The number of slots a language model converted here gets: 1, as
/// ferrostat runs on processors.
pub fn language_slots() -> usize {
    1
}

/// The error of a file that is not a model this module converts, with why,
/// in words fit to show the person who uploaded it.
fn unsupported<T>(why: impl fmt::Display) -> Result<T> {
    Err(Error::Unsupported(why.to_string()))
}

/// The same of an error of the mim crate's, without the kind of file it
/// puts in front.
fn refused<T>(e: &mim::Error) -> Result<T> {
    let why = e.detail();
    let kinds = ["onnx: ", "gguf: "];
    unsupported(
        kinds
            .iter()
            .find_map(|k| why.strip_prefix(k))
            .unwrap_or(why),
    )
}

/// The format of a file from its leading bytes, or `None` when it is none
/// of them. ONNX has no magic number: a file is taken for one when it
/// starts the way a serialized ModelProto does, with its ir_version field.
pub fn detect(b: &[u8]) -> Option<Format> {
    if b.starts_with(&mim::MAGIC) || b.starts_with(&mim::LEGACY_MAGIC) {
        return Some(Format::Mim);
    }
    match mim::import::Format::detect(b) {
        Some(mim::import::Format::Gguf) => return Some(Format::Gguf),
        Some(mim::import::Format::Safetensors) => return Some(Format::Safetensors),
        _ => {}
    }
    match b {
        [b'P', b'K', 3, 4, ..] => Some(Format::Zip),
        [8, _, ..] => Some(Format::Onnx), // field 1 (ir_version), varint
        _ => None,
    }
}

/// Converts b to a Mimir Model file, and says what it was. `None` stands
/// for b itself, when it is a Mimir Model file already, which is only
/// checked. Fails with [`Error::Unsupported`] for any other file, and for a
/// model whose operators, architecture or weights can't be carried over
/// faithfully.
pub fn to_mim(b: &[u8]) -> Result<(Option<Vec<u8>>, Format)> {
    let mut out = Vec::new();
    let format = write(b, u64::MAX, 0, &mut out)?;
    Ok(((format != Format::Mim).then_some(out), format))
}

/// Converts the model file at path as [`to_mim`] does, and writes the Mimir
/// Model file to out, tensor by tensor. Of a file that already is a Mimir
/// Model file nothing is written: the file at path is the model.
pub fn file(path: &Path, out: impl Write) -> Result<Format> {
    file_within(path, u64::MAX, out)
}

/// The same with `room` bytes of memory to spare, as counted before the
/// file is read. A ZIP that needs more fails with [`Error::Unsupported`]: it
/// can unpack to a thousand times its size.
pub fn file_within(path: &Path, room: u64, out: impl Write) -> Result<Format> {
    let map = open_weights(path).map_err(|e| Error::Other(format!("convert: {e}")))?;
    let size = map.len() as u64;
    let held = if mapped(size) { 0 } else { size };
    write(map.bytes(), room, held, out)
}

/// Builds the forward pass of a language model taught from scratch: b is a
/// Mimir Model file of its weights and metadata alone, named as a GGUF file
/// names them. Returns the whole Mimir Model file, which runs and fine-tunes
/// as one converted from GGUF does.
pub fn language(b: &[u8]) -> Result<Vec<u8>> {
    let read = |e: mim::Error| Error::Other(format!("convert: {e}"));
    let f = File::parse(b).map_err(read)?;
    let tensors = f.tensors().map(|t| SourceTensor {
        name: t.name.to_owned(),
        dtype: t.dtype,
        shape: t.shape.dims().to_vec(),
        data: f.tensor_data(&t).into(),
    });
    let mut source = Source {
        format: mim::import::Format::Gguf,
        tensors: tensors.collect(),
        metadata: f.metadata().map_err(read)?.to_owned(),
        graph: None,
    };
    let arch = architecture(&source);
    if !LLAMA_ARCHITECTURES.contains(&arch.as_str()) {
        let arch = quoted(&arch);
        return unsupported(format_args!(
            "a language model of the {arch} architecture can't be built"
        ));
    }
    build_language(&mut source, &arch)?;
    let mut out = Vec::new();
    save(&source, &mut out)?.map_err(|e| Error::Other(format!("convert: {e}")))?;
    Ok(out)
}

/// Checks b, a Mimir Model file, or converts it with room bytes of memory
/// to spare, counting the held ones that b takes itself, and writes the
/// result to out. A file that makes an importer panic is refused like any it
/// can't read.
fn write(b: &[u8], room: u64, held: u64, out: impl Write) -> Result<Format> {
    safe::run(
        || "converting a model file".to_owned(),
        || match detect(b) {
            Some(Format::Mim) => check(b).map(|()| Format::Mim),
            Some(Format::Onnx) => {
                let source = parse_onnx(b).or_else(|e| refused(&e))?;
                put(&source, Format::Onnx, out)
            }
            Some(Format::Gguf) => put(&gguf(b)?, Format::Gguf, out),
            Some(Format::Zip) => {
                hugging_face::open(b, room, held, |source| put(source, Format::Zip, out))
            }
            Some(Format::Safetensors) => unsupported(
                "a safetensors file holds weights but not the model that uses them; ZIP the whole \
                 Hugging Face folder, with its config.json and tokenizer.json, and upload that",
            ),
            None => unsupported(
                "this isn't a .mim, ONNX or GGUF model file, or a ZIP of a Hugging Face model \
                 folder",
            ),
        },
    )
}

/// Checks a Mimir Model file. One damaged on its way here can still be well
/// formed; its section hashes, when it has them, tell.
fn check(b: &[u8]) -> Result<()> {
    match File::parse(b).map(|f| f.verify_hashes()) {
        Ok(Err(e)) => unsupported(format_args!(
            "the file is damaged: its {} doesn't match the checksum written with it; upload it \
             again",
            e.detail()
        )),
        _ => Ok(()),
    }
}

/// Parses a GGUF file and builds the forward pass of its language model,
/// which GGUF itself doesn't carry.
fn gguf(b: &[u8]) -> Result<Source<'_>> {
    let mut source = parse_gguf(b).or_else(|e| refused(&e))?;
    let arch = architecture(&source);
    if !LLAMA_ARCHITECTURES.contains(&arch.as_str()) {
        let arch = quoted(if arch.is_empty() { "unnamed" } else { &arch });
        return unsupported(format_args!(
            "GGUF models of the {arch} architecture can't be converted yet; llama (Llama, \
             TinyLlama, Mistral, SmolLM), qwen2 and qwen3 (Qwen 2, 2.5 and 3), gemma2 and gemma3 \
             (Gemma 2 and 3) and phi3 (Phi 3 and 4) can"
        ));
    }
    build_language(&mut source, &arch)?;
    Ok(source)
}

fn architecture(s: &Source<'_>) -> String {
    match s.metadata.0.get("general.architecture") {
        Some(Value::String(a)) => a.clone(),
        _ => String::new(),
    }
}

/// Builds the forward pass of source, a language model of arch, one of
/// [`LLAMA_ARCHITECTURES`], from GGUF or Hugging Face.
fn build_language(source: &mut Source<'_>, arch: &str) -> Result<()> {
    let config = match LlamaConfig::read(&source.metadata, 0) {
        Ok(c) => c,
        Err(e) => {
            let why = e.detail();
            // The mim crate tells the two apart, this server does not.
            let or = if why.ends_with(" is missing") {
                " or invalid"
            } else {
                ""
            };
            return unsupported(format_args!(
                "it doesn't describe a whole {arch} model: {why}{or}"
            ));
        }
    };
    let options = LlamaOptions {
        context: config.max_context.min(CONTEXT as u64),
        a8: true,
        f16_cache: true,
        slots: language_slots() as u64,
    };
    build_llama(source, &options)
        .map(|_| ())
        .or_else(|e| refused(&e))
}

/// Writes source to out, for a file that was of format f.
fn put(source: &Source<'_>, f: Format, out: impl Write) -> Result<Format> {
    save(source, out)?.map_err(|e| Error::Other(format!("convert: write {f} as .mim: {e}")))?;
    Ok(f)
}

/// Writes source to out as a Mimir Model file with section hashes. The
/// tensors go in order of their names, so the file doesn't depend on the
/// source's order. Fails outright for a source that makes no file; what
/// writing to out fails with is returned.
fn save(source: &Source<'_>, out: impl Write) -> Result<io::Result<()>> {
    let parts = || -> mim::Result<_> {
        let mut order: Vec<(usize, &SourceTensor<'_>)> =
            source.tensors.iter().enumerate().collect();
        order.sort_by(|a, b| a.1.name.cmp(&b.1.name));
        let graph = match source.graph.clone() {
            Some(mut g) => {
                let mut place = vec![0; order.len()];
                for (at, (i, _)) in (0u32..).zip(&order) {
                    if let Some(p) = place.get_mut(*i) {
                        *p = at;
                    }
                }
                for v in &mut g.values {
                    if v.kind.is_stored() && !v.zero_init {
                        let to = place.get(v.tensor as usize);
                        v.tensor = *to.ok_or_else(|| {
                            let why = format!("graph value {:?} has no tensor", v.name);
                            mim::Error::new(Code::BadGraph, why)
                        })?;
                    }
                }
                Some(g.encode()?)
            }
            None => None,
        };
        let mut md = source.metadata.clone();
        let from = source.format.name().to_owned();
        md.insert("import.source_format", Value::String(from));
        Ok((order, graph, md.encode()?))
    };
    let (order, graph, md) = parts().or_else(|e| refused(&e))?;
    let mut w = Writer::new();
    let mut add = || -> mim::Result<()> {
        for (_, t) in &order {
            w.add_tensor(&t.name, t.dtype, &t.shape, &t.data)?;
        }
        if let Some(g) = &graph {
            w.add_section(SectionKind::GRAPH, true, g)?;
        }
        w.add_section(SectionKind::METADATA, false, &md)
    };
    add().or_else(|e| refused(&e))?;
    let mut out = Told { out, error: None };
    let written = w.write_to(&mut out);
    Ok(match (out.error, written) {
        (Some(e), _) => Err(e),
        (None, Err(e)) => return refused(&e),
        (None, Ok(_)) => Ok(()),
    })
}

/// A writer that remembers what it failed with, which the mim crate's own
/// error only spells out.
struct Told<W> {
    out: W,
    error: Option<io::Error>,
}

impl<W: Write> Write for Told<W> {
    fn write(&mut self, b: &[u8]) -> io::Result<usize> {
        let done = self.out.write(b);
        self.told(done)
    }

    fn flush(&mut self) -> io::Result<()> {
        let done = self.out.flush();
        self.told(done)
    }
}

impl<W> Told<W> {
    fn told<T>(&mut self, done: io::Result<T>) -> io::Result<T> {
        done.map_err(|e| {
            let kind = e.kind();
            if kind != io::ErrorKind::Interrupted {
                self.error = Some(e);
            }
            kind.into()
        })
    }
}
