// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! One question, answered in steps: the language model picks a tool, writes
//! its arguments and reads what it gave, until it answers.

use std::collections::HashMap;

use kakarot::{Ctx, Error, Result};
use mimir_runtime::{JsonShape, Message, ROLE_ASSISTANT, ROLE_SYSTEM, ROLE_USER};
use serde::Deserialize;
use serde_json::value::RawValue;

use super::prompt::{self, Known, NONE};
use super::table::Table;
use super::{invalid, AskData, Asked, Event, Lines, Step};
use crate::asking::Shelved;
use crate::auth::{forbidden, internal, principal};
use crate::log;
use crate::mcp::tools::{named, Info};
use crate::openai::json::compact_safe;
use crate::predict::writing::{Start, Writing};
use crate::predict::Asker;

/// The most tools one question uses.
const MAX_STEPS: usize = 6;
/// The longest step the model writes, in tokens.
const STEP_TOKENS: i32 = 512;

const LIST: &str = "list_models";

/// What the model writes first each time: the tool to use next, or none to
/// answer. The tool's arguments it writes next, in their shape.
#[derive(Default, Deserialize)]
struct Choice {
    #[serde(default)]
    tool: String,
}

#[derive(Default, Deserialize)]
struct Answer {
    #[serde(default)]
    answer: String,
}

/// One question being answered.
struct Thinking<'a> {
    to: &'a AskData,
    ctx: &'a Ctx,
    model: &'a Shelved,
    chat: Vec<Message>,
    /// The rows found last.
    table: Option<Table>,
}

impl AskData {
    /// Answers a question with the language model, sending each step and
    /// then the answer.
    pub(super) async fn ask(
        &self,
        ctx: &Ctx,
        model: &Shelved,
        asked: Asked,
        lines: &mut Lines,
    ) -> Result<()> {
        // The model starts knowing what there is, rather than spending a
        // step on finding out.
        let listed = self.tools.call(ctx, LIST, "{}").await;
        let listed = listed.unwrap_or_else(|| Err("There is nothing to ask.".to_owned()));
        let listed = listed.map_err(invalid)?;
        let arguments = no_arguments()?;
        let step = Step {
            tool: LIST,
            title: "Look at your models and data",
            arguments: &arguments,
            failed: false,
            result: &listed.text,
        };
        lines.send(one(step)).await?;

        let known = Known::read(listed.json.get());
        let tools = known.tools();
        let system = prompt::instructions(&tools, listed.json.get());
        let mut chat = vec![Message::new(ROLE_SYSTEM, system)];
        chat.extend(
            asked
                .turns
                .into_iter()
                .map(|t| Message::new(t.role, t.content)),
        );
        chat.push(Message::new(ROLE_USER, asked.question));
        let thinking = Thinking {
            to: self,
            ctx,
            model,
            chat,
            table: None,
        };
        thinking.through(&known, &tools, lines).await
    }
}

