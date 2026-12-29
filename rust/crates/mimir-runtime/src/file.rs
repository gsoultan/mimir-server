// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! Models that are a whole file, graph and all: the `mim` kind, and every
//! model of the server's own that answers rows of numbers.
//!
//! Go keeps a fast path for trees and replays the pass of a network it has
//! recorded. Here both are part of what they speed up: mimir-arch opens
//! tree models as ferrostat's tables, which walk the trees, and a session
//! of ferrostat records its steps by itself.

use std::sync::atomic::AtomicBool;
use std::sync::{Arc, Mutex};
use std::time::Instant;

use ferrostat::map::Map;
use ferrostat::model::{Dim, Feed, Model, Session, ValueInfo};
use ferrostat::StatError;
use mim::interp::{Program, Until};
use mim::{DType, SectionKind, TensorRef, ValueRef};
use mimir_arch::{Architecture, Module, Spec};

use crate::batch::Rows;
use crate::budget::Share;
use crate::cancel::lock;
use crate::error::{bad_input, bad_weights, Error, Result};

/// The metadata key of a Mimir Model file that holds the labels of its
/// outputs, as strings, one per output value.
pub const LABELS_KEY: &str = "mimir.labels";

/// The most sessions a file keeps between runs; each holds the memory its
/// runs work in.
const IDLE_SESSIONS: usize = 4;

/// Loads weights, a Mimir Model file of the parameters, into a model of
/// architecture a shaped by spec (Go's `Build`). Fails with
/// [`Error::BadWeights`] when the file does not match.
pub fn build(a: &Architecture, spec: &Spec, weights: &[u8]) -> Result<Arc<dyn Module>> {
    if let Err(e) = mim::File::parse(weights) {
        return bad_weights(format_args!("not a Mimir Model file: {e}"));
    }
    mimir_arch::open(a, spec, weights).map_err(|e| Error::from(e).of_weights())
}

/// A built model answers rows as they are.
pub(crate) struct Built(pub Arc<dyn Module>);

impl Rows for Built {
    fn engine(&self) -> &'static str {
        "mimir"
    }

    fn run(&self, x: &[f32], _: usize, _: &AtomicBool) -> Result<Vec<f32>> {
        Ok(self.0.ask(x)?)
    }
}

/// A loaded Mimir Model (.mim) file that runs as a model of one input
/// (Go's `File`).
///
/// It runs on ferrostat, several questions at once in sessions of their
/// own; a file that needs an operation ferrostat lacks runs on the mim
/// crate's interpreter instead, which knows them all but is slower.
pub struct ModelFile {
    map: Map,
    engine: Engine,
    input: ValueInfo,
    output: String,
    /// The input's declared shape.
    shape: Vec<usize>,
    /// The most inputs one run takes: the bound of a free leading
    /// dimension, 0 for no bound, or 1 when the leading dimension is
    /// fixed.
    batch: usize,
    spec: Spec,
}

/// What runs a file.
enum Engine {
    Sessions {
        model: Model,
        /// Runs change its variables, which every question must find as
        /// the file has them.
        variables: bool,
        idle: Mutex<Vec<(Session, Share)>>,
    },
    Interpreter,
}

impl ModelFile {
    /// Loads a Mimir Model file. Fails with [`Error::BadWeights`] for a
    /// file that can't be run, or that is not a model of one float input
    /// of a fixed shape with at least one output.
    pub fn open(map: Map) -> Result<ModelFile> {
        let file = mim::File::parse(map.bytes()).map_err(|e| Error::BadWeights(e.to_string()))?;
        let labels = labels(&file).map_err(Error::of_weights)?;
        let (inputs, outputs, variables) = values(&file).map_err(Error::of_weights)?;
        let ([input], [output, ..]) = (&inputs[..], &outputs[..]) else {
            return bad_weights(format_args!(
                "the model has {} inputs and {} outputs, want one input and an output",
                inputs.len(),
                outputs.len()
            ));
        };
        if !input.dtype.is_float() {
            return bad_weights(format_args!("input {} does not read numbers", named(input)));
        }
        let (shape, batch) = fixed(input)?;
        let input_shape = match &shape[..] {
            [1, rest @ ..] if !rest.is_empty() => rest.to_vec(),
            all => all.to_vec(),
        };
        let engine = match Model::from_map(map.clone()).and_then(|m| Ok((m.session()?, m))) {
            Ok((session, model)) => Engine::Sessions {
                model,
                variables,
                idle: Mutex::new(vec![(session, Share::default())]),
            },
            Err(StatError::Unsupported(_)) if Program::load(&file).is_ok() => Engine::Interpreter,
            Err(StatError::MemoryBudget) => return Err(StatError::MemoryBudget.into()),
            Err(e) => return bad_weights(e),
        };
        Ok(ModelFile {
            engine,
            shape,
            batch,
            input: input.clone(),
            output: output.name.clone(),
            spec: Spec {
                input_shape,
                labels,
                ..Spec::default()
            },
            map,
        })
    }

