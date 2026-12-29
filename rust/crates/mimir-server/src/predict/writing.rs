// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! Language models write: `Generate`, `GenerateStream` and `Chat`, and
//! [`Asks::write`] for whatever else has one write, as internal/api's
//! generate.go has them.

use std::path::PathBuf;
use std::rc::Rc;
use std::time::{Duration, Instant};

use kakarot::{Code, Ctx, Error, Messages, Result};
use mimir_api::mimir::v1 as pb;
use mimir_runtime::stream::{pipe, Pen};
use mimir_runtime::{
    open_weights, Cache, Cancel, Generation, Helper, JsonShape, LanguageFiles, Message, Sampling,
    ROLE_ASSISTANT, ROLE_SYSTEM, ROLE_USER,
};
use mimir_store as tables;
use stormbreaker::driver::postgres::AsyncPgDb;

use super::ask::{low_memory, micros, too_big};
use super::finding::is_language;
use super::{Asker, Asks};
use crate::asking::{Shelved, Stopping};
use crate::auth::internal;
use crate::models::service::{caller, invalid, precondition};
use crate::models::store::{self, weights_path};
use crate::text::go_quote;

// Go's limits on a generation.
const DEFAULT_TOKENS: i32 = 128;
const MAX_TOKENS: i32 = 1024;
const MAX_TEMPERATURE: f64 = 2.0;
/// In bytes.
pub(crate) const MAX_PROMPT: usize = 64 << 10;
/// In characters.
const MAX_INSTRUCTIONS: usize = 8000;
const MAX_MESSAGES: usize = 200;

/// How many times smaller than the model a helper must be, for its
/// guesses to cost little beside the model's runs.
const HELPER_SIZE: i64 = 4;

/// How long the choice of a model's helper is kept before it is made
/// again, so new models are found.
pub(super) const HELPER_KEEP: Duration = Duration::from_secs(60);

/// What a language model is asked to write.
#[derive(Clone, Debug)]
pub enum Start {
    /// A text to continue.
    Prompt(String),
    /// A chat, oldest first, ending with the user's. A first system message
    /// is the instructions.
    Chat(Vec<Message>),
}

/// One request for a language model to write. Go's `Writing`.
#[derive(Clone, Debug)]
pub struct Writing {
    pub start: Start,
    /// The most tokens to write.
    pub max_tokens: i32,
    /// 0 always picks the likeliest next token; at most 2.
    pub temperature: f64,
    /// Makes a text with a temperature repeatable.
    pub seed: u64,
    /// Ends the text before the first of these the model writes.
    pub stop: Vec<String>,
    /// When set, makes the answer a JSON object of this shape.
    pub json: Option<JsonShape>,
}

/// What a language model wrote, and how long it took.
#[derive(Clone, Debug)]
pub struct Written {
    pub text: Generation,
    pub took: Duration,
}

/// A language model's files and their version: for a fine-tune, its
/// adapter on its base model, both of which its version follows. Go's
/// `languageFiles`.
#[derive(Clone, Debug)]
pub(super) struct Files {
    pub id: String,
    pub version: String,
    model: PathBuf,
    adapter: Option<PathBuf>,
    base_sha256: String,
}

impl Files {
    /// Those of a model of its own.
    fn own(data: &str, id: &str, sha256: &str) -> Files {
        Files {
            id: id.to_owned(),
            version: sha256.to_owned(),
            model: weights_path(data, id),
            adapter: None,
            base_sha256: String::new(),
        }
    }