impl Thinking<'_> {
    async fn through(
        mut self,
        known: &Known,
        tools: &[&'static Info],
        lines: &mut Lines,
    ) -> Result<()> {
        let mut pick = prompt::choice(tools);
        // The calls made, and how they went.
        let mut made: HashMap<String, &str> = HashMap::new();
        let mut steps = 0;
        loop {
            if steps == MAX_STEPS {
                // Out of steps: answer from what it has.
                pick = prompt::choice(&[]);
                self.says(r#"Answer now from what the tools gave: write {"tool": "none"}."#);
            }
            let Some(text) = self.writes(&pick).await? else {
                return self.unfinished(lines).await;
            };
            let choice: Choice = serde_json::from_str(&text).unwrap_or_default();
            self.chat.push(Message::new(ROLE_ASSISTANT, text));
            let used = named(&choice.tool).filter(|_| choice.tool != NONE);
            let Some(tool) = used.filter(|_| steps < MAX_STEPS) else {
                return self.answers(lines).await;
            };
            let name = tool.name;
            self.says(&format!(
                "Now write the arguments for {name} as one JSON object."
            ));
            let Some(args) = self.writes(&known.arguments(tool)).await? else {
                return self.unfinished(lines).await;
            };
            self.chat.push(Message::new(ROLE_ASSISTANT, args.as_str()));
            steps += 1;
            let call = format!("{name}{args}");
            if let Some(how) = made.get(&call) {
                // The same call again gives the same answer: say so, and
                // have the model answer from it next.
                self.says(&format!(
                    "You already made this call; it gave the result above ({how}). Answer now."
                ));
                steps = MAX_STEPS;
                continue;
            }
            let worked = self.uses(tool, &args, lines).await?;
            made.insert(call, if worked { "it worked" } else { "it failed" });
        }
    }

    /// Runs a tool, shows the person the step and tells the model what it
    /// gave; whether it worked.
    async fn uses(&mut self, tool: &Info, args: &str, lines: &mut Lines) -> Result<bool> {
        let gave = self.to.tools.call(self.ctx, tool.name, args).await;
        let gave = gave.unwrap_or_else(|| Err("There's no such tool.".to_owned()));
        // On one line, whatever space the model put between them: each step
        // is a line of its own.
        let arguments = match RawValue::from_string(compact_safe(args)) {
            Ok(arguments) => arguments,
            Err(_) => no_arguments()?,
        };
        let (shown, told) = match &gave {
            Ok(out) => {
                if let Some(found) = &out.found {
                    self.table = Some(Table::of(found));
                }
                (&out.text, prompt::result(tool.name, Ok(out.json.get())))
            }
            Err(why) => (why, prompt::result(tool.name, Err(why))),
        };
        let step = Step {
            tool: tool.name,
            title: tool.title,
            arguments: &arguments,
            failed: gave.is_err(),
            result: shown,
        };
        lines.send(one(step)).await?;
        self.says(&told);
        Ok(gave.is_ok())
    }

    /// Has the model give its answer, and sends it.
    async fn answers(mut self, lines: &mut Lines) -> Result<()> {
        self.says(
            r#"Now write your answer for the user in a few plain sentences, as {"answer": "..."}."#,
        );
        let Some(text) = self.writes(&prompt::answer()).await? else {
            return self.unfinished(lines).await;
        };
        let said: Answer = serde_json::from_str(&text).unwrap_or_default();
        let answer = said.answer.trim();
        if answer.is_empty() {
            return Err(invalid(format!("{} couldn't answer this from your data. Try asking more simply, or a bigger model.", self.model.row.name)));
        }
        lines.send(last(answer, self.table)).await
    }

    /// Turns a step the model didn't finish into the table it has found so
    /// far, or a plain error when it has none.
    async fn unfinished(self, lines: &mut Lines) -> Result<()> {
        if self.table.is_some() {
            let answer = "Here is what I found in your data.";
            return lines.send(last(answer, self.table)).await;
        }
        Err(invalid(format!(
            "{} didn't finish its answer. Try a shorter question, or a bigger model.",
            self.model.row.name
        )))
    }

    /// Adds what the server says to the model.
    fn says(&mut self, text: &str) {
        self.chat.push(Message::new(ROLE_USER, text));
    }

    /// What the model writes next, in this shape; `None` when it stopped
    /// before it was done.
    async fn writes(&self, shape: &JsonShape) -> Result<Option<String>> {
        let p = principal(self.ctx).ok_or_else(forbidden)?;
        let writing = Writing {
            start: Start::Chat(self.chat.clone()),
            max_tokens: STEP_TOKENS,
            temperature: 0.0,
            seed: 0,
            stop: Vec::new(),
            json: Some(shape.clone()),
        };
        let by = Asker::Caller(self.ctx, p);
        let written = self.to.asks.write(by, self.model, writing).await?.text;
        if !written.finished {
            let name = self.model.row.name.as_str();
            log::info(
                "ask data: step cut off",
                &[
                    ("model", name.into()),
                    ("tokens", i64::from(STEP_TOKENS).into()),
                ],
            );
            return Ok(None);
        }
        Ok(Some(written.text))
    }
}

fn one(step: Step<'_>) -> Event<'_> {
    Event {
        step: Some(step),
        ..Event::default()
    }
}

fn last(answer: &str, table: Option<Table>) -> Event<'_> {
    Event {
        answer,
        table,
        done: true,
        ..Event::default()
    }
}

fn no_arguments() -> Result<Box<RawValue>, Error> {
    let none = RawValue::from_string("{}".to_owned());
    none.map_err(|e| internal("ask data", e))
}