    /// What the file reads and answers: the shape of its input, without a
    /// leading batch dimension of 1, and the labels its metadata holds
    /// under [`LABELS_KEY`], if any.
    pub fn spec(&self) -> &Spec {
        &self.spec
    }

    /// Names what runs the file: "interpreter" or "mimir".
    pub fn engine(&self) -> &'static str {
        match self.engine {
            Engine::Sessions { .. } => "mimir",
            Engine::Interpreter => "interpreter",
        }
    }

    /// Computes the file's first output for n inputs laid end to end in x,
    /// each of the spec's input shape, and returns their outputs end to
    /// end. Unless the file's batch dimension is free, n must be 1.
    pub fn run(&self, x: &[f32], n: usize) -> Result<Vec<f32>> {
        self.run_until(x, n, &AtomicBool::new(false))
    }

    fn run_until(&self, x: &[f32], n: usize, stop: &AtomicBool) -> Result<Vec<f32>> {
        if n != 1 && (self.batch == 1 || self.batch > 0 && n > self.batch) {
            let most = self.batch;
            return bad_input(format!("the file takes {most} inputs at once, not {n}"));
        }
        let mut shape = self.shape.clone();
        if let (Some(first), true) = (shape.first_mut(), n != 1) {
            *first = n;
        }
        let want = shape
            .iter()
            .try_fold(1usize, |a, &d| a.checked_mul(d))
            .unwrap_or(usize::MAX);
        if x.len() != want {
            return bad_input(format!("got {} values, want {want}", x.len()));
        }
        match &self.engine {
            Engine::Sessions {
                model,
                variables,
                idle,
            } => {
                let kept = lock(idle).pop();
                let (mut session, mut share) = match kept {
                    Some(s) => s,
                    None => (model.session()?, Share::default()),
                };
                session.set_memory_limit(share.limit());
                // A session that fails is thrown away, not kept.
                session.run(&[(&self.input.name, Feed::Floats(x, &shape))])?;
                let out = session.floats(&self.output)?.to_vec();
                if *variables {
                    session.reset()?;
                }
                share.holds(session.memory());
                let mut idle = lock(idle);
                if idle.len() < IDLE_SESSIONS {
                    idle.push((session, share));
                }
                Ok(out)
            }
            Engine::Interpreter => self.interpret(x, &shape, stop),
        }
    }

    /// Runs the file on the interpreter, which has to read its graph again
    /// each time: it borrows the file, so it can't be kept beside it.
    fn interpret(&self, x: &[f32], shape: &[usize], stop: &AtomicBool) -> Result<Vec<f32>> {
        let file = mim::File::parse(self.map.bytes())?;
        let limit = Share::default().limit().min(mim::interp::DEFAULT_MAX_BYTES);
        let program = Program::load(&file)?.max_bytes(limit);
        let of = self.input.dtype;
        let data: Vec<u8> = match of {
            DType::F64 => x.iter().flat_map(|&v| f64::from(v).to_le_bytes()).collect(),
            DType::F32 => x.iter().flat_map(|v| v.to_le_bytes()).collect(),
            _ => {
                return Err(Error::Other(format!(
                    "runtime: the interpreter reads no {}",
                    of.name()
                )))
            }
        };
        let mut session = program.session()?;
        let until = Until {
            stop: Some(stop),
            deadline: None::<Instant>,
        };
        let outs = session.run_until(
            &[(&self.input.name, TensorRef::new(of, shape, &data)?)],
            &until,
        )?;
        let out = outs.at(0).ok_or(StatError::EmptyInput)?;
        match out.dtype {
            DType::F32 => Ok(out
                .data
                .as_chunks()
                .0
                .iter()
                .map(|b| f32::from_le_bytes(*b))
                .collect()),
            DType::F64 => Ok(out
                .data
                .as_chunks()
                .0
                .iter()
                .map(|b| f64::from_le_bytes(*b) as f32)
                .collect()),
            _ => Err(Error::Other(
                "runtime: the interpreter gave no float32 output".into(),
            )),
        }
    }
}

