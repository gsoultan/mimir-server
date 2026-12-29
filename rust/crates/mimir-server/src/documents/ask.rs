// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! Answering questions from a collection's documents: `Ask`, and what the
//! OpenAI-compatible API and other apps answer with (`Ground` and
//! `WriteGrounded` in internal/api's documents.go).

use std::fmt::Write as _;
use std::rc::Rc;

use kakarot::{Code, Ctx, Error, Messages, Result};
use mimir_api::mimir::v1 as pb;
use mimir_runtime::{Message, ROLE_SYSTEM, ROLE_USER};
use mimir_store as tables;

use super::library::Library;
use super::search::{count, gone};
use super::service::{api_name, caller, invalid, seen_collection};
use super::store::{self, PHOTOS};
use crate::asking::Shelved;
use crate::auth::{failed_precondition, Principal};
use crate::predict::writing::{
    check_chat, duration_micros, with_defaults, Start, Writing, Written,
};
use crate::predict::Asker;

/// How many passages a question is answered from when it doesn't say, and
/// at most.
pub const DEFAULT_SOURCES: usize = 5;
const MOST_SOURCES: usize = 10;
/// How many of the chat's last messages the model reads besides the
/// question: Go's `askHistory`.
const HISTORY: usize = 6;
/// A question shorter than this, in characters, is searched with the one
/// before it.
const SHORT: usize = 60;

/// Told to every model that answers from documents, after the instructions.
const GROUND_RULES: &str = "Answer the question from the numbered sources below. Cite the sources you use, as [1], [2] and so on, right after what they support. If the sources don't hold the answer, say you couldn't find it in the documents; don't make up an answer.";

/// A question ready to be answered from a collection: the language model,
/// the chat, and the passages found for it, best first.
pub struct Grounding {
    pub collection: tables::Collection,
    pub model: Rc<Shelved>,
    pub instructions: String,
    pub chat: Vec<Message>,
    pub sources: Vec<pb::Passage>,
}

impl Grounding {
    /// The chat to send the language model with these sources: the
    /// instructions, the ground rules and the sources first.
    pub fn messages(&self, sources: &[pb::Passage]) -> Vec<Message> {
        let mut all = Vec::with_capacity(self.chat.len() + 1);
        all.push(Message::new(ROLE_SYSTEM, self.system(sources)));
        all.extend(self.chat.iter().cloned());
        all
    }

    fn system(&self, sources: &[pb::Passage]) -> String {
        let mut out = String::new();
        if !self.instructions.is_empty() {
            out.push_str(&self.instructions);
            out.push_str("\n\n");
        }
        out.push_str(GROUND_RULES);
        out.push_str("\n\nSources:");
        if sources.is_empty() {
            out.push_str("\n(none were found)");
        }
        for (i, p) in (1..).zip(sources) {
            let name = &p.document_name;
            // Writing to a string never fails.
            let _ = if p.end_seconds > 0.0 {
                let at = clock(p.start_seconds);
                write!(out, "\n\n[{i}] Said in {name} at {at}:\n{}", p.text)
            } else {
                write!(out, "\n\n[{i}] From {name}:\n{}", p.text)
            };
        }
        out
    }
}

/// Seconds as m:ss, or h:mm:ss from an hour.
fn clock(seconds: f64) -> String {
    let t = seconds as i64;
    let (hours, minutes, seconds) = (t / 3600, t / 60 % 60, t % 60);
    if hours > 0 {
        format!("{hours}:{minutes:02}:{seconds:02}")
    } else {
        format!("{}:{seconds:02}", t / 60)
    }
}

/// The last messages of a chat that ends with a question, starting with one
/// from the user.
fn recent(mut chat: Vec<Message>) -> Vec<Message> {
    let early = chat.len().saturating_sub(HISTORY + 1);
    chat.drain(..early);
    if chat.first().is_some_and(|m| m.role != ROLE_USER) {
        chat.remove(0);
    }
    chat
}

/// What to search for to answer the chat's last question. A short follow-up
/// ("and for children?") is searched with the question before it, which
/// says what it is about.
fn searched(chat: &[Message]) -> String {
    let Some((last, before)) = chat.split_last() else {
        return String::new();
    };
    if last.content.chars().count() < SHORT {
        if let Some(m) = before.iter().rev().find(|m| m.role == ROLE_USER) {
            return format!("{}\n{}", m.content, last.content);
        }
    }
    last.content.clone()
}

/// Whether a chat was refused for being too long for the model.
fn too_long(e: &Error) -> bool {
    e.code == Code::INVALID && e.message.contains("word pieces")
}

