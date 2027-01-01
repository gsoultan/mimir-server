// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! Reading the writing a language model learns from.

use mimir_data::text::go_quote;

use crate::error::{bad_table, Error, Result};
use crate::json::{check, Cursor, Kind};

/// The most bytes of one text file.
pub const MAX_TEXT_BYTES: usize = 64 << 20;
/// The most examples it holds.
pub const MAX_TEXT_EXAMPLES: usize = 100_000;
/// About how long a passage of plain text is: its paragraphs are put
/// together up to this many bytes.
const PASSAGE_BYTES: usize = 2000;

/// Who wrote a message.
pub(crate) const SYSTEM: &str = "system";
pub(crate) const USER: &str = "user";
pub(crate) const ASSISTANT: &str = "assistant";

/// One turn of a chat.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Message {
    /// "system", "user" or "assistant".
    pub role: String,
    pub content: String,
}

/// One thing a language model learns to write.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Example {
    /// The assistant's turns of a chat.
    Chat(Vec<Message>),
    /// The completion of a prompt.
    Completion { prompt: String, completion: String },
    /// A passage of text, all of it.
    Passage(String),
}

/// A parsed text file.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Writing {
    pub examples: Vec<Example>,
    /// How many examples there are of each kind.
    pub chats: usize,
    pub prompts: usize,
    pub passages: usize,
}

/// Reads the writing a language model learns from. A file whose first line
/// is a JSON object is JSON Lines, one example a line: `{"messages":
/// [{"role": "user", "content": ...}, {"role": "assistant", ...}]}`,
/// `{"prompt": ..., "completion": ...}` or `{"text": ...}`. Any other file
/// is plain text, such as a document, learned whole, in passages.
pub fn parse(file: &[u8]) -> Result<Writing> {
    let text = opened(file)?;
    let mut w = Writing::default();
    if is_lines(text) {
        w.json_lines(text)?;
    } else {
        w.passages(text);
    }
    w.at_most()?;
    Ok(w)
}

/// The text of a file that isn't too large or empty.
pub(crate) fn opened(file: &[u8]) -> Result<&str> {
    if file.len() > MAX_TEXT_BYTES {
        return bad_table(format!(
            "the file can be at most {} MB",
            MAX_TEXT_BYTES >> 20
        ));
    }
    let Ok(text) = std::str::from_utf8(file) else {
        return bad_table("the file isn't text: save it as UTF-8 text or JSON Lines");
    };
    let text = text.strip_prefix('\u{feff}').unwrap_or(text).trim();
    if text.is_empty() {
        return bad_table("the file is empty");
    }
    Ok(text)
}

/// Whether a text is JSON Lines rather than plain text.
pub(crate) fn is_lines(text: &str) -> bool {
    text.starts_with('{')
}

/// Calls each with every example of JSON Lines, and its line and the number of
/// that, from 1.
pub(crate) fn each_line<'a>(
    text: &'a str,
    mut each: impl FnMut(usize, &'a str, Example) -> Result<()>,
) -> Result<()> {
    for (n, line) in text.split('\n').enumerate() {
        let line = line.trim();
        if line.is_empty() {
            continue;
        }
        let example = Line::read(line)
            .and_then(Line::example)
            .map_err(|e| Error::Table(format!("line {}: {e}", n + 1)))?;
        if let Some(example) = example {
            each(n + 1, line, example)?;
        }
    }
    Ok(())
}

impl Writing {
    fn at_most(&self) -> Result<()> {
        if self.examples.len() > MAX_TEXT_EXAMPLES {
            return bad_table(format!("at most {MAX_TEXT_EXAMPLES} examples"));
        }
        Ok(())
    }

