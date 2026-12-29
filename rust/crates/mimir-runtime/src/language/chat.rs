// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! How a chat is written out for a model that only continues text.

/// One turn of a chat.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Message {
    /// One of [`ROLE_SYSTEM`], [`ROLE_USER`] and [`ROLE_ASSISTANT`].
    pub role: String,
    pub content: String,
}

impl Message {
    pub fn new(role: impl Into<String>, content: impl Into<String>) -> Message {
        Message {
            role: role.into(),
            content: content.into(),
        }
    }
}

pub const ROLE_SYSTEM: &str = "system";
pub const ROLE_USER: &str = "user";
pub const ROLE_ASSISTANT: &str = "assistant";

/// How one family of models expects a chat written out: the markers around
/// each turn, and where the model's answer starts. A model file's chat
/// template is data that is never run (it was a Jinja template in GGUF,
/// and running one was CVE-2024-34359); its markers only pick one of these
/// fixed formats.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Format {
    ChatMl,
    /// ChatML with Qwen 3's thinking turned off, as its template does for
    /// enable_thinking=false: each answer opens with an empty thought, so
    /// the model answers at once.
    Qwen3,
    /// Phi 4's ChatML, with <|im_sep|> after the role.
    Phi4,
    /// Phi 3's and Phi 4 mini's, Zephyr's markers with turns that end in
    /// <|end|>.
    Phi3,
    Llama3,
    Zephyr,
    Inst,
    Gemma,
    Plain,
}

impl Format {
    /// Picks the format from a model's chat template, or, when it has
    /// none, from the marker tokens in its vocabulary.
    pub fn of(template: &str, in_vocab: impl Fn(&str) -> bool) -> Format {
        let says = |marker: &str| template.contains(marker);
        let has = |marker: &str| says(marker) || (template.is_empty() && in_vocab(marker));
        if has("<|im_sep|>") {
            Format::Phi4
        } else if has("<|im_start|>") && says("enable_thinking") {
            Format::Qwen3
        } else if has("<|im_start|>") {
            Format::ChatMl
        } else if has("<|start_header_id|>") {
            Format::Llama3
        } else if has("<start_of_turn>") {
            Format::Gemma
        } else if says("<|user|>") && says("<|end|>") {
            Format::Phi3
        } else if says("<|user|>") {
            Format::Zephyr
        } else if says("[INST]") {
            Format::Inst
        } else {
            Format::Plain
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            Format::ChatMl => "chatml",
            Format::Qwen3 => "qwen3",
            Format::Phi4 => "phi4",
            Format::Phi3 => "phi3",
            Format::Llama3 => "llama3",
            Format::Zephyr => "zephyr",
            Format::Inst => "inst",
            Format::Gemma => "gemma",
            Format::Plain => "plain",
        }
    }

    /// Writes one message.
    pub fn turn(self, role: &str, text: &str) -> String {
        match self {
            Format::Qwen3 if role == ROLE_ASSISTANT => {
                format!("<|im_start|>assistant\n<think>\n\n</think>\n\n{text}<|im_end|>\n")
            }
            Format::ChatMl | Format::Qwen3 => {
                format!("<|im_start|>{role}\n{text}<|im_end|>\n")
            }
            Format::Phi4 => format!("<|im_start|>{role}<|im_sep|>{text}<|im_end|>"),
            Format::Phi3 => format!("<|{role}|>\n{text}<|end|>\n"),
            Format::Llama3 => {
                format!("<|start_header_id|>{role}<|end_header_id|>\n\n{text}<|eot_id|>")
            }
            Format::Zephyr => format!("<|{role}|>\n{text}</s>\n"),
            Format::Inst if role == ROLE_USER => format!("[INST] {text} [/INST]"),
            Format::Inst => format!(" {text}</s>"),
            Format::Gemma => {
                let role = if role == ROLE_ASSISTANT {
                    "model"
                } else {
                    role
                };
                format!("<start_of_turn>{role}\n{text}<end_of_turn>\n")
            }
            Format::Plain => match role {
                ROLE_SYSTEM => format!("{text}\n\n"),
                ROLE_USER => format!("User: {text}\n"),
                _ => format!("Assistant: {text}\n"),
            },
        }
    }

    /// Opens the assistant's turn that the model writes.
    pub fn reply(self) -> &'static str {
        match self {
            Format::ChatMl => "<|im_start|>assistant\n",
            Format::Qwen3 => "<|im_start|>assistant\n<think>\n\n</think>\n\n",
            Format::Phi4 => "<|im_start|>assistant<|im_sep|>",
            Format::Phi3 | Format::Zephyr => "<|assistant|>\n",
            Format::Llama3 => "<|start_header_id|>assistant<|end_header_id|>\n\n",
            Format::Inst => "",
            Format::Gemma => "<start_of_turn>model\n",
            Format::Plain => "Assistant:",
        }
    }

    /// What ends the answer early when the model writes it as text.
    pub fn stops(self) -> &'static [&'static str] {
        match self {
            Format::ChatMl | Format::Qwen3 | Format::Phi4 => &["<|im_end|>", "<|im_start|>"],
            Format::Phi3 => &["<|end|>", "<|user|>", "<|system|>", "<|endoftext|>"],
            Format::Llama3 => &["<|eot_id|>", "<|start_header_id|>"],
            Format::Zephyr => &["</s>", "<|user|>", "<|system|>"],
            Format::Inst => &["</s>", "[INST]"],
            Format::Gemma => &["<end_of_turn>", "<start_of_turn>"],
            Format::Plain => &["\nUser:", "\nAssistant:"],
        }
    }

    /// Whether the format has a system turn; without one the instructions
    /// go in front of the first user message.
    fn system(self) -> bool {
        !matches!(self, Format::Inst | Format::Gemma)
    }

    /// Each message as its turn, with the role it is of.
    pub fn turns(self, messages: &[Message]) -> Vec<(&str, String)> {
        let mut out = Vec::with_capacity(messages.len());
        let mut pending = ""; // instructions for a format without a system turn
        for m in messages {
            let (role, text) = (m.role.as_str(), m.content.as_str());
            if role == ROLE_SYSTEM && !self.system() {
                pending = text;
            } else if role == ROLE_USER && !pending.is_empty() {
                out.push((role, self.turn(role, &format!("{pending}\n\n{text}"))));
                pending = "";
            } else {
                out.push((role, self.turn(role, text)));
            }
        }
        out
    }

    /// Writes a chat out, ending where the model's answer starts.
    pub fn render(self, messages: &[Message]) -> String {
        let turns = self.turns(messages);
        let mut out = String::with_capacity(turns.iter().map(|t| t.1.len()).sum::<usize>() + 64);
        turns.iter().for_each(|(_, t)| out.push_str(t));
        out.push_str(self.reply());
        out
    }
}

/// Writes a whole chat, every turn, in the plain format a language model
/// with no chat format of its own is written to, as a model taught from
/// scratch learns chats.
pub fn plain_chat(messages: &[Message]) -> String {
    messages
        .iter()
        .map(|m| Format::Plain.turn(&m.role, &m.content))
        .collect()
}