impl Rows for ModelFile {
    fn engine(&self) -> &'static str {
        ModelFile::engine(self)
    }

    fn most(&self) -> usize {
        self.batch
    }

    fn stops(&self) -> bool {
        matches!(self.engine, Engine::Interpreter)
    }

    fn run(&self, x: &[f32], n: usize, stop: &AtomicBool) -> Result<Vec<f32>> {
        self.run_until(x, n, stop)
    }
}

/// The labels a file names its outputs by.
fn labels(file: &mim::File<'_>) -> Result<Vec<String>> {
    Ok(match file.metadata()?.get(LABELS_KEY) {
        Some(ValueRef::Strings(l)) => l.iter().map(str::to_owned).collect(),
        _ => Vec::new(),
    })
}

/// The inputs and outputs of a file's graph, and whether runs change
/// variables. A file without a graph has none.
pub(crate) fn values(file: &mim::File<'_>) -> Result<(Vec<ValueInfo>, Vec<ValueInfo>, bool)> {
    if file.section(SectionKind::GRAPH).is_none() {
        return Ok(Default::default());
    }
    let graph = file.graph()?;
    let symbols: Vec<Dim> = graph
        .sym_dims()
        .map(|s| Dim::Symbol {
            name: s.name.to_owned(),
            bound: usize::try_from(s.bound).ok(),
        })
        .collect();
    let info = |i: u32| {
        let v = graph.value(i as usize)?;
        let dim = |d: mim::graph::Dim| match usize::try_from(d.0) {
            Ok(n) => Some(Dim::Size(n)),
            Err(_) => symbols.get(d.sym_index()?).cloned(),
        };
        Some(ValueInfo {
            name: v.name.to_owned(),
            dtype: v.dtype,
            shape: v.shape.dims().map(dim).collect::<Option<_>>()?,
        })
    };
    let Some(main) = graph.main() else {
        return Ok(Default::default());
    };
    let all = |r: mim::graph::Run<'_>| r.iter().map(info).collect::<Option<Vec<_>>>();
    let (Some(inputs), Some(outputs)) = (all(main.inputs()), all(main.outputs())) else {
        return bad_weights("the graph names values it doesn't have");
    };
    let variables = graph.updates().next().is_some();
    Ok((inputs, outputs, variables))
}

/// The shape of a question to a file and the most questions it takes at
/// once.
fn fixed(input: &ValueInfo) -> Result<(Vec<usize>, usize)> {
    let mut shape = Vec::with_capacity(input.shape.len());
    let mut batch = 1;
    for (i, d) in input.shape.iter().enumerate() {
        match d {
            Dim::Size(n) => shape.push(*n),
            // A free batch size, as most ONNX models declare: one question,
            // or a batch of them.
            Dim::Symbol { bound, .. } if i == 0 && input.shape.len() > 1 => {
                shape.push(1);
                batch = bound.unwrap_or(0);
            }
            Dim::Symbol { .. } => {
                return bad_weights(format_args!(
                    "input {} has a dimension of variable size",
                    named(input)
                ))
            }
        }
    }
    Ok((shape, batch))
}

/// An input as Go's errors name it, such as "x: f32[1 3 n]".
pub(crate) fn named(v: &ValueInfo) -> String {
    let dims: Vec<String> = v
        .shape
        .iter()
        .map(|d| match d {
            Dim::Size(n) => n.to_string(),
            Dim::Symbol { name, .. } => name.clone(),
        })
        .collect();
    format!("{}: {}[{}]", v.name, v.dtype.name(), dims.join(" "))
}
