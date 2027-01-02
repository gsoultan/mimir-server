// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! Reading a model file someone uploads: what kind of model it holds, what
//! that reads and answers, and whether it runs here. A file is loaded once
//! before it is kept, so that one that doesn't fit is refused now rather than
//! on the first question.
//!
//! A large file is worked on where it lies on the disk
//! ([`mimir_runtime::open_weights`]), and only one at a time is read
//! ([`Intake`]), so uploads take little memory beyond those still inside
//! their messages. A ZIP can hold far more than its own size: one that needs
//! more memory than the server can spare is refused before it is unpacked.

use crate::log;
use std::path::Path;

use kakarot::Error;
use mimir_arch::registry::{input, output};
use mimir_arch::{Architecture, Spec};
use mimir_runtime::convert::{self, Format};
use mimir_runtime::{
    encoder_kind, is_language_model, media_kind, open_weights, LanguageModel, Map, ModelFile,
    Photos, Speech, TextEncoder,
};

use super::service::invalid;
use super::signature::{file_name, Rules};
use super::weights::{self, Spare, Sum, Weights};
use crate::auth::internal;
use crate::memguard::Guard;
use crate::predict::places::Places;

/// What the cores share about files coming in.
pub struct Intake {
    pub rules: Rules,
    /// The memory the server keeps itself within.
    memory: Guard,
    /// Files are read one at a time.
    pub(super) turn: Places,
}

impl Default for Intake {
    fn default() -> Intake {
        Intake {
            rules: Rules::default(),
            memory: Guard::default(),
            turn: Places::new(1),
        }
    }
}

impl Intake {
    pub fn new(rules: Rules) -> Intake {
        Intake {
            rules,
            ..Intake::default()
        }
    }

    /// The same, with files unpacked only within `memory`.
    pub fn within(self, memory: Guard) -> Intake {
        Intake { memory, ..self }
    }

    /// How many bytes of memory reading a file may take besides the file
    /// itself: what is free now. It is never less than an eighth of the
    /// budget, about what lies between memory running low and running out,
    /// so that a busy server still takes a small model.
    fn room(&self) -> u64 {
        self.memory.measure();
        let bytes = self.memory.free().max(self.memory.limit() / 8);
        u64::try_from(bytes).unwrap_or(0)
    }
}

/// A model file on its way in.
pub enum Source {
    /// The bytes sent in the message.
    Sent(Vec<u8>),
    /// A file sent ahead, in the models folder.
    Ahead(Spare),
}

