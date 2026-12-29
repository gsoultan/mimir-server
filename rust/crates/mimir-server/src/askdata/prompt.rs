// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! What the language model reads: what it is for, its tools, what there is
//! to ask about and what the tools gave; and the shapes of what it writes.

use mimir_runtime::JsonShape;
use serde::Deserialize;
use serde_json::{json, Value};

use crate::mcp::tools::{Info, Tool, TOOLS};

/// The most characters of a tool's answer the model reads; the person sees
/// all of it.
const MAX_RESULT: usize = 3000;
/// How many rows of a tool's answer the model reads.
const MODEL_ROWS: usize = 8;
/// The most characters of the model's answer.
const MAX_ANSWER: usize = 1000;
/// The most names a shape lists.
const MAX_NAMES: usize = 64;

/// A tool that isn't one: the model answers.
pub const NONE: &str = "none";

/// The names list_models gave, of what a tool can be asked about.
#[derive(Default)]
pub struct Known {
    /// The models that aren't language models.
    models: Vec<String>,
    datasets: Vec<String>,
    collections: Vec<String>,
    labels: Vec<String>,
}

impl Known {
    pub fn read(listed: &str) -> Known {
        #[derive(Default, Deserialize)]
        struct Named {
            name: String,
            #[serde(default)]
            answers: String,
            #[serde(default)]
            labels: Vec<String>,
        }
        #[derive(Default, Deserialize)]
        struct Listed {
            models: Vec<Named>,
            datasets: Vec<Named>,
            collections: Vec<Named>,
        }
        let all: Listed = serde_json::from_str(listed).unwrap_or_default();
        let names = |all: Vec<Named>| all.into_iter().map(|n| n.name).collect();
        let mut k = Known {
            datasets: names(all.datasets),
            collections: names(all.collections),
            ..Known::default()
        };
        for m in all.models {
            if m.answers != "text" {
                k.models.push(m.name);
            }
            for l in m.labels {
                if !k.labels.contains(&l) {
                    k.labels.push(l);
                }
            }
        }
        k
    }

    /// The tools there is something to use with.
    pub fn tools(&self) -> Vec<&'static Info> {
        let useful = |t: &&Info| match t.tool {
            Tool::ListModels => false,
            Tool::Predict | Tool::ScoreTable => !self.models.is_empty(),
            Tool::ScoreDataset => !self.models.is_empty() && !self.datasets.is_empty(),
            Tool::SearchDocuments | Tool::AskDocuments => !self.collections.is_empty(),
        };
        TOOLS.iter().filter(useful).collect()
    }

    /// The shape of a tool's arguments: its input schema, with the model,
    /// dataset and collection limited to those there are, by name.
    pub fn arguments(&self, tool: &Info) -> JsonShape {
        let mut schema = tool.input_schema.clone();
        for (name, list) in [
            ("model", &self.models),
            ("dataset", &self.datasets),
            ("collection", &self.collections),
            ("answer", &self.labels),
        ] {
            let slot = schema.pointer_mut(&format!("/properties/{name}"));
            if let (Some(slot), 1..=MAX_NAMES) = (slot, list.len()) {
                *slot = json!({"enum": list});
            }
        }
        shape(&schema)
    }
}

fn shape(schema: &Value) -> JsonShape {
    let made = JsonShape::new(schema.to_string().as_bytes());
    made.unwrap_or_else(|_| JsonShape::any_object())
}

/// The shape of a choice: one of the tools, or none to answer.
pub fn choice(tools: &[&Info]) -> JsonShape {
    let mut names: Vec<&str> = tools.iter().map(|t| t.name).collect();
    names.push(NONE);
    shape(&json!({
        "type": "object",
        "properties": {"tool": {"enum": names}},
        "required": ["tool"],
        "additionalProperties": false,
    }))
}

/// The shape of the answer, once the model has chosen to give it.
pub fn answer() -> JsonShape {
    shape(&json!({
        "type": "object",
        "properties": {"answer": {"type": "string", "maxLength": MAX_ANSWER}},
        "required": ["answer"],
        "additionalProperties": false,
    }))
}

/// A tool's arguments by name, those it needs first and marked with *.
fn argument_names(schema: &Value) -> String {
    let needed = schema["required"].as_array();
    let needed = |name: &str| needed.is_some_and(|all| all.iter().any(|n| n == name));
    let names = schema["properties"].as_object();
    let names = names.into_iter().flat_map(|all| all.keys());
    let (first, rest): (Vec<&String>, Vec<&String>) = names.partition(|n| needed(n));
    let first = first.into_iter().map(|n| format!("{n}*"));
    let all: Vec<String> = first.chain(rest.into_iter().cloned()).collect();
    all.join(", ")
}