    /// Does `work` with the files as the cache reads them.
    pub fn with<T>(&self, work: impl FnOnce(LanguageFiles<'_>) -> T) -> T {
        let model = || open_weights(&self.model);
        let adapter = || match &self.adapter {
            Some(path) => open_weights(path),
            None => Err(mimir_runtime::Error::Other("no adapter".to_owned())),
        };
        work(LanguageFiles {
            model: &model,
            adapter: self.adapter.is_some().then_some(&adapter),
            base_sha256: &self.base_sha256,
        })
    }
}

/// Checks a chat as Go's `checkChat` does.
pub(crate) fn check_chat(all: &[Message]) -> Result<()> {
    if all.last().is_none_or(|m| m.role != ROLE_USER) {
        return Err(invalid("A chat must end with a message from the user."));
    }
    if all.len() > MAX_MESSAGES {
        return Err(invalid(&format!(
            "A chat can have at most {MAX_MESSAGES} messages; start a new one."
        )));
    }
    for (i, m) in all.iter().enumerate() {
        if m.role == ROLE_SYSTEM && i != 0 {
            return Err(invalid("Only the first message can be the instructions."));
        }
        if ![ROLE_SYSTEM, ROLE_USER, ROLE_ASSISTANT].contains(&m.role.as_str()) {
            return Err(invalid(&format!(
                "A message's role is system, user or assistant, not {}.",
                go_quote(&m.role)
            )));
        }
    }
    let size: usize = all.iter().map(|m| m.content.len()).sum();
    if size > MAX_PROMPT {
        return Err(invalid(&format!(
            "The chat can be at most {} KB; start a new one.",
            MAX_PROMPT >> 10
        )));
    }
    Ok(())
}

/// Checks a request as Go's `Write` does.
fn check(w: &Writing) -> Result<()> {
    let nothing = || invalid("Write the start of a text for the model to continue.");
    match &w.start {
        Start::Prompt(p) if p.trim().is_empty() => return Err(nothing()),
        Start::Prompt(p) if p.len() > MAX_PROMPT => {
            let most = MAX_PROMPT >> 10;
            return Err(invalid(&format!("The prompt can be at most {most} KB.")));
        }
        Start::Prompt(_) => {}
        Start::Chat(all) if all.is_empty() => return Err(nothing()),
        Start::Chat(all) => check_chat(all)?,
    }
    if !(0..=MAX_TOKENS).contains(&w.max_tokens) {
        return Err(invalid(&format!(
            "max_tokens must be between 1 and {MAX_TOKENS}."
        )));
    }
    // Nor is one that isn't a number between them.
    if !(0.0..=MAX_TEMPERATURE).contains(&w.temperature) {
        return Err(invalid(&format!(
            "temperature must be between 0 and {MAX_TEMPERATURE}."
        )));
    }
    Ok(())
}

/// A request's settings, those it leaves out from the model's defaults:
/// the most tokens (0 for the default) and the temperature. Go's
/// `withDefaults`.
pub fn with_defaults(m: &tables::MlModel, max_tokens: i32, temperature: Option<f32>) -> (i32, f64) {
    let tokens = if max_tokens == 0 {
        m.max_tokens
    } else {
        max_tokens
    };
    (tokens, temperature.map_or(m.temperature, f64::from))
}

/// A request checked and ready for the model.
struct Job {
    writing: Writing,
    files: Files,
    helper: Option<Files>,
}

impl Job {
    /// Writes, telling the pen of each piece.
    fn run(
        &self,
        cache: &Cache,
        cancel: &Cancel,
        pen: Option<Pen>,
    ) -> mimir_runtime::Result<Generation> {
        let Some(h) = &self.helper else {
            return self.write(cache, cancel, pen, None);
        };
        h.with(|files| {
            let helper = Helper {
                id: &h.id,
                version: &h.version,
                files,
                guesses: 0,
            };
            self.write(cache, cancel, pen, Some(helper))
        })
    }

    fn write(
        &self,
        cache: &Cache,
        cancel: &Cancel,
        mut pen: Option<Pen>,
        helper_model: Option<Helper<'_>>,
    ) -> mimir_runtime::Result<Generation> {
        let (w, files) = (&self.writing, &self.files);
        let mut tell = pen.as_mut().map(|p| |piece: &str| p.write(piece));
        let mut how = Sampling {
            max_tokens: usize::try_from(w.max_tokens).unwrap_or(0),
            temperature: w.temperature,
            seed: w.seed,
            stop: w.stop.clone(),
            json: w.json.clone(),
            helper_model,
            ..Sampling::default()
        };
        if let Some(tell) = &mut tell {
            how.on_text = Some(tell);
        }
        files.with(|f| match &w.start {
            Start::Prompt(p) => cache.generate(cancel, &files.id, &files.version, f, p, how),
            Start::Chat(all) => cache.chat(cancel, &files.id, &files.version, f, all, how),
        })
    }
}

/// Why a language model didn't write, as the caller reads it.
fn unwritten(m: &tables::MlModel, chat: bool, e: mimir_runtime::Error) -> Error {
    use mimir_runtime::Error as E;
    match e.root() {
        E::TooLong { tokens, max } if chat => invalid(&format!(
            "This chat is {tokens} word pieces, more than {} can remember ({max}). Start a new chat, or shorten the instructions.",
            m.name
        )),
        E::BadInput(_) | E::TooLong { .. } => invalid(&format!("{}.", e.reason())),
        E::MemoryBudget(_) => too_big(&e),
        E::LowMemory(_) => low_memory(),
        E::Cancelled | E::DeadlineExceeded => Error::new(
            Code::CANCELED,
            "The request ended before the model finished writing.",
        ),
        _ => internal("write", e),
    }
}

impl Asks {
    /// Has language model `m` write: continue a text, or answer a chat. It
    /// is one [`language_model`](Asks::language_model) gave.
    pub async fn write(&self, by: Asker<'_>, m: &Shelved, w: Writing) -> Result<Written> {
        let start = Instant::now();
        let chat = matches!(w.start, Start::Chat(_));
        let job = self.job(by, m, w).await?;
        let done = self.blocking(move |cache, cancel| job.run(cache, cancel, None));
        let text = done.await.map_err(|e| unwritten(&m.row, chat, e))?;
        Ok(Written {
            text,
            took: start.elapsed(),
        })
    }

