// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! The tools, as they are described to assistants.

use std::sync::LazyLock;

use serde::Serialize;
use serde_json::{json, Value};

/// The most rows one score_table call asks about.
pub const MAX_ROWS: usize = 1000;

/// The most rows of a dataset score_dataset asks a model about, after its
/// filter, so one call can't keep a model busy for long.
pub const MAX_SCORED_ROWS: usize = 5000;

pub const INSTRUCTIONS: &str = "This server holds machine learning models trained on the user's own data, and collections of documents.
Call list_models first to see the models and collections this key may use, and each model's columns.
Ask a model about one case with predict, or about many at once with score_table, giving values by column name.
Ask a model about the rows of a table dataset, filtered by column values, with score_dataset.
Find passages in a collection with search_documents, or get an answer written from them, with numbered sources, with ask_documents.";

/// One of the tools.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Tool {
    ListModels,
    Predict,
    ScoreTable,
    ScoreDataset,
    SearchDocuments,
    AskDocuments,
}

/// A tool as clients read it: its name, what it does, and its arguments as
/// a JSON Schema.
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Info {
    #[serde(skip)]
    pub tool: Tool,
    pub name: &'static str,
    pub title: &'static str,
    pub description: String,
    pub input_schema: Value,
    annotations: Value,
}

/// The tools, in the order they are listed.
pub static TOOLS: LazyLock<Vec<Info>> = LazyLock::new(all);

/// The tool of this name.
pub fn named(name: &str) -> Option<&'static Info> {
    TOOLS.iter().find(|t| t.name == name)
}

fn object(required: &[&str], properties: Value) -> Value {
    let mut out = json!({
        "type": "object",
        "properties": properties,
        "additionalProperties": false,
    });
    if let (false, Some(o)) = (required.is_empty(), out.as_object_mut()) {
        o.insert("required".to_owned(), json!(required));
    }
    out
}

fn info(
    tool: Tool,
    (name, title): (&'static str, &'static str),
    description: impl Into<String>,
    input_schema: Value,
) -> Info {
    Info {
        tool,
        name,
        title,
        description: description.into(),
        input_schema,
        annotations: json!({
            "readOnlyHint": true, "destructiveHint": false, "openWorldHint": false,
        }),
    }
}

fn all() -> Vec<Info> {
    let model = json!({"type": "string", "description": "The model's name or id, as list_models gives them."});
    let collection = json!({"type": "string", "description": "The collection's name or id, as list_models gives them."});
    let fields = json!({
        "type": "object",
        "description": "The case's values by column name, as list_models lists the model's columns. Columns left out read as empty.",
        "additionalProperties": {"type": ["string", "number", "boolean", "null"]},
    });
    let top_k = json!({"type": "integer", "minimum": 1, "maximum": 100, "description": "How many of the likeliest answers to return, for a model that picks a label."});
    vec![
        info(
            Tool::ListModels,
            ("list_models", "List models"),
            "Lists the models, table datasets and document collections this key may use: for each model what it answers (a label, a number, several numbers, things found in a photo, or text) and the columns to give it, and each dataset's columns.",
            object(&[], json!({})),
        ),
        info(
            Tool::Predict,
            ("predict", "Ask a model"),
            "Asks a model about one case, given by column name, and returns its answer: the likeliest labels with their chances, or a number.",
            object(&["model", "fields"], json!({
                "model": model,
                "fields": fields,
                "top_k": top_k,
                "photo_base64": {"type": "string", "description": "A JPG, PNG or GIF in base64, for a model that looks at photos."},
            })),
        ),
        info(
            Tool::ScoreTable,
            ("score_table", "Score a table"),
            format!("Asks a model about every row of a table, up to {MAX_ROWS} rows, and returns an answer for each row in order. A row the model can't read gets an error instead of failing the rest."),
            object(&["model", "rows"], json!({
                "model": model,
                "top_k": top_k,
                "rows": {"type": "array", "maxItems": MAX_ROWS, "items": fields, "description": "The rows, each its values by column name."},
            })),
        ),
        info(
            Tool::ScoreDataset,
            ("score_dataset", "Score a dataset"),
            format!("Asks a model about the rows of a table dataset, up to {MAX_SCORED_ROWS} after the filter, and returns the most telling ones with all their values: those the model gives the answer asked for, likeliest first, or the highest or lowest numbers. Use it for questions such as which customers in a city will likely leave."),
            object(&["model", "dataset"], json!({
                "model": model,
                "dataset": {"type": "string", "description": "The dataset's name or id, as list_models gives them."},
                "where": {"type": "object", "additionalProperties": {"type": "string", "maxLength": 100}, "description": "Keep only rows whose columns hold these values, by column name, such as {\"city\": \"Surabaya\"}."},
                "answer": {"type": "string", "description": "Keep only rows the model gives this label, such as yes or will leave."},
                "order": {"type": "string", "enum": ["most_likely", "highest", "lowest"], "description": "most_likely (the default) puts the surest answers first; highest and lowest sort a number the model answers."},
                "limit": {"type": "integer", "minimum": 1, "maximum": 100, "description": "How many rows to return, up to 100; 20 when left out."},
            })),
        ),
        info(
            Tool::SearchDocuments,
            ("search_documents", "Search documents"),
            "Finds the passages of a document collection that best match a query, best first, with the document each comes from.",
            object(&["collection", "query"], json!({
                "collection": collection,
                "query": {"type": "string", "description": "What to look for, in plain words."},
                "limit": {"type": "integer", "minimum": 1, "maximum": 20, "description": "How many passages to return; 5 when left out."},
            })),
        ),
        info(
            Tool::AskDocuments,
            ("ask_documents", "Ask documents"),
            "Answers a question from a document collection with its own language model, citing the passages it used as [1], [2] and so on, which are returned with the answer.",
            object(&["collection", "question"], json!({
                "collection": collection,
                "question": {"type": "string"},
                "sources": {"type": "integer", "minimum": 1, "maximum": 10, "description": "How many passages to answer from; 5 when left out."},
            })),
        ),
    ]
}
