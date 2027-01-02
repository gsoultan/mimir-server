// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! Answers with models away from the server. A browser runs it through
//! mimir-wasm, and mimir-one over HTTP; it opens no files, threads or clocks
//! of its own.

mod file;

use std::collections::{BTreeMap, HashMap};
use std::fmt;
use std::sync::Arc;

use mimir_arch::answer::{found, softmax, top, top_with, Cutoff, Found, Guess};
use mimir_arch::ask::{encode, Files};
use mimir_arch::media::Shown;
use mimir_arch::module::build;
use mimir_arch::registry::{output, target};
use mimir_arch::{lookup, Architecture, Module, Spec, Tensors};
use mimir_data::schema::Column;
use serde_json::{json, Map, Value};

use crate::file::Whole;

/// Why a model can't be loaded or a question can't be answered, for people.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Error(pub String);

pub type Result<T> = std::result::Result<T, Error>;

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for Error {}

fn no<T>(why: impl Into<String>) -> Result<T> {
    Err(Error(why.into()))
}

fn strings(v: &Value) -> Vec<String> {
    let all = v.as_array().into_iter().flatten();
    all.map(|s| s.as_str().unwrap_or("").to_owned()).collect()
}

/// What is known of a model: the parts of the server's Model message that
/// say how to read a question and name the answers.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Model {
    pub id: String,
    pub version: String,
    pub architecture: String,
    pub input_shape: Vec<usize>,
    pub labels: Vec<String>,
    pub features: Vec<String>,
    pub columns: Vec<Column>,
    /// When a yes/no model says one of its labels, as the server has it
    /// answer; none when it says the likelier.
    pub cutoff: Option<Cutoff>,
}

impl Model {
    /// Reads a model as the page and a pack's model.json write it.
    pub fn from_json(v: &Value) -> Result<Model> {
        if !v.is_object() {
            return no("device: bad model: it isn't an object");
        }
        let s = |k: &str| v[k].as_str().unwrap_or("").to_owned();
        let mut input_shape = Vec::new();
        for d in v["inputShape"].as_array().into_iter().flatten() {
            let Some(d) = d.as_u64().and_then(|d| usize::try_from(d).ok()) else {
                return no(format!("device: bad model: {d} isn't a size"));
            };
            input_shape.push(d);
        }
        let columns = v["columns"].as_array().into_iter().flatten();
        let cut = &v["cutoff"];
        Ok(Model {
            id: s("id"),
            version: s("version"),
            architecture: s("architecture"),
            input_shape,
            labels: strings(&v["labels"]),
            features: strings(&v["features"]),
            columns: columns.map(Column::from_json).collect(),
            cutoff: cut.is_object().then(|| Cutoff {
                label: cut["label"].as_str().unwrap_or("").to_owned(),
                percent: cut["percent"]
                    .as_i64()
                    .and_then(|p| i32::try_from(p).ok())
                    .unwrap_or(0),
            }),
        })
    }

    /// The model as [`Model::from_json`] reads it.
    pub fn to_json(&self) -> Value {
        let mut m = json!({
            "id": self.id,
            "version": self.version,
            "architecture": self.architecture,
            "inputShape": self.input_shape,
            "labels": self.labels,
            "features": self.features,
            "columns": self.columns.iter().map(Column::to_json).collect::<Vec<_>>(),
        });
        if let Some(c) = &self.cutoff {
            m["cutoff"] = json!({"label": c.label, "percent": c.percent});
        }
        m
    }
}

/// One thing to ask: fields by column name, a photo, a sound, or the
/// numbers themselves.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Question {
    pub fields: HashMap<String, String>,
    pub photo: Vec<u8>,
    pub sound: Vec<u8>,
    pub input: Vec<f32>,
    /// How many labels to answer with; 0 for the usual.
    pub top_k: usize,
}

impl Question {
    /// Reads a question, without its photo or sound, as the page writes it.
    pub fn from_json(v: &Value) -> Result<Question> {
        let bad = |what: &str| no(format!("Send a question as JSON: {what}"));
        if !v.is_object() {
            return bad("it isn't an object.");
        }
        let mut q = Question::default();
        match &v["fields"] {
            Value::Null => {}
            Value::Object(fields) => {
                for (name, cell) in fields {
                    let Some(cell) = cell.as_str() else {
                        return bad("each of the fields needs quotes around it.");
                    };
                    q.fields.insert(name.clone(), cell.to_owned());
                }
            }
            _ => return bad("fields isn't an object."),
        }
        match &v["input"] {
            Value::Null => {}
            Value::Array(all) => {
                for n in all {
                    let Some(n) = n.as_f64() else {
                        return bad("input holds something that isn't a number.");
                    };
                    q.input.push(n as f32);
                }
            }
            _ => return bad("input isn't a list of numbers."),
        }
        q.top_k = v["topK"]
            .as_u64()
            .and_then(|k| usize::try_from(k).ok())
            .unwrap_or(0);
        Ok(q)
    }
}

/// What a model said.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Answer {
    /// The number a model that answers with one gave.
    pub value: Option<f64>,
    pub guesses: Vec<Guess>,
    /// A decision model's expected reward of each action, or a model of
    /// several numbers' every number, in the order of its labels.
    pub values: Vec<f32>,
    /// What a model that finds things found, surest first.
    pub boxes: Vec<Found>,
}

/// A number as JSON writes it, in as few digits as say which f32 it is.
fn short(x: f32) -> Value {
    x.to_string()
        .parse()
        .ok()
        .and_then(serde_json::Number::from_f64)
        .map_or(Value::Null, Value::Number)
}