impl Library {
    /// Finds the passages of collection `c` that answer the last question of
    /// `chat`, for its language model to answer from. `extra` are
    /// instructions to add to the collection's, such as an app's. Go's
    /// `Ground`.
    pub async fn ground(
        &self,
        ctx: &Ctx,
        p: &Principal,
        c: tables::Collection,
        chat: Vec<Message>,
        extra: &str,
        n: usize,
    ) -> Result<Grounding> {
        if c.kind == PHOTOS {
            return Err(Error::new(
                failed_precondition(),
                format!(
                    "{} holds photos: search it by words instead of asking it.",
                    c.name
                ),
            ));
        }
        check_chat(&chat)?;
        if chat.iter().any(|m| m.role == ROLE_SYSTEM) {
            return Err(invalid(
                "Only the user and the assistant speak in a chat with documents.",
            ));
        }
        self.asks.embedding_model(p, &c.embedding_model_id).await?;
        let model = self.asks.language_model(p, &c.language_model_id).await;
        let model = model.map_err(|e| {
            gone(e, || format!("The language model that answers for {} is gone; choose another in its settings.", c.name))
        })?;
        let chat = recent(chat);
        let sources = self.find(ctx, p, &c, &searched(&chat), n).await?;
        let mut instructions = if c.instructions.is_empty() {
            model.row.instructions.clone()
        } else {
            c.instructions.clone()
        };
        if !extra.trim().is_empty() {
            instructions = format!("{instructions}\n\n{extra}").trim().to_owned();
        }
        Ok(Grounding {
            collection: c,
            model,
            instructions,
            chat,
            sources,
        })
    }

    /// Has the language model answer from the sources, with fewer of them
    /// when the question is too long for it with all, and gives the answer
    /// and how many of the sources it was given. `w` says how to write; what
    /// comes from `g`. Go's `WriteGrounded`.
    pub async fn write_grounded(
        &self,
        by: Asker<'_>,
        g: &Grounding,
        w: Writing,
    ) -> Result<(Written, usize)> {
        let write = async |w: Writing, _: &[pb::Passage]| self.asks.write(by, &g.model, w).await;
        with_fewer(g, w, write).await
    }

    /// As [`write_grounded`](Library::write_grounded), telling `on_text` of
    /// the text as it is written, with the sources it was given.
    pub async fn write_grounded_to(
        &self,
        by: Asker<'_>,
        g: &Grounding,
        w: Writing,
        mut on_text: impl AsyncFnMut(String, &[pb::Passage]) -> Result<()>,
    ) -> Result<(Written, usize)> {
        let write = async |w: Writing, sources: &[pb::Passage]| {
            let tell = async |text: String| on_text(text, sources).await;
            self.asks.write_to(by, &g.model, w, tell).await
        };
        with_fewer(g, w, write).await
    }

    /// The collections the caller may ask: those of documents whose models
    /// they may use. Go's `Collections`.
    pub async fn collections(&self, p: &Principal) -> Result<Vec<tables::Collection>> {
        let mut all = store::list_collections(&self.docs.db().await?, p.team()).await?;
        all.retain(|c| {
            c.kind != PHOTOS
                && p.access.allows(&c.embedding_model_id)
                && p.access.allows(&c.language_model_id)
        });
        Ok(all)
    }

    /// The collection apps call `name` in the OpenAI-compatible API. Go's
    /// `CollectionByAPIName`.
    pub async fn collection_by_api_name(
        &self,
        p: &Principal,
        name: &str,
    ) -> Result<tables::Collection> {
        let mut found = self.collections(p).await?;
        found.retain(|c| api_name(&c.name) == name);
        match (found.pop(), found.is_empty()) {
            (Some(c), true) => Ok(c),
            (Some(_), false) => Err(invalid(&format!(
                "Several collections are called {name}; rename one."
            ))),
            (None, _) => Err(Error::new(
                Code::NOT_FOUND,
                format!(
                    "There's no language model or collection called {name} that this key may use."
                ),
            )),
        }
    }

    /// Go's `Ask`: the sources go out with the first text, once the model
    /// has taken the question, since one too long with all of them is asked
    /// again with fewer.
    pub(super) fn ask(self: &Rc<Self>, ctx: Ctx, req: pb::AskRequest) -> Messages<pb::AskResponse> {
        let library = self.clone();
        Messages::generate(async move |to| {
            let p = caller(&ctx)?;
            let (g, w) = library.asked(&ctx, p, req).await?;
            let mut sent = false;
            let tell = async |text: String, sources: &[pb::Passage]| {
                let sources = if sent { Vec::new() } else { sources.to_vec() };
                sent = true;
                to.send(pb::AskResponse {
                    sources,
                    text,
                    ..Default::default()
                })
                .await;
                Ok(())
            };
            let by = Asker::Caller(&ctx, p);
            let (written, used) = library.write_grounded_to(by, &g, w, tell).await?;
            if !sent {
                to.send(pb::AskResponse {
                    sources: g.sources.into_iter().take(used).collect(),
                    ..Default::default()
                })
                .await;
            }
            let tokens = |n: usize| i32::try_from(n).unwrap_or(i32::MAX);
            to.send(pb::AskResponse {
                done: true,
                prompt_tokens: tokens(written.text.prompt_tokens),
                generated_tokens: tokens(written.text.generated_tokens),
                finished: written.text.finished,
                duration_micros: duration_micros(written.took),
                ..Default::default()
            })
            .await;
            Ok(())
        })
    }

