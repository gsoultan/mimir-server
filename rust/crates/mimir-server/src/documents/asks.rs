// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! What documents ask the models for: embeddings of passages and photos,
//! and what is said in a recording.
//!
//! The runtime's work blocks, so it is done on another thread, which is told
//! to stop once nobody waits for it any more.

use std::sync::Arc;
use std::time::{Duration, Instant};

use kakarot::{Code, Error, Result};
use mimir_docs::Said;
use mimir_runtime::{open_weights, Cache, Cancel, Hearing, LanguageFiles, Photo, Purpose};
use stormbreaker::driver::postgres::AsyncPgDb;

use super::service::{EMBEDDINGS, MATCHES, TRANSCRIPT};
use crate::asking::{Engine, Ready, Shelf, Shelved};
use crate::auth::{failed_precondition, internal, rate_limited};
use crate::files::aside;

type Asked<T> = std::result::Result<T, mimir_runtime::Error>;

/// Tells the work to stop once whoever waits for it is gone.
struct Asking(Cancel);

impl Drop for Asking {
    fn drop(&mut self) {
        self.0.cancel();
    }
}

/// Does `work` with the loaded models on a thread that may block, for at
/// most `within`.
pub async fn with_models<T: Send + 'static>(
    engine: &Engine,
    within: Duration,
    work: impl FnOnce(&Cache, &Cancel) -> Asked<T> + Send + 'static,
) -> Asked<T> {
    let asking = Asking(Cancel::until(Instant::now() + within));
    let (engine, cancel) = (engine.clone(), asking.0.clone());
    aside(move || work(engine.cache(), &cancel)).await
}

/// The model ready to be asked, or why it isn't: Go's `checkMedia`.
pub fn media<'a>(m: &'a Shelved, want: &str, local: bool) -> Result<&'a Ready> {
    let ready = m.ready.as_deref().filter(|r| r.kind.answers == want);
    let Some(ready) = ready else {
        let what = match want {
            TRANSCRIPT => "a speech to text model",
            MATCHES => "a photo search model",
            _ => "",
        };
        return Err(Error::new(
            Code::INVALID,
            format!("{} isn't {what}.", m.row.name),
        ));
    };
    if !local {
        return Err(Error::new(Code::UNAVAILABLE, format!("{} models run on the console itself, and this server leaves running models to workers. Start it as standalone to use them.", ready.kind.title)));
    }
    Ok(ready)
}

/// Embeddings of texts from an embedding model or a language model. Go's
/// `Embed`, for texts already checked.
pub async fn embed(
    db: &AsyncPgDb,
    shelf: &Shelf,
    m: &Shelved,
    texts: Arc<[String]>,
    purpose: Purpose,
    within: Duration,
) -> Result<Vec<Vec<f32>>> {
    let gone = || {
        Error::new(
            failed_precondition(),
            format!("The model {} was fine-tuned from is gone.", m.row.name),
        )
    };
    let Some(ready) = m.ready.as_deref().cloned() else {
        return Err(internal("embed", "the model's type is gone"));
    };
    let base = if m.row.base_model_id.is_empty() {
        None
    } else {
        let base = shelf.get(db, &m.row.base_model_id).await?;
        Some(
            base.and_then(|b| b.ready.as_deref().cloned())
                .ok_or_else(gone)?,
        )
    };
    let done = with_models(shelf.engine(), within, move |cache, cancel| {
        let texts: Vec<&str> = texts.iter().map(String::as_str).collect();
        let own = || open_weights(&ready.file);
        let Some(base) = &base else {
            return if ready.kind.answers == EMBEDDINGS {
                cache.embed_texts(cancel, &ready.key, &ready.weights, &own, &texts, purpose)
            } else {
                let files = LanguageFiles {
                    model: &own,
                    adapter: None,
                    base_sha256: "",
                };
                cache.embed(cancel, &ready.key, &ready.weights, files, &texts)
            };
        };
        let under = || open_weights(&base.file);
        let files = LanguageFiles {
            model: &under,
            adapter: Some(&own),
            base_sha256: &base.weights,
        };
        let version = format!("{}+{}", ready.weights, base.weights);
        cache.embed(cancel, &ready.key, &version, files, &texts)
    });
    let (vectors, _) = done.await.map_err(|e| refused(&e, false))?;
    Ok(vectors)
}

/// What is said in a recording, stretch by stretch. Go's `Listen`.
pub async fn listen(
    engine: &Engine,
    m: &Ready,
    recording: Vec<u8>,
    within: Duration,
) -> Result<Vec<Said>> {
    let m = m.clone();
    let done = with_models(engine, within, move |cache, cancel| {
        let file = || open_weights(&m.file);
        let how = Hearing::default();
        cache.transcribe(cancel, &m.key, &m.weights, &file, &recording, how)
    });
    let heard = done.await.map_err(|e| refused(&e, true))?;
    let seconds = heard.seconds;
    let said = heard.segments.into_iter().map(|s| Said {
        start: s.start,
        end: s.end.min(seconds),
        text: s.text,
    });
    Ok(said.collect())
}

/// The embedding of one photo.
pub async fn look(engine: &Engine, m: &Ready, photo: Photo, within: Duration) -> Result<Vec<f32>> {
    let m = m.clone();
    let done = with_models(engine, within, move |cache, cancel| {
        let file = || open_weights(&m.file);
        let photos = cache.photo_model(cancel, &m.key, &m.weights, &file)?;
        photos.embed_images(cancel, &[photo])
    });
    let mut one = done.await.map_err(|e| refused(&e, true))?;
    one.pop()
        .ok_or_else(|| internal("embed photo", "no embedding"))
}

/// Why a model gave nothing, as people are told: Go's `mediaError`, and
/// what its `Embed` says, which leaves the first letter as it is.
pub fn refused(e: &mimir_runtime::Error, capital: bool) -> Error {
    if e.is_bad_input() {
        let mut why = e.reason();
        if capital {
            why = upper(&why);
        }
        return Error::new(Code::INVALID, format!("{why}."));
    }
    if e.is_too_big() {
        return Error::new(
            rate_limited(),
            format!("This model needs more memory than the server may give it: {e}"),
        );
    }
    if e.is_cancelled() {
        return Error::new(
            Code::CANCELED,
            "The request ended before the model finished.",
        );
    }
    if matches!(e.root(), mimir_runtime::Error::LowMemory(_)) {
        return Error::new(Code::UNAVAILABLE, "The server is low on memory right now and isn't loading more models. Models already loaded keep answering; try this one again in a minute.");
    }
    internal("request failed", e)
}

/// Its first letter as a capital.
fn upper(s: &str) -> String {
    let mut rest = s.chars();
    match rest.next() {
        Some(c) => c.to_uppercase().chain(rest).collect(),
        None => String::new(),
    }
}