/// Why a file isn't taken.
#[derive(Debug)]
pub enum Refused {
    /// The person's to put right, in these words.
    Say(String),
    /// The server's fault: what it was doing, and what went wrong.
    Broken(&'static str, String),
}

impl From<std::io::Error> for Refused {
    fn from(e: std::io::Error) -> Refused {
        Refused::Broken("write model file", e.to_string())
    }
}

impl From<Refused> for Error {
    fn from(r: Refused) -> Error {
        match r {
            Refused::Say(why) => invalid(&why),
            Refused::Broken(what, cause) => internal(what, cause),
        }
    }
}

/// A file read, and the model in it.
#[derive(Debug)]
pub struct Taken {
    pub weights: Weights,
    pub kind: Architecture,
    /// What it reads and answers, where the file says so.
    pub spec: Spec,
    /// For the audit log: what it is, where it came from and who signed it.
    pub detail: String,
}

/// Reads a file for a model of type `kind`, as whoever sent it says. Go
/// through [`crate::files::aside`]: this takes as long as the file is big.
pub fn take(
    data: &str,
    intake: &Intake,
    kind: &Architecture,
    source: Source,
) -> Result<Taken, Refused> {
    if kind.file {
        whole(data, intake, source)
    } else {
        parameters(data, &intake.rules, kind, source)
    }
}

fn open(path: &Path) -> Result<Map, Refused> {
    open_weights(path).map_err(|e| Refused::Broken("open model file", e.to_string()))
}

/// The weights of a model whose shape the server knows, or of one in
/// someone's own code, which alone can read them: those are kept as they
/// are.
fn parameters(
    data: &str,
    rules: &Rules,
    kind: &Architecture,
    source: Source,
) -> Result<Taken, Refused> {
    let check = |b: &[u8]| -> Result<(String, Spec), Refused> {
        let mut detail = kind.title.clone();
        if rules.any() {
            let signed = rules.check(b, convert::detect(b)).map_err(Refused::Say)?;
            if !signed.is_empty() {
                detail.push_str(", ");
                detail.push_str(&signed);
            }
        }
        let mut spec = Spec::default();
        if !kind.custom {
            let model = mimir_runtime::build(kind, &built_in(kind), b).map_err(|e| {
                log::info(
                    "weights rejected",
                    &[("architecture", (&kind.name).into()), ("error", e.to_string().into())],
                );
                Refused::Say(format!("This file doesn't fit the \"{}\" model type. Check that you picked the kind of model the file was saved from.", kind.title))
            })?;
            if kind.input == input::SCENE {
                // The file says how large it reads a photo.
                let side = (model.width() / 3).isqrt();
                spec.input_shape = vec![3, side, side];
            }
        }
        Ok((detail, spec))
    };
    let (weights, (detail, spec)) = match source {
        Source::Sent(b) => {
            let detail = check(&b)?;
            (weights::spill(data, &b)?, detail)
        }
        Source::Ahead(file) if kind.custom && !rules.any() => {
            let sum = weights::sum(file.path())?;
            (Weights { file, sum }, (kind.title.clone(), Spec::default()))
        }
        Source::Ahead(file) => {
            let map = open(file.path())?;
            let detail = check(map.bytes())?;
            let sum = settled(&file, &map)?;
            (Weights { file, sum }, detail)
        }
    };
    Ok(Taken {
        weights,
        kind: kind.clone(),
        spec,
        detail,
    })
}

/// The sum of a file sent ahead and kept as it came, once it is safe on
/// the disk.
fn settled(file: &Spare, map: &Map) -> Result<Sum, Refused> {
    mimir_os::files::sync(file.path())?;
    Ok(Sum::of(map.bytes()))
}

/// The shape and labels that come with a type.
fn built_in(kind: &Architecture) -> Spec {
    Spec {
        input_shape: kind.input_shape.clone(),
        labels: kind.labels.clone(),
        ..Spec::default()
    }
}

/// A whole model, whose file says what it is, whatever type it was sent
/// as. It goes through the disk however it came, so converting one takes
/// little memory but for what a ZIP unpacks to.
fn whole(data: &str, intake: &Intake, source: Source) -> Result<Taken, Refused> {
    let (file, sum) = match source {
        Source::Sent(b) => {
            let w = weights::spill(data, &b)?;
            (w.file, Some(w.sum))
        }
        Source::Ahead(file) => (file, None),
    };
    let (file, sum, from) = to_mim(data, file, sum, intake.room())?;
    let map = open(file.path())?;
    let signed = intake.rules.check(map.bytes(), Some(from));
    let signed = signed.map_err(Refused::Say)?;
    let kind = kind_of(map.bytes(), from)?;
    let mut detail = kind.title.clone();
    match from {
        Format::Mim => {}
        Format::Zip => detail.push_str(", converted from a Hugging Face folder"),
        f => {
            detail.push_str(", converted from ");
            detail.push_str(&f.name().to_uppercase());
        }
    }
    if !signed.is_empty() {
        detail.push_str(", ");
        detail.push_str(&signed);
    }
    let sum = match sum {
        Some(sum) => sum,
        None => settled(&file, &map)?,
    };
    let spec = runs(kind, map).map_err(|e| {
        log::info(
            "model file rejected",
            &[
                ("architecture", (&kind.name).into()),
                ("format", from.to_string().into()),
                ("error", e.to_string().into()),
            ],
        );
        Refused::Say(format!(
            "This {} can't run here: {}.",
            file_name(Some(from)),
            e.reason()
        ))
    })?;
    Ok(Taken {
        weights: Weights { file, sum },
        kind: kind.clone(),
        spec,
        detail,
    })
}

/// The file as a Mimir Model file: itself when it is one, or a new one it is
/// converted into, in which case it is removed. With it, its sum where that is
/// known, and what the file was. A ZIP may take `room` bytes of memory.
fn to_mim(
    data: &str,
    file: Spare,
    sum: Option<Sum>,
    room: u64,
) -> Result<(Spare, Option<Sum>, Format), Refused> {
    let (from, made) = weights::write(data, |out| {
        convert::file_within(file.path(), room, out).map_err(|e| not_converted(file.path(), &e))
    })?;
    Ok(match from {
        Format::Mim => (file, sum, from),
        _ => (made.file, Some(made.sum), from),
    })
}

fn not_converted(path: &Path, e: &mimir_runtime::Error) -> Refused {
    let from = first_bytes(path).ok().and_then(|b| convert::detect(&b));
    let format = from.map_or("", Format::name);
    log::info(
        "model file not converted",
        &[
            ("format", format.to_string().into()),
            ("error", e.to_string().into()),
        ],
    );
    match e {
        mimir_runtime::Error::Unsupported(why) => Refused::Say(format!(
            "This {} can't be used here: {why}.",
            file_name(from)
        )),
        e => Refused::Broken("convert model file", e.to_string()),
    }
}

/// Enough of a file to know its format by.
fn first_bytes(path: &Path) -> std::io::Result<Vec<u8>> {
    use std::io::Read;
    let mut b = Vec::new();
    std::fs::File::open(path)?.take(64).read_to_end(&mut b)?;
    Ok(b)
}

/// The type of the model in a whole file. The file says itself whether it
/// holds a language model; one from GGUF always does.
fn kind_of(b: &[u8], from: Format) -> Result<&'static Architecture, Refused> {
    let name = if from == Format::Gguf || is_language_model(b) {
        "language-model"
    } else {
        match (media_kind(b), encoder_kind(b)) {
            ("whisper", _) => "speech-to-text",
            ("clip", _) => "photo-search",
            (_, "embedding") => "text-embedding",
            (_, "reranker") => "reranker",
            _ => "mim",
        }
    };
    mimir_arch::lookup(name).ok_or_else(|| Refused::Broken("model type", name.to_owned()))
}

