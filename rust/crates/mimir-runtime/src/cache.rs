// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! Keeps loaded models in memory by id.

use std::collections::HashMap;
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Instant;

use ferrostat::map::Map;
use mimir_arch::registry::output;
use mimir_arch::{Architecture, Spec};

use crate::answer::Answer;
use crate::batch::{Batcher, Batching, Observer, Reply, Shared};
use crate::budget;
use crate::cancel::{lock, Cancel, Watched};
use crate::encoder::{Purpose, TextEncoder};
use crate::error::{bad_input, bad_weights, Error, Result};
use crate::file::{build, Built, ModelFile};
use crate::language::{Generation, LanguageModel, Message, Sampling};
use crate::media::{Heard, Hearing, Matched, Photo, Photos, Speech};
use crate::safe;

/// Reads a model's file when the cache first needs it. It runs on the
/// thread of the request that found the model missing.
///
/// The file is a [`Map`], which the model shares: it lives exactly as long
/// as the model does. See [`open_weights`] for a file on disk and
/// [`in_memory`] for bytes.
pub type Loader<'a> = &'a (dyn Fn() -> Result<Map> + 'a);

/// The size from which a model's file is mapped rather than read. Smaller
/// ones aren't worth a mapping of their own.
const MAPPED_FROM: u64 = 8 << 20;

/// Whether a model's file of size bytes is mapped, and so takes none of
/// this process's own memory. Windows doesn't let a mapped file be replaced
/// or removed, so there it never is.
pub(crate) fn mapped(size: u64) -> bool {
    cfg!(unix) && size >= MAPPED_FROM
}

/// The weights file at path, which the model then works from.
///
/// A large one is mapped: its pages come from the disk as they are used, and
/// the system may take them back when memory runs short, so a language model
/// isn't in the memory this process holds. A small one is read whole, and on
/// Windows any one is.
///
/// The file must not be written to again, nor made shorter, for as long as
/// the map is in use. Nothing here does: a model's file is written under a
/// name of its own and then renamed to its place, and a newer version, an
/// update of it and a restored backup are each another file. Removing it, or
/// renaming another over it, leaves the map as it was.
#[allow(unsafe_code)]
pub fn open_weights(path: &Path) -> Result<Map> {
    let failed =
        |why: &dyn std::fmt::Display| Error::Other(format!("open {}: {why}", path.display()));
    let size = std::fs::metadata(path).map_err(|e| failed(&e))?.len();
    let opened = if mapped(size) {
        // SAFETY: as the text above says, nobody writes to the file or makes
        // it shorter while it is mapped.
        unsafe { Map::open(path) }
    } else {
        Map::read(path)
    };
    opened.map_err(|e| failed(&e))
}

/// A file received over the network or taken from an archive.
pub fn in_memory(bytes: &[u8]) -> Result<Map> {
    Ok(Map::from_bytes(bytes)?)
}

/// Reads the files of a language model, for the cache to load it on first
/// use.
#[derive(Clone, Copy)]
pub struct LanguageFiles<'a> {
    /// Reads the model's file; a fine-tune's is its base model's.
    pub model: Loader<'a>,
    /// For a fine-tune, reads its LoRA adapter file; `None` for a model of
    /// its own.
    pub adapter: Option<Loader<'a>>,
    /// The lowercase hex SHA-256 of a fine-tune's base model file.
    pub base_sha256: &'a str,
}

/// A small language model for a bigger one to answer faster with: it
/// guesses the next few tokens, which the bigger one checks at once (see
/// [`Sampling::helper`]).
#[derive(Clone, Copy)]
pub struct Helper<'a> {
    pub id: &'a str,
    pub version: &'a str,
    pub files: LanguageFiles<'a>,
    /// How many tokens it guesses ahead; 0 means 4.
    pub guesses: usize,
}

/// Asked before each model is loaded; what it fails with, the load fails
/// with.
pub type Gate = Arc<dyn Fn() -> Result<()> + Send + Sync>;