    /// What `Ask` is asked, with the passages found for it, and how to write
    /// the answer.
    async fn asked(
        &self,
        ctx: &Ctx,
        p: &Principal,
        req: pb::AskRequest,
    ) -> Result<(Grounding, Writing)> {
        let c = seen_collection(&self.docs.db().await?, p, &req.collection_id).await?;
        let Some(n) = count(req.sources, MOST_SOURCES, DEFAULT_SOURCES) else {
            return Err(invalid(&format!(
                "sources must be between 1 and {MOST_SOURCES}."
            )));
        };
        if req.messages.iter().any(|m| m.role == ROLE_SYSTEM) {
            return Err(invalid(
                "Give a collection its instructions in its settings, not as a message.",
            ));
        }
        let chat = req.messages.into_iter();
        let chat = chat.map(|m| Message::new(m.role, m.content)).collect();
        let g = self.ground(ctx, p, c, chat, "", n).await?;
        let (max_tokens, temperature) =
            with_defaults(&g.model.row, req.max_tokens, req.temperature);
        let w = Writing {
            start: Start::Chat(Vec::new()),
            max_tokens,
            temperature,
            seed: 0,
            stop: Vec::new(),
            json: None,
        };
        Ok((g, w))
    }
}

/// Has `write` answer from all the sources, then from half as many while the
/// question is too long with them.
async fn with_fewer(
    g: &Grounding,
    w: Writing,
    mut write: impl AsyncFnMut(Writing, &[pb::Passage]) -> Result<Written>,
) -> Result<(Written, usize)> {
    let mut sources = g.sources.as_slice();
    loop {
        let w = Writing {
            start: Start::Chat(g.messages(sources)),
            ..w.clone()
        };
        match write(w, sources).await {
            Err(e) if sources.len() > 1 && too_long(&e) => {
                sources = sources.get(..sources.len() / 2).unwrap_or_default();
            }
            done => return done.map(|w| (w, sources.len())),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn chat(all: &[(&str, &str)]) -> Vec<Message> {
        all.iter().map(|(r, c)| Message::new(*r, *c)).collect()
    }

    fn texts(all: &[Message]) -> Vec<&str> {
        all.iter().map(|m| m.content.as_str()).collect()
    }

    #[test]
    fn times_read_as_go_writes_them() {
        for (seconds, want) in [
            (0.0, "0:00"),
            (59.9, "0:59"),
            (61.0, "1:01"),
            (3599.0, "59:59"),
            (3600.0, "1:00:00"),
            (36_725.5, "10:12:05"),
        ] {
            assert_eq!(clock(seconds), want);
        }
    }

    #[test]
    fn the_model_reads_the_last_of_a_long_chat() {
        let short = chat(&[("user", "a"), ("assistant", "b"), ("user", "c")]);
        assert_eq!(texts(&recent(short)), ["a", "b", "c"]);
        let turns = ["user", "assistant"].into_iter().cycle();
        let all = ["a", "b", "c", "d", "e", "f", "g", "h", "i"];
        let long: Vec<_> = turns.zip(all).collect();
        assert_eq!(texts(&recent(chat(&long))), all[2..]);
        // One that would start with an answer starts after it.
        assert_eq!(texts(&recent(chat(&long[1..]))), all[2..]);
        assert_eq!(texts(&recent(chat(&long[..8]))), all[2..8]);
        assert!(recent(Vec::new()).is_empty());
    }

    #[test]
    fn a_short_follow_up_is_searched_with_the_question_before() {
        let before = [("user", "Tell me about lamps"), ("assistant", "They shine")];
        let with = |last: &str| {
            let mut all = before.to_vec();
            all.push(("user", last));
            searched(&chat(&all))
        };
        assert_eq!(with("and kettles?"), "Tell me about lamps\nand kettles?");
        let long = "é".repeat(SHORT);
        assert_eq!(with(&long), long);
        assert_eq!(searched(&chat(&[("user", "and?")])), "and?");
        assert_eq!(searched(&[]), "");
    }
}