/// Tells the model what it is for, its tools, and what there is to ask
/// about.
pub fn instructions(tools: &[&Info], listed: &str) -> String {
    let mut out = "You answer questions about the user's own business data, in plain words for people who aren't technical.
You can use these tools; each runs as the user:
"
    .to_owned();
    for t in tools {
        let names = argument_names(&t.input_schema);
        out.push_str(&format!("- {}({names}): {}\n", t.name, t.description));
    }
    out.push_str(r#"
Each time, write {"tool": "<a tool>"} to use a tool, and then its arguments when asked; or write {"tool": "none"} and then your answer when asked.
A model's labels are the values of the column it learned to answer, a dataset's answer_column: for a column such as will_leave, the label yes means will leave.
To find which rows match a question about the future, such as who will leave or buy, use score_dataset with the model that answers it and the dataset with its columns, with where for filters such as a city, and answer for the outcome asked about.
Use only the models, datasets and collections listed below, by name. Answer only from what the tools gave; if they can't answer the question, say so and say what data or model would.
Keep the answer short. The rows a tool found are shown to the user as a table, so name a few and give the count rather than listing them all.

What there is:
"#);
    out.push_str(&cut(listed, MAX_RESULT));
    out
}

/// Tells the model what a tool gave: its answer as JSON, or why it failed.
/// Of a list it reads only the first few rows, since the person sees them
/// all as a table.
pub fn result(tool: &str, gave: Result<&str, &str>) -> String {
    let json = match gave {
        Ok(json) => json,
        Err(why) => {
            return format!("{tool} failed: {why}\nFix the arguments and try again, or answer.")
        }
    };
    let short = first_rows(json);
    let text = cut(short.as_deref().unwrap_or(json), MAX_RESULT);
    format!("{tool} gave:\n{text}\nAnswer the question now if this is enough; the user sees these rows as a table. Use another tool only if something is still missing.")
}

/// An answer with only the first of its rows, when it has many.
fn first_rows(json: &str) -> Option<String> {
    let mut answer: Value = serde_json::from_str(json).ok()?;
    let rows = answer.get_mut("rows")?.as_array_mut()?;
    let all = rows.len();
    if all <= MODEL_ROWS {
        return None;
    }
    rows.truncate(MODEL_ROWS);
    let note = format!("The first {MODEL_ROWS} of {all} rows; the user sees them all.");
    answer
        .as_object_mut()?
        .insert("note".to_owned(), json!(note));
    Some(answer.to_string())
}

/// `s`, or its first `most` bytes in whole characters.
fn cut(s: &str, most: usize) -> String {
    if s.len() <= most {
        return s.to_owned();
    }
    let start = s.get(..s.floor_char_boundary(most)).unwrap_or("");
    format!("{start}\n… (cut short)")
}

#[cfg(test)]
mod tests {
    use super::*;

    const LISTED: &str = r#"{"models":[{"id":"1","name":"Leavers","answers":"label","labels":["yes","no"]},{"id":"2","name":"Llama","answers":"text"}],"datasets":[{"id":"3","name":"Customers","rows":2}],"collections":[]}"#;

    #[test]
    fn only_useful_tools_are_offered() {
        let names = |k: &Known| -> Vec<&str> { k.tools().iter().map(|t| t.name).collect() };
        let known = Known::read(LISTED);
        assert_eq!(names(&known), ["predict", "score_table", "score_dataset"]);
        assert_eq!(known.labels, ["yes", "no"]);
        assert!(names(&Known::default()).is_empty());
    }

    #[test]
    fn the_model_reads_the_tools_and_what_there_is() {
        let known = Known::read(LISTED);
        let told = instructions(&known.tools(), LISTED);
        assert!(told.contains("- predict(fields*, model*, photo_base64, top_k): Asks"));
        assert!(told.ends_with(LISTED), "{told}");
    }

    #[test]
    fn long_answers_are_cut_for_the_model() {
        let rows: Vec<Value> = (0..12).map(|n| json!({"row": n})).collect();
        let json = json!({"rows": rows}).to_string();
        let told = result("score_dataset", Ok(&json));
        assert!(told.contains("The first 8 of 12 rows"), "{told}");
        assert!(told.contains(r#"{"row":7}]"#), "{told}");
        assert_eq!(cut("aéé", 4), "aé\n… (cut short)");
        let failed = result("predict", Err("No such model."));
        assert!(failed.starts_with("predict failed: No such model.\n"));
    }
}