    /// As [`write`](Asks::write), telling `on_text` of the text as it is
    /// written; the pieces add up to all of it. While `on_text` waits, so
    /// does the model, once it is far enough ahead; when `on_text` fails or
    /// this is dropped, the model stops.
    pub async fn write_to(
        &self,
        by: Asker<'_>,
        m: &Shelved,
        w: Writing,
        mut on_text: impl AsyncFnMut(String) -> Result<()>,
    ) -> Result<Written> {
        let start = Instant::now();
        let chat = matches!(w.start, Start::Chat(_));
        let job = self.job(by, m, w).await?;
        let place = self.together.places.take().await;
        let stop = Stopping(Cancel::new());
        let (pen, mut reader) = pipe(&stop.0);
        let (cache, cancel) = (self.engine().cache().clone(), stop.0.clone());
        let work = kinetio::spawn_blocking(move || {
            let _place = place;
            job.run(&cache, &cancel, Some(pen))
        });
        while let Some(piece) = reader.next().await {
            on_text(piece).await?;
        }
        let text = work.await.map_err(|e| unwritten(&m.row, chat, e))?;
        Ok(Written {
            text,
            took: start.elapsed(),
        })
    }

    /// Checks a request, counts it, and finds what its model is made of.
    async fn job(&self, by: Asker<'_>, m: &Shelved, w: Writing) -> Result<Job> {
        check(&w)?;
        let db = self.db().await?;
        self.admit_asker(&db, by).await?;
        Ok(Job {
            writing: w,
            helper: self.helper(&db, &m.row).await,
            files: self.files_of(&db, &m.row).await?,
        })
    }

    /// Go's `languageFiles`.
    pub(super) async fn files_of(&self, db: &AsyncPgDb, m: &tables::MlModel) -> Result<Files> {
        let data = self.engine().data();
        let own = Files::own(data, &m.id, &m.sha256);
        if m.base_model_id.is_empty() {
            return Ok(own);
        }
        let Some(base) = self.shelf.get(db, &m.base_model_id).await? else {
            return Err(precondition(&format!(
                "The model {} was fine-tuned from is gone.",
                m.name
            )));
        };
        let base = &base.row;
        Ok(Files {
            version: format!("{}+{}", m.sha256, base.sha256),
            model: weights_path(data, &base.id),
            adapter: Some(own.model),
            base_sha256: base.sha256.clone(),
            id: own.id,
        })
    }

    /// The helper for model m to answer with, if helpers are used: the
    /// largest language model of its team that isn't a fine-tune and is
    /// much smaller. The cache checks it writes with the same tokens before
    /// using it.
    ///
    /// A helper guesses the next few tokens and the model checks them all
    /// in one run. That costs a GPU about as much as one token, and a
    /// processor about as much as writing them one at a time, so on
    /// processors helpers are used only when the server is told to. The
    /// answers are the same either way.
    async fn helper(&self, db: &AsyncPgDb, m: &tables::MlModel) -> Option<Files> {
        if !self.together.helpers || !m.base_model_id.is_empty() || m.size_bytes <= 0 {
            return None;
        }
        let team = m.team_id.as_deref().unwrap_or("");
        let chosen = self.helpers.get(&m.id, async || {
            let all = store::models(db, team).await?;
            let small = all.into_iter().filter(|o| {
                o.id != m.id
                    && o.base_model_id.is_empty()
                    && is_language(o)
                    && o.size_bytes > 0
                    && o.size_bytes.saturating_mul(HELPER_SIZE) <= m.size_bytes
            });
            // Of two as large, the first of the list.
            let largest = small.reduce(|a, b| if b.size_bytes > a.size_bytes { b } else { a });
            let data = self.engine().data();
            Ok(largest.map(|h| Files::own(data, &h.id, &h.sha256)))
        });
        chosen.await.ok()?.as_ref().clone()
    }