    /// The names of the kinds of example there are: "chats", "prompts" and
    /// "passages".
    pub fn kinds(&self) -> Vec<&'static str> {
        [
            ("chats", self.chats),
            ("prompts", self.prompts),
            ("passages", self.passages),
        ]
        .into_iter()
        .filter_map(|(name, n)| (n > 0).then_some(name))
        .collect()
    }

    fn json_lines(&mut self, text: &str) -> Result<()> {
        each_line(text, |_, _, example| {
            match example {
                Example::Chat(_) => self.chats += 1,
                Example::Completion { .. } => self.prompts += 1,
                Example::Passage(_) => self.passages += 1,
            }
            self.examples.push(example);
            self.at_most()
        })?;
        if self.examples.is_empty() {
            return bad_table("the file has no examples");
        }
        Ok(())
    }

    /// Splits plain text into passages of about [`PASSAGE_BYTES`], at
    /// paragraphs where it can and at spaces where a paragraph is longer.
    fn passages(&mut self, text: &str) {
        let text = text.replace("\r\n", "\n");
        let mut current = String::new();
        for paragraph in text.split("\n\n") {
            let mut rest = paragraph.trim();
            if rest.is_empty() {
                continue;
            }
            if !current.is_empty() && current.len() + rest.len() > PASSAGE_BYTES {
                self.passage(&mut current);
            }
            while rest.len() > PASSAGE_BYTES {
                let (start, end) = rest.split_at(cut(rest));
                current.push_str(start);
                self.passage(&mut current);
                rest = end.trim();
            }
            if !current.is_empty() {
                current.push_str("\n\n");
            }
            current.push_str(rest);
        }
        self.passage(&mut current);
    }

    /// Adds a passage, and leaves text empty for the next.
    fn passage(&mut self, text: &mut String) {
        let passage = text.trim();
        if !passage.is_empty() {
            self.examples.push(Example::Passage(passage.to_owned()));
            self.passages += 1;
        }
        text.clear();
    }
}

/// Where to cut a paragraph that is longer than a passage: at its last
/// space, or without one between two characters.
fn cut(p: &str) -> usize {
    let start = p.as_bytes().get(..PASSAGE_BYTES).unwrap_or_default();
    match start.iter().rposition(|b| b" \n\t".contains(b)) {
        Some(at) if at > 0 => at,
        _ => (1..=PASSAGE_BYTES)
            .rev()
            .find(|&at| p.is_char_boundary(at))
            .unwrap_or(p.len()),
    }
}

/// One line of a JSON Lines file, in the formats OpenAI's fine-tuning
/// takes, and a plain `{"text": ...}`.
#[derive(Default)]
struct Line {
    messages: Option<Vec<Message>>,
    prompt: Option<String>,
    completion: Option<String>,
    text: Option<String>,
}

/// Reads a string into to; null clears it, and any other value is an
/// error.
fn text(c: &mut Cursor<'_>, field: &str, to: &mut Option<String>) -> Result<(), String> {
    match c.kind() {
        Kind::String => *to = Some(c.string()),
        Kind::Null => *to = None,
        other => return Err(mismatch(other, field, "text")),
    }
    Ok(())
}

/// Says that a field holds something else than it should.
fn mismatch(is: Kind, field: &str, wants: &str) -> String {
    format!("\"{field}\" has to be {wants}, not {}", said(is))
}

/// What is wrong with the role of a chat's message at this place, None when
/// nothing is.
fn wrong_role(at: usize, role: &str) -> Option<String> {
    match role {
        SYSTEM if at != 0 => {
            Some("only the first message can be the instructions (role system)".into())
        }
        SYSTEM | USER | ASSISTANT => None,
        role => {
            let role = go_quote(role);
            Some(format!(
                "a message's role is system, user or assistant, not {role}"
            ))
        }
    }
}

/// What a value is, for people.
fn said(is: Kind) -> &'static str {
    match is {
        Kind::Null => "null",
        Kind::Bool => "true or false",
        Kind::Number => "a number",
        Kind::String => "text",
        Kind::Array => "a list",
        Kind::Object => "an object",
    }
}

impl Line {
    fn read(line: &str) -> Result<Line, String> {
        check(line).map_err(|e| format!("not a JSON object: {e}"))?;
        let mut c = Cursor::new(line);
        let mut l = Line::default();
        match c.kind() {
            Kind::Object => {}
            Kind::Null => return Ok(l),
            other => return Err(format!("not a JSON object but {}", said(other))),
        }
        c.members(|key, c| match key.to_ascii_lowercase().as_str() {
            "messages" => l.read_messages(c),
            "prompt" => text(c, "prompt", &mut l.prompt),
            "completion" => text(c, "completion", &mut l.completion),
            "text" => text(c, "text", &mut l.text),
            _ => Ok(()),
        })?;
        Ok(l)
    }