/// Loads a whole model once, and gives what it reads and answers where the
/// file says so.
fn runs(kind: &Architecture, map: Map) -> mimir_runtime::Result<Spec> {
    match kind.answers.as_str() {
        output::WRITTEN => drop(LanguageModel::open(map)?),
        "transcript" => drop(Speech::open(map)?),
        "matches" => drop(Photos::open(map)?),
        "embeddings" | "relevance" => drop(TextEncoder::open(map)?),
        _ => return Ok(ModelFile::open(map)?.spec().clone()),
    }
    Ok(Spec::default())
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::panic)]
mod tests {
    use super::*;
    use crate::templates::{flate, zip};

    fn refusal(kind: &str, b: &[u8]) -> String {
        refusal_of(&Intake::default(), kind, b)
    }

    fn refusal_of(intake: &Intake, kind: &str, b: &[u8]) -> String {
        let dir = std::env::temp_dir().join(format!(
            "mimir-rs-create-{}-{}",
            kind,
            crate::accounts::store::new_id()
        ));
        std::fs::create_dir_all(dir.join("models")).unwrap();
        let kind = mimir_arch::lookup(kind).unwrap();
        let source = Source::Sent(b.to_vec());
        let refused = take(dir.to_str().unwrap(), intake, kind, source).unwrap_err();
        // Nothing of it stays behind.
        assert_eq!(std::fs::read_dir(dir.join("models")).unwrap().count(), 0);
        std::fs::remove_dir_all(dir).unwrap();
        match refused {
            Refused::Say(why) => why,
            Refused::Broken(what, why) => panic!("{what}: {why}"),
        }
    }

    #[test]
    fn a_file_that_is_no_model_is_refused_in_plain_words() {
        assert_eq!(
            refusal("mim", b"hello"),
            "This file can't be used here: this isn't a .mim, ONNX or GGUF model file, or a ZIP of a Hugging Face model folder."
        );
        assert_eq!(
            refusal("mnist-cnn", b"hello"),
            "This file doesn't fit the \"Handwritten digits (accurate)\" model type. Check that you picked the kind of model the file was saved from."
        );
        assert!(
            refusal("language-model", b"GGUF").starts_with("This GGUF model can't be used here: ")
        );
        assert!(refusal("mim", b"PK\x03\x04").starts_with("This ZIP can't be used here: "));
    }

    /// Models that find things read photos of the size their file says.
    #[test]
    fn a_finder_says_how_large_it_reads_a_photo() {
        let b = mimir_arch::kinds::scenes::Boxed {
            pixels: vec![90; 2 * 3 * 64 * 64],
            truth: vec![Vec::new(); 2],
            labels: vec!["scratch".into()],
            ..mimir_arch::kinds::scenes::Boxed::new(64)
        };
        let kind = mimir_arch::lookup("find-things").unwrap();
        let Some(mimir_arch::How::Boxes(fit)) =
            mimir_arch::kinds::learner(&kind.name).map(|l| &l.how)
        else {
            panic!("it learns from photos");
        };
        let made = fit(&b, 1, &mimir_arch::Unwatched).unwrap().learned.model;
        let dir = std::env::temp_dir().join(format!("mimir-rs-finder-{}", std::process::id()));
        std::fs::create_dir_all(dir.join("models")).unwrap();
        let source = Source::Sent(made.write().unwrap());
        let taken = take(dir.to_str().unwrap(), &Intake::default(), kind, source).unwrap();
        assert_eq!(taken.spec.input_shape, [3, 64, 64]);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn a_zip_is_unpacked_only_where_there_is_memory_for_it() {
        let of = |megabytes: usize| {
            let weights = vec![0; megabytes << 20];
            let mut folder = zip::Writer::new();
            folder.add("config.json", zip::STORE, b"{}", b"{}");
            let packed = flate::compress(&weights);
            folder.add("model.safetensors", zip::DEFLATE, &weights, &packed);
            folder.finish()
        };
        // Of a budget of 64 MB, memory runs low at 80 percent.
        let with = |used: i64, b: &[u8]| {
            let memory = Guard::reading(64 << 20, move || used << 20);
            refusal_of(&Intake::default().within(memory), "mim", b)
        };
        let (small, large) = (of(7), of(10));
        assert!(large.len() < 100_000);
        let empty = "This ZIP can't be used here: model.safetensors: safetensors: header: JSON: a value is missing at byte 0.";
        assert_eq!(with(40, &large), empty);
        assert_eq!(
            with(60, &large),
            "This ZIP can't be used here: unpacking its weights takes 10 MB of memory, more than this server has to spare; ZIP the folder without compressing it and upload that."
        );
        // A small one is taken when memory is low too.
        assert_eq!(with(60, &small), empty);
    }
}