    /// Go's `Generate`.
    pub(super) async fn generate(
        self: &Rc<Self>,
        ctx: Ctx,
        req: pb::GenerateRequest,
    ) -> Result<pb::GenerateResponse> {
        let p = caller(&ctx)?;
        let m = self.language_model(p, &req.model_id).await?;
        let w = prompt(req.prompt, req.max_tokens, req.temperature, req.seed);
        let start = Instant::now();
        let w = self.write(Asker::Caller(&ctx, p), &m, w).await?;
        let g = w.text;
        Ok(pb::GenerateResponse {
            prompt_tokens: count(g.prompt_tokens),
            generated_tokens: count(g.generated_tokens),
            finished: g.finished,
            duration_micros: micros(start),
            text: g.text,
        })
    }

    /// Go's `GenerateStream`.
    pub(super) fn generate_stream(
        self: &Rc<Self>,
        ctx: Ctx,
        req: pb::GenerateStreamRequest,
    ) -> Messages<pb::GenerateStreamResponse> {
        let asks = self.clone();
        Messages::generate(async move |to| {
            let p = caller(&ctx)?;
            let m = asks.language_model(p, &req.model_id).await?;
            let w = prompt(req.prompt, req.max_tokens, req.temperature, req.seed);
            let send = async |text: String| {
                to.send(pb::GenerateStreamResponse {
                    text,
                    ..pb::GenerateStreamResponse::default()
                })
                .await;
                Ok(())
            };
            let by = Asker::Caller(&ctx, p);
            let w = asks.write_to(by, &m, w, send).await?;
            let g = w.text;
            to.send(pb::GenerateStreamResponse {
                done: true,
                prompt_tokens: count(g.prompt_tokens),
                generated_tokens: count(g.generated_tokens),
                finished: g.finished,
                duration_micros: duration_micros(w.took),
                context_tokens: count(g.context),
                ..pb::GenerateStreamResponse::default()
            })
            .await;
            Ok(())
        })
    }

    /// Go's `Chat`.
    pub(super) fn chat(
        self: &Rc<Self>,
        ctx: Ctx,
        req: pb::ChatRequest,
    ) -> Messages<pb::ChatResponse> {
        let asks = self.clone();
        Messages::generate(async move |to| {
            let p = caller(&ctx)?;
            let m = asks.language_model(p, &req.model_id).await?;
            let w = chat_of(&m.row, req)?;
            let send = async |text: String| {
                to.send(pb::ChatResponse {
                    text,
                    ..pb::ChatResponse::default()
                })
                .await;
                Ok(())
            };
            let by = Asker::Caller(&ctx, p);
            let w = asks.write_to(by, &m, w, send).await?;
            let g = w.text;
            to.send(pb::ChatResponse {
                done: true,
                prompt_tokens: count(g.prompt_tokens),
                generated_tokens: count(g.generated_tokens),
                finished: g.finished,
                duration_micros: duration_micros(w.took),
                context_tokens: count(g.context),
                ..pb::ChatResponse::default()
            })
            .await;
            Ok(())
        })
    }
}

/// What `Generate` asks: a text to continue.
fn prompt(prompt: String, max_tokens: i32, temperature: f32, seed: u64) -> Writing {
    Writing {
        start: Start::Prompt(prompt),
        max_tokens: if max_tokens == 0 {
            DEFAULT_TOKENS
        } else {
            max_tokens
        },
        temperature: f64::from(temperature),
        seed,
        stop: Vec::new(),
        json: None,
    }
}

/// What `Chat` asks: the messages after the model's instructions, or those
/// sent in their place.
fn chat_of(m: &tables::MlModel, req: pb::ChatRequest) -> Result<Writing> {
    let instructions = req.instructions.unwrap_or_else(|| m.instructions.clone());
    if instructions.chars().count() > MAX_INSTRUCTIONS {
        return Err(invalid(&format!(
            "Instructions can be at most {MAX_INSTRUCTIONS} characters."
        )));
    }
    let mut all = Vec::with_capacity(req.messages.len().saturating_add(1));
    if !instructions.trim().is_empty() {
        all.push(Message::new(ROLE_SYSTEM, instructions));
    }
    for c in req.messages {
        if c.role == ROLE_SYSTEM {
            let why = "Send the instructions in instructions, not as a message.";
            return Err(invalid(why));
        }
        all.push(Message::new(c.role, c.content));
    }
    let (max_tokens, temperature) = with_defaults(m, req.max_tokens, req.temperature);
    Ok(Writing {
        start: Start::Chat(all),
        max_tokens,
        temperature,
        seed: req.seed,
        stop: Vec::new(),
        json: None,
    })
}

fn count(n: usize) -> i32 {
    i32::try_from(n).unwrap_or(i32::MAX)
}

pub(crate) fn duration_micros(d: Duration) -> i64 {
    i64::try_from(d.as_micros()).unwrap_or(i64::MAX)
}
