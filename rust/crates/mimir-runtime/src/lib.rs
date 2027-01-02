// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! Keeps mimir-server's models in memory and answers with them.
//!
//! Everything the server asks of a trained or converted model goes through
//! here: rows of numbers ([`Cache::predict`], [`Cache::ask`]), text to go on
//! with ([`Cache::generate`], [`Cache::chat`]), texts to embed or rank
//! ([`Cache::embed`], [`Cache::embed_texts`], [`Cache::rank`]), recordings
//! ([`Cache::transcribe`]) and photos ([`Cache::match_photos`]). The
//! [`convert`] module turns models from elsewhere into the server's own
//! format.
//!
//! The crate knows no async runtime. Its types are `Send` and `Sync` and its
//! calls block, so a server makes them on threads that may block, such as
//! those of `mimir_os::cpus::aside`. Only [`Cache::ask`] doesn't block:
//! it hands a question to the crate's own threads and returns a future. A
//! [`Cancel`] stops a call whose asker has gone, and [`stream::pipe`]
//! carries an answer from the thread that writes it to a task that sends it
//! on.
//!
//! # What limits memory
//!
//! - The models: the cache's limit in bytes ([`Cache::set_limit`]), counted
//!   by the files' sizes. The least recently used go first; the one loaded
//!   last always stays. [`Cache::shed`] frees some at once, and a
//!   [`Gate`] refuses loads while memory is short.
//! - What a model works with: the compute budget
//!   ([`set_compute_budget`]), which language models and files run by their
//!   graph keep to. A language model holds a cache for each conversation it
//!   writes at once, at most four, or as many as the file has slots, each as
//!   long as the model's context; those of a fine-tune are as long as the
//!   conversation, from 512 tokens on. All of it is counted before it is
//!   taken. When it doesn't fit, what is only kept for the next turn of a
//!   chat or the next run goes, of any model and the least recently used
//!   first, and then the conversation waits for others to end. Those that
//!   fit go on meanwhile, but not past one that has waited for a minute.
//!   One that never fits is refused at once. While memory is short little is
//!   kept ([`set_memory_short`]). The work of text encoders, speech and
//!   photo models isn't counted; they do one thing at a time each.
//! - Questions that wait: 256 MiB of rows; past that they fail with
//!   [`Error::LowMemory`]. Whoever waits for a language model waits on the
//!   thread that asked, so the threads the server gives limit those.
//! - Uploads: a recording as it was sent, and about 4 MB for the window of it
//!   that the model hears next, however long it is ([`MAX_RECORDING`] at
//!   most); and what [`convert`] says of itself.
//!
//! # What limits threads
//!
//! Work runs on the thread that asks for it. Besides those there are, for
//! questions asked without blocking, at most as many runners as the machine
//! has processors, which end when idle for ten seconds, and a thread for
//! each loaded language model that splits texts into tokens and otherwise
//! sleeps. ferrostat spreads the arithmetic of a run over threads it keeps
//! for that, as many as the machine has processors. As many work for some
//! milliseconds on each window of a recording whose rate isn't the model's.
//!
//! # When something breaks
//!
//! A panic ends only the piece of work it happens in
//! ([`Error::Panicked`]); the model it happened in is made anew. A wait
//! ends when its [`Cancel`] says so, and a run of a model, which can't be
//! stopped midway, is kept short: 64 tokens of a prompt, one token of an
//! answer, 30 seconds of a recording.

mod answer;
mod batch;
mod budget;
mod cache;
mod cancel;
pub mod convert;
mod encoder;
mod error;
mod file;
mod language;
mod media;
mod mp3;
mod recording;
mod safe;
pub mod stream;
mod turn;

pub use answer::{found, Answer, Cutoff, Found, Guess};
pub use batch::{set_default_batching, Batching, Observer, Reply};
pub use budget::{
    compute_budget, compute_budget_at, compute_in_use, kept_for_later, let_go_of_kept,
    memory_short, set_compute_budget, set_compute_budget_at, set_memory_short,
};
pub use cache::{in_memory, mapped, open_weights, Cache, Gate, Helper, LanguageFiles, Loader};
pub use cancel::Cancel;
pub use encoder::{encoder_kind, Purpose, TextEncoder};
pub use error::{Error, Result};
pub use ferrostat::map::Map;
pub use file::{build, ModelFile, LABELS_KEY};
pub use language::{
    is_language_model, plain_chat, Generation, JsonShape, LanguageModel, Learned, Message, OnText,
    Sampling, MAX_EMBED_TOKENS, ROLE_ASSISTANT, ROLE_SYSTEM, ROLE_USER,
};
pub use media::{
    media_kind, read_recording, Heard, Hearing, Matched, Photo, Photos, Segment, Speech,
    MAX_RECORDING,
};
pub use safe::panics;