    /// Reads the turns of a chat, up to the first that [`Line::example`]
    /// refuses. An empty one takes twenty times its text, so a long list of
    /// them isn't kept only to be refused.
    fn read_messages(&mut self, c: &mut Cursor<'_>) -> Result<(), String> {
        match c.kind() {
            Kind::Array => {}
            Kind::Null => {
                self.messages = None;
                return Ok(());
            }
            other => return Err(mismatch(other, "messages", "a list")),
        }
        let mut messages = Vec::new();
        let (mut place, mut refused) = (0, false);
        c.members(|_, c| {
            let at = format!("messages[{place}]");
            let mut m = Message::default();
            match c.kind() {
                Kind::Object => c.members(|key, c| {
                    let (to, field) = match key.to_ascii_lowercase().as_str() {
                        "role" => (&mut m.role, format!("{at}.role")),
                        "content" => (&mut m.content, format!("{at}.content")),
                        _ => return Ok(()),
                    };
                    let mut read = None;
                    text(c, &field, &mut read)?;
                    if let Some(read) = read {
                        *to = read;
                    }
                    Ok(())
                })?,
                Kind::Null => {}
                other => return Err(mismatch(other, &at, "an object")),
            }
            if !refused {
                refused = wrong_role(place, &m.role).is_some();
                messages.push(m);
            }
            place += 1;
            Ok(())
        })?;
        self.messages = Some(messages);
        Ok(())
    }

    /// The example of the line; None for an empty text, which is skipped.
    fn example(self) -> Result<Option<Example>, String> {
        let blank = |s: &str| s.trim().is_empty();
        if let Some(messages) = self.messages {
            let mut answers = 0;
            for (i, m) in messages.iter().enumerate() {
                if let Some(why) = wrong_role(i, &m.role) {
                    return Err(why);
                }
                answers += usize::from(m.role == ASSISTANT && !blank(&m.content));
            }
            if answers == 0 {
                return Err("the chat has no answer from the assistant to learn".into());
            }
            return Ok(Some(Example::Chat(messages)));
        }
        if let Some(prompt) = self.prompt {
            return match self.completion {
                Some(completion) if !blank(&completion) => {
                    Ok(Some(Example::Completion { prompt, completion }))
                }
                _ => Err("a prompt needs a completion to learn".into()),
            };
        }
        match self.text {
            Some(text) if blank(&text) => Ok(None),
            Some(text) => Ok(Some(Example::Passage(text))),
            None => Err(r#"want "messages", "prompt" and "completion", or "text""#.into()),
        }
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    #[test]
    fn a_chat_is_read_up_to_what_is_wrong_with_it() {
        let read = |messages: &str| {
            let line = format!("{{\"messages\":[{messages}]}}");
            let kept = Line::read(&line).unwrap().messages.unwrap();
            let why = parse(line.as_bytes()).unwrap_err().to_string();
            (kept.len(), why)
        };
        let refused = |why: &str| format!("training: bad table: line 1: {why}");
        let user = r#"{"role":"user"}"#;
        let empty = vec!["{}"; 10_000].join(",");
        assert_eq!(
            read(&format!("{user},{empty}")),
            (
                2,
                refused("a message's role is system, user or assistant, not \"\"")
            )
        );
        let system = r#"{"role":"system"}"#;
        assert_eq!(
            read(&format!("{system},{system},{empty}")),
            (
                2,
                refused("only the first message can be the instructions (role system)")
            )
        );
        // What comes after it is still looked at.
        let line = format!("{{\"messages\":[{empty},7]}}");
        let why = parse(line.as_bytes()).unwrap_err().to_string();
        assert_eq!(
            why,
            refused("\"messages[10000]\" has to be an object, not a number")
        );
    }
}
