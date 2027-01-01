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

use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, Weak};
use std::time::Instant;

use ferrostat::map::Map;
use ferrostat::model::{Dim, Feed, Model, Session, ValueInfo};
use ferrostat::StatError;
use mim::interp::{Program, Until};
use mim::{DType, SectionKind, TensorRef, ValueKind, ValueRef};
use mimir_arch::{Architecture, Module, Spec};

use crate::batch::Rows;
use crate::budget::{self, Idle, Share};
use crate::cancel::lock;
use crate::error::{bad_input, bad_weights, Error, Result};

/// The metadata key of a Mimir Model file that holds the labels of its
/// outputs, as strings, one per output value.
pub const LABELS_KEY: &str = "mimir.labels";

/// The most sessions a file keeps between runs; each holds the memory its
/// runs work in, until someone else needs that more.
const IDLE_SESSIONS: usize = 4;

/// How often a question is asked again because it found too little room, at
/// most.
const MOST_TRIES: usize = 8;

/// The most bytes ferrostat lets one variable take.
const LARGEST_VARIABLE: usize = 4 << 30;

/// Loads weights, a Mimir Model file of the parameters, into a model of
/// architecture a shaped by spec. Fails with [`Error::BadWeights`] when the
/// file does not match.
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

/// A loaded Mimir Model (.mim) file that runs as a model of one input.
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
    /// The most memory that was too little for one question.
    too_little: AtomicUsize,
}

/// What runs a file.
enum Engine {
    Sessions(Arc<Sessions>),
    Interpreter,
}

/// The sessions of a file, one for each question answered at once.
struct Sessions {
    model: Model,
    /// The bytes a session holds from its start.
    starts: usize,
    /// Runs change its variables, which every question must find as the
    /// file has them.
    variables: bool,
    idle: Mutex<Vec<Spare>>,
}

/// A session between two runs.
struct Spare {
    /// When it ran last; see [`budget::tick`].
    used: u64,
    session: Session,
    share: Share,
}

impl Sessions {
    /// Those of a model, of which one is made at once, to see that it can be.
    fn open(model: Model, starts: usize, variables: bool) -> Result<Arc<Sessions>> {
        let sessions = Sessions {
            model,
            starts,
            variables,
            idle: Mutex::default(),
        };
        let first = sessions.start()?;
        lock(&sessions.idle).push(first);
        let sessions = Arc::new(sessions);
        let me: Weak<Sessions> = Arc::downgrade(&sessions);
        budget::keeper(me);
        Ok(sessions)
    }

    /// A new session, once there is room for its variables.
    fn start(&self) -> Result<Spare> {
        let mut share = match self.starts {
            0 => Share::default(),
            n => budget::take(n).ok_or(StatError::MemoryBudget)?,
        };
        let session = self.model.session()?;
        share.holds(session.memory());
        Ok(Spare {
            used: budget::tick(),
            session,
            share,
        })
    }

    /// Runs x of the given shape through an idle session or a new one, and
    /// puts in had how much memory that may take.
    fn run(
        &self,
        (input, output): (&str, &str),
        x: &[f32],
        shape: &[usize],
        had: &mut Option<usize>,
    ) -> Result<Vec<f32>> {
        let kept = lock(&self.idle).pop();
        // A session that fails is thrown away, not kept.
        let mut s = kept.map_or_else(|| self.start(), Ok)?;
        let limit = s.share.limit();
        *had = Some(limit);
        s.session.set_memory_limit(limit);
        s.session.run(&[(input, Feed::Floats(x, shape))])?;
        let out = s.session.floats(output)?.to_vec();
        if self.variables {
            s.session.reset()?;
        }
        s.share.holds(s.session.memory());
        s.used = budget::tick();
        let mut idle = lock(&self.idle);
        if idle.len() < IDLE_SESSIONS {
            idle.push(s);
            drop(idle);
            budget::changed();
        }
        Ok(out)
    }
}

