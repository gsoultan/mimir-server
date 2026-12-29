// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! Models that are a whole file, graph and all, such as one converted from
//! ONNX. The server's own (mimir-runtime) answers many at once and counts
//! what they hold; here one is asked at a time.

use std::sync::{Mutex, PoisonError};

use ferrostat::map::Map;
use ferrostat::model::{Feed, Model, Session};
use ferrostat::StatError;
use mim::interp::Program;
use mim::{DType, TensorRef};
use mimir_arch::{Error, Module, Spec};

type Result<T> = std::result::Result<T, Error>;

fn bad(why: impl std::fmt::Display) -> Error {
    Error::Weights(why.to_string())
}

/// A file that reads one input of numbers and is asked for its first
/// output.
pub struct Whole {
    map: Map,
    /// What the file calls its input, its type, and the shape of one
    /// question.
    input: String,
    dtype: DType,
    shape: Vec<usize>,
    width: usize,
    answers: usize,
    /// The memory a question is answered in; none for a file with an
    /// operation ferrostat lacks, which the mim crate's slower interpreter
    /// runs, as it knows them all.
    session: Option<Mutex<Session>>,
    model: Option<Model>,
    output: String,
}

impl Whole {
    /// Opens the file, and asks it once to learn how many numbers it
    /// answers with.
    pub fn open(spec: &Spec, weights: &[u8]) -> Result<Whole> {
        let map = Map::from_bytes(weights).map_err(bad)?;
        let file = mim::File::parse(map.bytes()).map_err(bad)?;
        let graph = file.graph().map_err(bad)?;
        let main = graph.main().ok_or_else(|| bad("the file has no graph"))?;
        let mut inputs = main.inputs().iter();
        let (Some(input), None) = (inputs.next(), inputs.next()) else {
            return Err(bad("the file doesn't have one input"));
        };
        let value = |i: u32| {
            usize::try_from(i)
                .ok()
                .and_then(|i| graph.value(i))
                .ok_or_else(|| bad("the graph names values it doesn't have"))
        };
        let input = value(input)?;
        let output = match main.outputs().iter().next() {
            Some(o) => value(o)?.name.to_owned(),
            None => return Err(bad("the file has no output")),
        };
        // A model takes several questions at once, or one as it is.
        let mut shape = spec.input_shape.clone();
        if input.shape.dims().count() > shape.len() {
            shape.insert(0, 1);
        }
        let model = match Model::from_map(map.clone()) {
            Ok(m) => Some(m),
            Err(StatError::Unsupported(_)) if Program::load(&file).is_ok() => None,
            Err(e) => return Err(bad(e)),
        };
        let session = model
            .as_ref()
            .map(Model::session)
            .transpose()
            .map_err(bad)?;
        let mut whole = Whole {
            input: input.name.to_owned(),
            dtype: input.dtype,
            width: spec.size(),
            shape,
            answers: 0,
            session: session.map(Mutex::new),
            model,
            output,
            map: map.clone(),
        };
        whole.answers = whole.one(&vec![0.0; whole.width])?.len();
        Ok(whole)
    }

    /// The answer to one question.
    fn one(&self, x: &[f32]) -> Result<Vec<f32>> {
        let (Some(session), Some(model)) = (&self.session, &self.model) else {
            return self.interpret(x);
        };
        let mut session = session.lock().unwrap_or_else(PoisonError::into_inner);
        let input = [(self.input.as_str(), Feed::Floats(x, &self.shape))];
        let done = session.run(&input);
        let out = done.and_then(|()| Ok(session.floats(&self.output)?.to_vec()));
        // The next question finds the file's variables as the file has
        // them, and nothing of one that failed.
        match &out {
            Ok(_) => session.reset().map_err(bad)?,
            Err(_) => *session = model.session().map_err(bad)?,
        }
        out.map_err(bad)
    }

    /// The answer by the interpreter, which borrows the file and so reads
    /// its graph again each time.
    fn interpret(&self, x: &[f32]) -> Result<Vec<f32>> {
        let file = mim::File::parse(self.map.bytes()).map_err(bad)?;
        let program = Program::load(&file).map_err(bad)?;
        let data: Vec<u8> = match self.dtype {
            DType::F64 => x.iter().flat_map(|&v| f64::from(v).to_le_bytes()).collect(),
            DType::F32 => x.iter().flat_map(|v| v.to_le_bytes()).collect(),
            of => return Err(bad(format!("the interpreter reads no {}", of.name()))),
        };
        let input = TensorRef::new(self.dtype, &self.shape, &data).map_err(bad)?;
        let mut session = program.session().map_err(bad)?;
        let outs = session.run(&[(&self.input, input)]).map_err(bad)?;
        let out = outs.at(0).ok_or_else(|| bad("the file gave no answer"))?;
        let (fours, eights) = (out.data.as_chunks().0, out.data.as_chunks().0);
        match out.dtype {
            DType::F32 => Ok(fours.iter().map(|b| f32::from_le_bytes(*b)).collect()),
            DType::F64 => Ok(eights
                .iter()
                .map(|b| f64::from_le_bytes(*b) as f32)
                .collect()),
            _ => Err(bad("the file doesn't answer with numbers")),
        }
    }
}

impl Module for Whole {
    fn width(&self) -> usize {
        self.width
    }

    fn answers(&self) -> usize {
        self.answers
    }

    fn run(&self, rows: &[f32], out: &mut [f32]) -> Result<()> {
        if self.width == 0 || self.answers == 0 {
            return Err(bad("a model of no numbers or no answers"));
        }
        let all = rows.chunks_exact(self.width);
        for (x, to) in all.zip(out.chunks_exact_mut(self.answers)) {
            let answer = self.one(x)?;
            if answer.len() != to.len() {
                return Err(bad("the file answers with another number of values"));
            }
            to.copy_from_slice(&answer);
        }
        Ok(())
    }
}