impl Answer {
    /// The answer as the page reads it, its empty parts left out.
    pub fn to_json(&self) -> Value {
        let mut m = Map::new();
        if let Some(v) = self.value {
            m.insert("number".into(), json!(true));
            m.insert("value".into(), json!(v));
        }
        if !self.guesses.is_empty() {
            let one = |g: &Guess| json!({"label": g.label, "probability": short(g.probability)});
            m.insert("guesses".into(), self.guesses.iter().map(one).collect());
        }
        if !self.values.is_empty() {
            let all = self.values.iter().map(|&v| short(v)).collect();
            m.insert("values".into(), all);
        }
        if !self.boxes.is_empty() {
            let one = |b: &Found| {
                json!({
                    "label": b.label, "score": short(b.score), "left": short(b.left),
                    "top": short(b.top), "width": short(b.width), "height": short(b.height),
                })
            };
            m.insert("boxes".into(), self.boxes.iter().map(one).collect());
        }
        Value::Object(m)
    }
}

/// A model in memory, ready to be asked. Many threads may ask it at once.
pub struct Loaded {
    pub model: Model,
    kind: &'static Architecture,
    spec: Spec,
    /// How it is shown a photo.
    shown: Shown,
    module: Arc<dyn Module>,
}

impl Loaded {
    /// Opens model m from its weights file, and asks it once, so a bad file
    /// is found here and not at the first question.
    pub fn open(m: Model, weights: &[u8]) -> Result<Loaded> {
        let Some(kind) = lookup(&m.architecture) else {
            return no(format!(
                "This version doesn't know the model type {}.",
                m.architecture
            ));
        };
        if kind.custom || kind.on_console {
            return no(format!("{} models run on the server only.", kind.title));
        }
        let mut spec = Spec {
            input_shape: m.input_shape.clone(),
            labels: m.labels.clone(),
            ..Spec::default()
        };
        if kind.fixed() {
            spec.input_shape.clone_from(&kind.input_shape);
            spec.labels.clone_from(&kind.labels);
        }
        let Some(size) = spec
            .input_shape
            .iter()
            .try_fold(1usize, |n, &d| n.checked_mul(d))
            .filter(|&n| n <= MOST)
        else {
            return no("device: bad model: its questions are too large.");
        };
        let mut shown = Shown::default();
        let module = if kind.file {
            Whole::open(&spec, weights).map(|m| Arc::new(m) as Arc<dyn Module>)
        } else {
            Tensors::read(weights).and_then(|t| {
                shown = t.shown();
                build(kind, &spec, &t).map_err(mimir_arch::Error::of_weights)
            })
        }
        .map_err(|e| Error(e.to_string()))?;
        module
            .ask(&vec![0.0; size])
            .map_err(|e| Error(e.to_string()))?;
        Ok(Loaded {
            model: m,
            kind,
            spec,
            shown,
            module,
        })
    }

    /// Answers question q.
    pub fn ask(&self, q: &Question) -> Result<Answer> {
        let encoded;
        let x = if q.input.is_empty() {
            let files = Files {
                photo: &q.photo,
                sound: &q.sound,
                shown: self.shown,
                side: self.spec.input_shape.last().copied(),
            };
            let m = &self.model;
            encoded = encode(self.kind, &m.columns, &m.features, &q.fields, files)
                .map_err(|e| Error(e.message().to_owned()))?;
            &encoded
        } else {
            &q.input
        };
        let want = self.spec.size();
        if x.len() != want {
            return no(format!("Send {want} numbers; got {}.", x.len()));
        }
        let out = self.module.ask(x).map_err(|e| Error(e.to_string()))?;
        let kind = self.kind;
        let labels = &self.spec.labels;
        let answers = kind.answers.as_str();
        let mut a = Answer::default();
        match answers {
            output::NUMBER | output::SEVERAL => {
                a.value = Some(out.first().copied().map_or(0.0, f64::from));
                if answers == output::SEVERAL {
                    a.values = out;
                }
            }
            output::BOXES => a.boxes = found(&out, labels),
            _ => {
                let k = match q.top_k {
                    0 if answers == output::RANKED && kind.items > 0 => {
                        usize::try_from(kind.items).unwrap_or(3)
                    }
                    0 => 3,
                    k => k,
                };
                let chances = softmax(&out);
                a.guesses = match &self.model.cutoff {
                    Some(c) if answers == output::CLASS => top_with(&chances, labels, k, c),
                    _ => top(&chances, labels, k),
                };
                if kind.target == target::ACTION {
                    a.values = out;
                }
            }
        }
        Ok(a)
    }
}

/// The most numbers a question may have: a photo has 110,592 at most, and a
/// second of sound 16,000.
const MOST: usize = 1 << 24;

/// The models loaded on this device, by id.
#[derive(Default)]
pub struct Runner {
    models: BTreeMap<String, Loaded>,
}

impl Runner {
    /// Readies model m with its weights file, in place of one with its id.
    pub fn load(&mut self, m: Model, weights: &[u8]) -> Result<()> {
        let id = m.id.clone();
        self.models.remove(&id);
        let l = Loaded::open(m, weights)?;
        self.models.insert(id, l);
        Ok(())
    }

    /// Forgets a model.
    pub fn unload(&mut self, id: &str) {
        self.models.remove(id);
    }

    /// Asks model id question q.
    pub fn predict(&self, id: &str, q: &Question) -> Result<Answer> {
        match self.models.get(id) {
            Some(l) => l.ask(q),
            None => no(NOT_LOADED),
        }
    }
}

/// What [`Runner::predict`] says of a model that isn't loaded yet.
pub const NOT_LOADED: &str = "Load the model first.";