impl Idle for Sessions {
    fn kept(&self) -> Vec<(u64, usize)> {
        let idle = lock(&self.idle);
        idle.iter().map(|s| (s.used, s.share.bytes())).collect()
    }

    fn let_go(&self, used: u64) {
        let mut idle = lock(&self.idle);
        let at = idle.iter().position(|s| s.used == used);
        let gone = at.map(|at| idle.remove(at));
        drop(idle);
        drop(gone);
    }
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
        let starts = variables_size(&file).map_err(Error::of_weights)?;
        let engine = match Model::from_map(map.clone()) {
            Ok(model) => {
                let sessions = Sessions::open(model, starts, variables);
                Engine::Sessions(sessions.map_err(Error::of_weights)?)
            }
            Err(StatError::Unsupported(_)) if Program::load(&file).is_ok() => Engine::Interpreter,
            Err(e) => return Err(Error::from(e).of_weights()),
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
            too_little: AtomicUsize::new(0),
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
            Engine::Sessions(_) => "mimir",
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
        let names = (self.input.name.as_str(), self.output.as_str());
        let mut tries = 1..MOST_TRIES;
        loop {
            let mut had = None;
            let got = match &self.engine {
                Engine::Sessions(s) => s.run(names, x, &shape, &mut had),
                Engine::Interpreter => self.interpret(x, &shape, stop, &mut had),
            };
            // The questions of a batch that is too much are asked one by
            // one, so nothing has to go for it.
            let again = matches!(got, Err(Error::MemoryBudget(_))) && n == 1;
            if !again || !self.finds_more(had) || tries.next().is_none() {
                return got;
            }
        }
    }

    /// Whether a question that had too little memory can have more now:
    /// what is kept for later goes for it, unless all of that still gives
    /// no more than was too little before. `None` stands for a question
    /// that more wouldn't help.
    fn finds_more(&self, had: Option<usize>) -> bool {
        had.is_some_and(|had| {
            let before = self.too_little.fetch_max(had, Ordering::Relaxed);
            budget::make_room(before.max(had).saturating_add(1))
        })
    }

    /// Runs the file on the interpreter, which has to read its graph again
    /// each time: it borrows the file, so it can't be kept beside it.
    fn interpret(
        &self,
        x: &[f32],
        shape: &[usize],
        stop: &AtomicBool,
        had: &mut Option<usize>,
    ) -> Result<Vec<f32>> {
        /// The most it may ever take.
        const MOST: usize = mim::interp::DEFAULT_MAX_BYTES;
        let file = mim::File::parse(self.map.bytes())?;
        let limit = Share::default().limit();
        *had = Some(limit).filter(|l| *l < MOST);
        let program = Program::load(&file)?.max_bytes(limit.min(MOST));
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

/// The bytes that a session of a file's graph holds from its start: those of
/// its variables, which a run changes and so can't read in the file. For a
/// language model these are its key-value caches.
///
/// It fails with [`Error::MemoryBudget`] where making the session would, for
/// a variable that is larger than any may be.
pub(crate) fn variables_size(file: &mim::File<'_>) -> Result<usize> {
    if file.section(SectionKind::GRAPH).is_none() {
        return Ok(0);
    }
    let mut all = 0usize;
    for v in file.graph()?.values() {
        if v.kind != ValueKind::Variable {
            continue;
        }
        // Whatever isn't a half is held in 32 bits.
        let half = matches!(v.dtype, DType::F16 | DType::BF16);
        let each = if half { 2usize } else { 4 };
        let mut dims = v.shape.iter().map(|d| usize::try_from(d).ok());
        let size = dims.try_fold(each, |n, d| n.checked_mul(d?));
        let size = size.filter(|n| *n <= LARGEST_VARIABLE);
        all = size
            .and_then(|n| all.checked_add(n))
            .ok_or(StatError::MemoryBudget)?;
    }
    Ok(all)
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