/// Keeps loaded models in memory by model id. It is safe to use from many
/// threads, and a clone is the same cache. Each entry remembers the
/// version of the weights it loaded, so a model retrained in place is
/// loaded again on its next use.
///
/// The cache holds at most its limit in bytes, counting each model by the
/// size of the file it was loaded from, and drops the least recently used
/// models to stay under it. The model loaded last always stays, even when
/// it alone is over the limit. A model that is dropped while requests or
/// batches run it goes once the last of them is done.
///
/// Every call here blocks: make it on a thread that may, such as one of
/// `mimir_os::cpus::aside`. Only [`Cache::ask`] doesn't.
#[derive(Clone, Default)]
pub struct Cache(Arc<Inner>);

#[derive(Default)]
struct Inner {
    models: Mutex<Models>,
    shared: Arc<Shared>,
    gate: Mutex<Option<Gate>>,
    /// Pairs of helper and model that write with other tokens, by a hash
    /// of both; see [`Cache::with_helper`].
    bad_helpers: Mutex<Vec<(String, String)>>,
    /// Counts uses, to know the least recent.
    clock: AtomicU64,
}

#[derive(Default)]
struct Models {
    loaded: HashMap<String, Arc<Entry>>,
    /// A newer version of a model while it loads, so the loaded one keeps
    /// answering until the switch.
    pending: HashMap<String, Arc<Pending>>,
    /// Bytes of the loaded models.
    used: u64,
    /// 0 means no limit.
    limit: u64,
}

/// A loaded model.
struct Entry {
    id: String,
    version: String,
    model: Loaded,
    /// Bytes of the file it was loaded from.
    size: u64,
    used_at: AtomicU64,
}

/// What kind of model an entry holds, and how it is asked.
pub(crate) enum Loaded {
    Rows(Arc<Batcher>),
    Language(Arc<LanguageModel>),
    Text(Arc<TextEncoder>),
    Speech(Arc<Speech>),
    Photos(Arc<Photos>),
}

/// A load that others may wait for.
struct Pending {
    version: String,
    done: Arc<Watched<Option<Result<Arc<Entry>>>>>,
}

/// Turns a model's file into the model, and says which kind it is for the
/// metrics.
type Build<'a> = &'a dyn Fn(&Map) -> (&'static str, Result<Loaded>);

impl Cache {
    /// An empty cache that holds at most limit bytes of models; 0 means no
    /// limit.
    pub fn new(limit: u64) -> Cache {
        let cache = Cache::default();
        lock(&cache.0.models).limit = limit;
        cache
    }

    /// Has gate asked before each model is loaded: a load it fails for
    /// fails with its error, and the next request asks again. Models
    /// already loaded keep answering. A server uses it to refuse loading
    /// more models while memory is short.
    pub fn set_gate(&self, gate: Gate) {
        *lock(&self.0.gate) = Some(gate);
    }

    /// Changes how predictions are batched, for models loaded and loading
    /// alike.
    pub fn set_batching(&self, b: Batching) {
        self.0.shared.set_batching(b);
    }

    /// Makes o the observer of the cache's batches and loads.
    pub fn set_observer(&self, o: Arc<dyn Observer>) {
        self.0.shared.set_observer(o);
    }

    /// Changes how many bytes of models the cache holds, dropping the
    /// least recently used ones now if it holds more; 0 means no limit.
    pub fn set_limit(&self, limit: u64) {
        let mut m = lock(&self.0.models);
        m.limit = limit;
        let gone = m.trim();
        drop(m);
        drop(gone);
    }

    /// The bytes of models the cache holds, and how many models.
    pub fn used(&self) -> (u64, usize) {
        let m = lock(&self.0.models);
        (m.used, m.loaded.len())
    }

    /// Drops the least recently used models until the cache holds at most
    /// keep bytes, keeping the one used last, and returns how many bytes
    /// went. The limit stays as it was, so the cache fills again as memory
    /// allows.
    ///
    /// What the models that stay keep between their uses goes too, down to
    /// half of the compute budget: a language model whose chats have ended
    /// holds more memory for their next turns than a small one does whole.
    /// [`crate::set_memory_short`] has it stay so.
    pub fn shed(&self, keep: u64) -> u64 {
        let mut m = lock(&self.0.models);
        let before = m.used;
        let gone = m.shrink(keep);
        let freed = before - m.used;
        drop(m);
        drop(gone);
        budget::shed();
        freed
    }

    /// Drops a model from memory, for example after it is deleted. A
    /// request running it finishes first. A load going on serves those who
    /// wait for it, and is not kept.
    pub fn forget(&self, id: &str) {
        let mut m = lock(&self.0.models);
        m.pending.remove(id);
        let gone = m.unlist(id);
        drop(m);
        drop(gone);
    }

    /// Loads a version of the model with id ahead of its first question.
    pub fn load(
        &self,
        cancel: &Cancel,
        id: &str,
        version: &str,
        a: &Architecture,
        spec: &Spec,
        load: Loader<'_>,
    ) -> Result<()> {
        self.ready(cancel, id, version, a, spec, load).map(|_| ())
    }

    /// Runs input, shaped like spec's input shape, through a version of
    /// the model with id, loading it with load on first use.
    #[allow(clippy::too_many_arguments)]
    pub fn predict(
        &self,
        cancel: &Cancel,
        id: &str,
        version: &str,
        a: &Architecture,
        spec: &Spec,
        load: Loader<'_>,
        input: Vec<f32>,
    ) -> Result<Answer> {
        fits(spec, &input)?;
        let e = self.ready(cancel, id, version, a, spec, load)?;
        let out = e.rows()?.answer(input, cancel);
        out.map(Answer::new).map_err(|e| e.running(id))
    }

    /// Asks a version of the model with id if it is in memory, and returns
    /// where the answer will be; `None` when it has to be loaded first, by
    /// [`Cache::load`] on a thread that may block. This never blocks, and
    /// neither does awaiting the reply, whose numbers are for
    /// [`Answer::new`]: it spares a question the hand-over to a blocking
    /// thread.
    pub fn ask(
        &self,
        cancel: &Cancel,
        id: &str,
        version: &str,
        spec: &Spec,
        input: &[f32],
    ) -> Option<Result<Reply>> {
        if let Err(e) = fits(spec, input) {
            return Some(Err(e));
        }
        let e = self.find(id, version)?;
        let reply = e.rows().and_then(|b| b.ask(input.to_vec(), cancel));
        Some(reply)
    }

    /// Continues prompt with a version of the language model with id,
    /// loading it from files on first use.
    pub fn generate(
        &self,
        cancel: &Cancel,
        id: &str,
        version: &str,
        files: LanguageFiles<'_>,
        prompt: &str,
        mut s: Sampling<'_>,
    ) -> Result<Generation> {
        let lm = self.language(cancel, id, version, files)?;
        self.with_helper(cancel, &lm, &mut s);
        lm.generate(cancel, prompt, s)
    }

    /// Writes the next turn of a chat with a version of the language model
    /// with id, loading it from files on first use.
    pub fn chat(
        &self,
        cancel: &Cancel,
        id: &str,
        version: &str,
        files: LanguageFiles<'_>,
        messages: &[Message],
        mut s: Sampling<'_>,
    ) -> Result<Generation> {
        let lm = self.language(cancel, id, version, files)?;
        self.with_helper(cancel, &lm, &mut s);
        lm.chat(cancel, messages, s)
    }

    /// Embeddings of texts from a version of the language model with id,
    /// and how many tokens it read (see [`LanguageModel::embed`]).
    pub fn embed(
        &self,
        cancel: &Cancel,
        id: &str,
        version: &str,
        files: LanguageFiles<'_>,
        texts: &[&str],
    ) -> Result<(Vec<Vec<f32>>, usize)> {
        self.language(cancel, id, version, files)?
            .embed(cancel, texts)
    }

    /// A version of the language model with id, loaded from files on first
    /// use. It stays in memory for as long as the caller holds it.
    pub fn language(
        &self,
        cancel: &Cancel,
        id: &str,
        version: &str,
        files: LanguageFiles<'_>,
    ) -> Result<Arc<LanguageModel>> {
        let e = self.get(cancel, id, version, files.model, &|map| {
            let lm = match files.adapter {
                None => LanguageModel::open(map.clone()),
                Some(adapter) => adapter().and_then(|a| {
                    LanguageModel::open_fine_tune(map.clone(), &a, files.base_sha256)
                }),
            };
            ("language", lm.map(|lm| Loaded::Language(Arc::new(lm))))
        })?;
        match &e.model {
            Loaded::Language(lm) => Ok(Arc::clone(lm)),
            _ => bad_input("only a language model writes text"),
        }
    }

    /// Loads the helper s names and gives it to s, if it writes with the
    /// same tokens as lm. One that can't help is skipped, and remembered as
    /// such: the answer is only slower.
    fn with_helper(&self, cancel: &Cancel, lm: &Arc<LanguageModel>, s: &mut Sampling<'_>) {
        /// The most pairs remembered; past it they are found out again.
        const MOST_BAD: usize = 1024;
        let (Some(h), None) = (s.helper_model, &s.helper) else {
            return;
        };
        let pair = (format!("{}@{}", h.id, h.version), lm.vocab_key().to_owned());
        if lock(&self.0.bad_helpers).contains(&pair) {
            return;
        }
        let Ok(helper) = self.language(cancel, h.id, h.version, h.files) else {
            return;
        };
        if Arc::ptr_eq(&helper, lm) || helper.vocab_key() != lm.vocab_key() {
            let mut bad = lock(&self.0.bad_helpers);
            if bad.len() >= MOST_BAD {
                bad.clear();
            }
            return bad.push(pair);
        }
        s.helper = Some(helper);
        s.guesses = if h.guesses == 0 { 4 } else { h.guesses };
    }

    /// Embeddings of texts for purpose from a version of the embedding
    /// model with id, loading it with load on first use, and how many
    /// tokens it read.
    pub fn embed_texts(
        &self,
        cancel: &Cancel,
        id: &str,
        version: &str,
        load: Loader<'_>,
        texts: &[&str],
        purpose: Purpose,
    ) -> Result<(Vec<Vec<f32>>, usize)> {
        self.encoder(cancel, id, version, load)?
            .embed(cancel, texts, purpose)
    }

    /// Scores passages against query, from 0 to 1, with a version of the
    /// re-ranker with id, loading it with load on first use.
    pub fn rank(
        &self,
        cancel: &Cancel,
        id: &str,
        version: &str,
        load: Loader<'_>,
        query: &str,
        passages: &[&str],
    ) -> Result<Vec<f64>> {
        self.encoder(cancel, id, version, load)?
            .rank(cancel, query, passages)
    }

    fn encoder(
        &self,
        cancel: &Cancel,
        id: &str,
        version: &str,
        load: Loader<'_>,
    ) -> Result<Arc<TextEncoder>> {
        let e = self.get(cancel, id, version, load, &|map| {
            let t = TextEncoder::open(map.clone());
            ("text", t.map(|t| Loaded::Text(Arc::new(t))))
        })?;
        match &e.model {
            Loaded::Text(t) => Ok(Arc::clone(t)),
            _ => bad_weights("not an embedding model or a re-ranker"),
        }
    }

    /// Writes down the speech in recording, a WAV or MP3 file, with a
    /// version of the speech model with id, loading it with load on first
    /// use.
    pub fn transcribe(
        &self,
        cancel: &Cancel,
        id: &str,
        version: &str,
        load: Loader<'_>,
        recording: &[u8],
        how: Hearing<'_>,
    ) -> Result<Heard> {
        let e = self.media(cancel, id, version, load)?;
        match &e.model {
            Loaded::Speech(s) => s.transcribe(cancel, recording, how),
            _ => bad_input("only a speech-to-text model writes down recordings"),
        }
    }

    /// Scores photos against texts with a version of the photo search
    /// model with id, loading it with load on first use.
    pub fn match_photos(
        &self,
        cancel: &Cancel,
        id: &str,
        version: &str,
        load: Loader<'_>,
        photos: &[Photo],
        texts: &[&str],
    ) -> Result<Matched> {
        let e = self.media(cancel, id, version, load)?;
        match &e.model {
            Loaded::Photos(p) => p.match_texts(cancel, photos, texts),
            _ => bad_input("only a photo search model matches photos and words"),
        }
    }

    /// A version of the photo search model with id, loaded with load on
    /// first use, for the embeddings of a collection of photos. It stays in
    /// memory for as long as the caller holds it.
    pub fn photo_model(
        &self,
        cancel: &Cancel,
        id: &str,
        version: &str,
        load: Loader<'_>,
    ) -> Result<Arc<Photos>> {
        let e = self.media(cancel, id, version, load)?;
        match &e.model {
            Loaded::Photos(p) => Ok(Arc::clone(p)),
            _ => bad_input("only a photo search model finds photos by words"),
        }
    }

    /// The speech or photo model with id, by what its file holds.
    fn media(
        &self,
        cancel: &Cancel,
        id: &str,
        version: &str,
        load: Loader<'_>,
    ) -> Result<Arc<Entry>> {
        self.get(
            cancel,
            id,
            version,
            load,
            &|map| match crate::media::media_kind(map.bytes()) {
                "whisper" => {
                    let s = Speech::open(map.clone());
                    ("speech", s.map(|s| Loaded::Speech(Arc::new(s))))
                }
                "clip" => {
                    let p = Photos::open(map.clone());
                    ("photos", p.map(|p| Loaded::Photos(Arc::new(p))))
                }
                _ => (
                    "file",
                    bad_weights("neither a speech-to-text nor a photo search model"),
                ),
            },
        )
    }

    /// The entry of a model of architecture a, loaded on first use.
    fn ready(
        &self,
        cancel: &Cancel,
        id: &str,
        version: &str,
        a: &Architecture,
        spec: &Spec,
        load: Loader<'_>,
    ) -> Result<Arc<Entry>> {
        self.get(cancel, id, version, load, &|map| {
            if a.answers == output::WRITTEN {
                let lm = LanguageModel::open(map.clone());
                return ("language", lm.map(|lm| Loaded::Language(Arc::new(lm))));
            }
            let batcher = |rows| Loaded::Rows(Batcher::new(rows, Arc::clone(&self.0.shared)));
            if a.file {
                let f = ModelFile::open(map.clone()).and_then(|f| {
                    let (reads, wants) = (&f.spec().input_shape, &spec.input_shape);
                    if reads != wants {
                        let (reads, wants) = (shape(reads), shape(wants));
                        return bad_weights(format_args!(
                            "the file reads shape {reads}, the model {wants}"
                        ));
                    }
                    Ok(f)
                });
                return ("file", f.map(|f| batcher(Box::new(f))));
            }
            let m = build(a, spec, map.bytes());
            ("built", m.map(|m| batcher(Box::new(Built(m)))))
        })
    }

    /// The entry for a version of the model with id if it is loaded,
    /// marked as just used.
    fn find(&self, id: &str, version: &str) -> Option<Arc<Entry>> {
        let m = lock(&self.0.models);
        let e = m.loaded.get(id).filter(|e| e.version == version)?;
        self.touch(e);
        Some(Arc::clone(e))
    }

    fn touch(&self, e: &Entry) {
        let now = self.0.clock.fetch_add(1, Ordering::Relaxed);
        e.used_at.store(now, Ordering::Relaxed);
    }

    /// The entry for a version of the model with id: the loaded one, or
    /// the one that loads, begun here if need be. However many ask at
    /// once, one loads and the others wait. A load that fails is forgotten,
    /// so the next request tries again.
    fn get(
        &self,
        cancel: &Cancel,
        id: &str,
        version: &str,
        load: Loader<'_>,
        build: Build<'_>,
    ) -> Result<Arc<Entry>> {
        if let Some(e) = self.find(id, version) {
            return Ok(e);
        }
        cancel.check()?;
        let mut m = lock(&self.0.models);
        // It may have come in meanwhile.
        if let Some(e) = m.loaded.get(id).filter(|e| e.version == version) {
            self.touch(e);
            return Ok(Arc::clone(e));
        }
        if let Some(p) = m.pending.get(id).filter(|p| p.version == version) {
            let done = Arc::clone(&p.done);
            drop(m);
            return done.wait(cancel, |d| d.clone())?;
        }
        let mine = Arc::new(Pending {
            version: version.to_owned(),
            done: Arc::new(Watched::new(None)),
        });
        m.pending.insert(id.to_owned(), Arc::clone(&mine));
        drop(m);

        let got = self.load_now(id, version, load, build);
        let gone = self.install(id, &mine, &got);
        *mine.done.lock() = Some(got.clone());
        mine.done.ring();
        drop(gone);
        got
    }

    /// Loads a model on this thread.
    fn load_now(
        &self,
        id: &str,
        version: &str,
        load: Loader<'_>,
        build: Build<'_>,
    ) -> Result<Arc<Entry>> {
        // A file that makes the loader panic fails its own requests, not
        // the server.
        safe::run(
            || format!("loading model {id}"),
            || {
                let gate = lock(&self.0.gate).clone();
                if let Some(gate) = gate {
                    gate()?;
                }
                let map = load()?;
                let start = Instant::now();
                let (kind, model) = build(&map);
                if let Some(o) = self.0.shared.observer() {
                    o.observe_load(kind, start.elapsed(), model.is_err());
                }
                let e = Arc::new(Entry {
                    id: id.to_owned(),
                    version: version.to_owned(),
                    model: model?,
                    size: map.len() as u64,
                    used_at: AtomicU64::new(0),
                });
                self.touch(&e);
                Ok(e)
            },
        )
    }

    /// Makes what was loaded the version that answers for its model, and
    /// returns the models that go. One that another version overtook while
    /// it loaded, or that was forgotten, serves its requests and goes.
    fn install(&self, id: &str, mine: &Arc<Pending>, got: &Result<Arc<Entry>>) -> Vec<Arc<Entry>> {
        let mut m = lock(&self.0.models);
        if !m.pending.get(id).is_some_and(|p| Arc::ptr_eq(p, mine)) {
            return Vec::new();
        }
        m.pending.remove(id);
        let Ok(e) = got else {
            return Vec::new();
        };
        let mut gone: Vec<_> = m.unlist(id).into_iter().collect();
        m.used += e.size;
        m.loaded.insert(id.to_owned(), Arc::clone(e));
        gone.extend(m.trim());
        gone
    }
}

impl Models {
    /// Takes a loaded model out, for the caller to drop without the lock:
    /// it may be the last to hold gigabytes.
    fn unlist(&mut self, id: &str) -> Option<Arc<Entry>> {
        let e = self.loaded.remove(id)?;
        self.used = self.used.saturating_sub(e.size);
        Some(e)
    }

    /// Takes out what is over the limit.
    fn trim(&mut self) -> Vec<Arc<Entry>> {
        match self.limit {
            0 => Vec::new(),
            limit => self.shrink(limit),
        }
    }

    /// Takes out the least recently used models, but never the last, until
    /// at most keep bytes are left.
    fn shrink(&mut self, keep: u64) -> Vec<Arc<Entry>> {
        let mut gone = Vec::new();
        while self.used > keep && self.loaded.len() > 1 {
            let oldest = self
                .loaded
                .values()
                .min_by_key(|e| e.used_at.load(Ordering::Relaxed));
            let Some(id) = oldest.map(|e| e.id.clone()) else {
                break;
            };
            gone.extend(self.unlist(&id));
        }
        gone
    }
}

impl Entry {
    /// What answers rows of numbers with this model.
    fn rows(&self) -> Result<&Arc<Batcher>> {
        match &self.model {
            Loaded::Rows(b) => Ok(b),
            _ => bad_input("a language model writes text; send it a prompt"),
        }
    }
}

impl Error {
    /// The error of a run of model id.
    fn running(self, id: &str) -> Error {
        Error::Run {
            model: id.to_owned(),
            cause: Box::new(self),
        }
    }
}

/// Checks that input is one question for a model shaped by spec.
fn fits(spec: &Spec, input: &[f32]) -> Result<()> {
    let want = spec.size();
    if input.len() == want {
        return Ok(());
    }
    let (got, shape) = (input.len(), shape(&spec.input_shape));
    bad_input(format!("got {got} values, want {want} (shape {shape})"))
}

/// A shape: "[3 48 48]".
fn shape(dims: &[usize]) -> String {
    let dims: Vec<String> = dims.iter().map(ToString::to_string).collect();
    format!("[{}]", dims.join(" "))
}

#[cfg(test)]
mod tests;
