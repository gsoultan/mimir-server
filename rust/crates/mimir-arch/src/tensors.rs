// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! A model file's weights by name, and its notes: what is read from a
//! `.mim` file and written into one.
//!
//! A model made of others keeps each one's weights under a name of its
//! own, "Yes.Leaf" beside "No.Leaf"; [`Tensors::part`] takes one out and
//! [`Tensors::put`] puts one in.

use std::collections::BTreeMap;
use std::io::Write;

use mim::{DType, Metadata, Value};

use crate::error::{Error, Result};
use crate::media::Shown;

/// The note that holds a learned model's shape, as JSON.
pub const SHAPE: &str = "mimir.shape";
/// The note that holds a designed model's layers.
pub const LAYERS: &str = "mimir.layers";
/// The note that holds how many of a photo's own dots a side the pieces are
/// that a photo model looks at closely (see [`crate::media::pieces`]).
pub const PIECE: &str = "mimir.piece";
/// The note that holds how a photo model is shown photos, as the number of a
/// [`Shown`]. The Go server's models have none.
pub const SHOWN: &str = "mimir.shown";
/// The note that names a model's outputs.
pub const LABELS: &str = "mimir.labels";

/// What the steps of a tensor kept in 8 bits are called behind its own name
/// (see [`Tensors::in_eight_bits`]).
const STEPS: &str = ".Steps";
/// Tensors of fewer numbers than this stay as they are: they are a small part
/// of a file.
const WORTH_IT: usize = 4096;

/// One tensor: its type, its shape and its little-endian bytes.
#[derive(Clone, Debug, PartialEq)]
pub struct Tensor {
    pub dtype: DType,
    pub dims: Vec<u64>,
    pub data: Vec<u8>,
}

impl Tensor {
    /// The numbers it holds, as 32-bit floats.
    pub fn floats(&self) -> Result<Vec<f32>> {
        let wrong = || Error::Weights(format!("a tensor of {:?}, not of numbers", self.dtype));
        Ok(match self.dtype {
            DType::F32 => words(&self.data).map(f32::from_le_bytes).collect(),
            DType::F64 => self
                .data
                .as_chunks()
                .0
                .iter()
                .map(|b| f64::from_le_bytes(*b) as f32)
                .collect(),
            DType::I32 => words(&self.data)
                .map(|b| i32::from_le_bytes(b) as f32)
                .collect(),
            _ => return Err(wrong()),
        })
    }

    /// The whole numbers it holds.
    pub fn ints(&self) -> Result<Vec<i64>> {
        Ok(match self.dtype {
            DType::I32 => words(&self.data)
                .map(|b| i64::from(i32::from_le_bytes(b)))
                .collect(),
            DType::I64 => self
                .data
                .as_chunks()
                .0
                .iter()
                .map(|b| i64::from_le_bytes(*b))
                .collect(),
            DType::U8 | DType::BOOL => self.data.iter().map(|&b| i64::from(b)).collect(),
            _ => {
                return Err(Error::Weights(format!(
                    "a tensor of {:?}, not of whole numbers",
                    self.dtype
                )))
            }
        })
    }

    /// A large one in 8 bits, and how much a step is in each of its rows (see
    /// [`Tensors::in_eight_bits`]). None for one to leave as it is.
    fn in_eight_bits(&self) -> Option<(Tensor, Vec<f32>)> {
        let rows = usize::try_from(*self.dims.first()?).ok()?;
        let size = self.data.len() / size_of::<f32>();
        if self.dtype != DType::F32 || self.dims.len() < 2 || size < WORTH_IT {
            return None;
        }
        let all = self.floats().ok()?;
        if all.iter().any(|v| !v.is_finite()) {
            return None;
        }
        let (mut data, mut steps) = (Vec::with_capacity(size), Vec::with_capacity(rows));
        for row in all.chunks(size.checked_div(rows)?.max(1)) {
            let most = row.iter().fold(0.0, |most: f32, v| most.max(v.abs()));
            let step = most / 127.0;
            let whole = |v: &f32| if step > 0.0 { (v / step).round() } else { 0.0 };
            data.extend(row.iter().flat_map(|v| (whole(v) as i8).to_le_bytes()));
            steps.push(step);
        }
        let small = Tensor {
            dtype: DType::I8,
            dims: self.dims.clone(),
            data,
        };
        Some((small, steps))
    }
}

fn words(b: &[u8]) -> impl Iterator<Item = [u8; 4]> + '_ {
    b.as_chunks().0.iter().copied()
}

/// Weights by name, sorted, and text notes.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Tensors {
    pub tensors: BTreeMap<String, Tensor>,
    pub notes: BTreeMap<String, String>,
}

impl Tensors {
    pub fn new() -> Tensors {
        Tensors::default()
    }

    /// Reads a file's weights and its text notes.
    pub fn read(file: &[u8]) -> Result<Tensors> {
        Tensors::read_those(file, |_| true)
    }

    /// The same, but only the weights of these names.
    pub(crate) fn read_those(file: &[u8], these: impl Fn(&str) -> bool) -> Result<Tensors> {
        let f = mim::File::parse(file)
            .map_err(|e| Error::Weights(format!("not a Mimir Model file: {e}")))?;
        let mut out = Tensors::new();
        for t in f.tensors().filter(|t| these(t.name)) {
            out.tensors.insert(
                t.name.to_owned(),
                Tensor {
                    dtype: t.dtype,
                    dims: t.shape.dims().to_vec(),
                    data: f.tensor_data(&t).to_vec(),
                },
            );
        }
        for (k, v) in f.metadata()?.iter() {
            if let Value::String(s) = v.to_owned() {
                out.notes.insert(k.to_owned(), s);
            }
        }
        Ok(out)
    }

    /// Writes them as a Mimir Model file.
    pub fn write(&self) -> Result<Vec<u8>> {
        let mut file = Vec::new();
        self.write_to(&mut file)?;
        Ok(file)
    }

    /// The same, a piece at a time.
    pub fn write_to(&self, out: impl Write) -> Result<()> {
        let mut about = Metadata::new();
        for (k, v) in &self.notes {
            about.insert(k.as_str(), Value::String(v.clone()));
        }
        let about = about.encode()?;
        let mut w = mim::Writer::new();
        for (name, t) in &self.tensors {
            w.add_tensor(name, t.dtype, &t.dims, &t.data)?;
        }
        if !self.notes.is_empty() {
            w.add_section(mim::SectionKind::METADATA, false, &about)?;
        }
        w.write_to(out)?;
        Ok(())
    }

    /// The shape noted (see [`SHAPE`]).
    pub fn shape(&self) -> Option<&str> {
        self.notes.get(SHAPE).map(String::as_str)
    }

    /// Notes the shape.
    pub fn with_shape(mut self, shape: impl Into<String>) -> Tensors {
        self.notes.insert(SHAPE.to_owned(), shape.into());
        self
    }

    /// The size of the pieces a photo model looks at, if it looks closely
    /// (see [`PIECE`]).
    pub fn piece(&self) -> Option<usize> {
        self.notes.get(PIECE)?.parse().ok().filter(|&n| n > 0)
    }

    /// How a photo model is shown photos (see [`SHOWN`]).
    pub fn shown(&self) -> Shown {
        let noted = self.notes.get(SHOWN).and_then(|n| n.parse().ok());
        noted.map_or(Shown::default(), Shown::of)
    }

    /// The part kept under name: its tensors, with `name.` taken off.
    pub fn part(&self, name: &str) -> Tensors {
        let from = format!("{name}.");
        Tensors {
            tensors: self
                .tensors
                .range(from.clone()..)
                .take_while(|(k, _)| k.starts_with(&from))
                .filter_map(|(k, t)| Some((k.strip_prefix(&from)?.to_owned(), t.clone())))
                .collect(),
            notes: BTreeMap::new(),
        }
    }

    /// Puts another model's tensors in under name.
    pub fn put(&mut self, name: &str, part: &Tensors) {
        for (k, t) in &part.tensors {
            self.tensors.insert(format!("{name}.{k}"), t.clone());
        }
    }

    /// Whether there is a tensor called name.
    pub fn has(&self, name: &str) -> bool {
        self.tensors.contains_key(name)
    }

    /// The tensor called name.
    pub fn tensor(&self, name: &str) -> Result<&Tensor> {
        self.tensors
            .get(name)
            .ok_or_else(|| Error::Weights(format!("the file has no {name}")))
    }

    /// The numbers of the tensor called name.
    pub fn floats(&self, name: &str) -> Result<Vec<f32>> {
        let t = self.tensor(name)?;
        if t.dtype != DType::I8 {
            return t.floats();
        }
        let steps = self.tensor(&format!("{name}{STEPS}"))?.floats()?;
        let each = t.data.len().checked_div(steps.len()).unwrap_or_default();
        if each == 0 || each * steps.len() != t.data.len() {
            return Err(Error::Weights(format!("{name} has the wrong steps")));
        }
        let rows = t.data.chunks(each).zip(steps);
        let row = |(row, step): (&[u8], f32)| {
            let whole = row.iter().map(|&b| f32::from(i8::from_le_bytes([b])));
            whole.map(|v| v * step).collect::<Vec<_>>()
        };
        Ok(rows.flat_map(row).collect())
    }

    /// The same weights in about a quarter of the room: each number of a large
    /// tensor as a whole number of steps, up to 127 either way. Every row, what
    /// one output is made of, has a step of its own, so that one with small
    /// numbers loses no more than one with large ones.
    ///
    /// What is read from them is a little off, so a model kept so is to be
    /// scored again. Only the networks of this crate can be kept so: kinds that
    /// compare rows read their file another way.
    pub fn in_eight_bits(&self) -> Tensors {
        let mut out = Tensors {
            notes: self.notes.clone(),
            ..Tensors::new()
        };
        for (name, t) in &self.tensors {
            let small = match t.in_eight_bits() {
                Some((small, steps)) => {
                    out.put_floats(&format!("{name}{STEPS}"), &[steps.len()], &steps);
                    small
                }
                None => t.clone(),
            };
            out.tensors.insert(name.clone(), small);
        }
        out
    }

    /// Those numbers, when there are len of them.
    pub fn floats_of(&self, name: &str, len: usize) -> Result<Vec<f32>> {
        let v = self.floats(name)?;
        if v.len() != len {
            return Err(Error::Weights(format!(
                "{name} holds {} numbers, not {len}",
                v.len()
            )));
        }
        Ok(v)
    }

    /// The whole numbers of the tensor called name.
    pub fn ints(&self, name: &str) -> Result<Vec<i64>> {
        self.tensor(name)?.ints()
    }

    /// Adds a tensor of 32-bit floats.
    pub fn put_floats(&mut self, name: &str, dims: &[usize], data: &[f32]) {
        self.tensors.insert(
            name.to_owned(),
            Tensor {
                dtype: DType::F32,
                dims: dims.iter().map(|&d| d as u64).collect(),
                data: data.iter().flat_map(|v| v.to_le_bytes()).collect(),
            },
        );
    }

    /// Adds a tensor of 32-bit whole numbers.
    pub fn put_ints(&mut self, name: &str, dims: &[usize], data: &[i32]) {
        self.tensors.insert(
            name.to_owned(),
            Tensor {
                dtype: DType::I32,
                dims: dims.iter().map(|&d| d as u64).collect(),
                data: data.iter().flat_map(|v| v.to_le_bytes()).collect(),
            },
        );
    }

    /// How many bytes the weights take.
    pub fn bytes(&self) -> usize {
        self.tensors.values().map(|t| t.data.len()).sum()
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    #[test]
    fn large_weights_fit_in_eight_bits() {
        // Rows of numbers up to 1, 10, 100 and none at all.
        let (rows, each) = (4, WORTH_IT / 4);
        let most = [1.0, 10.0, 100.0, 0.0f32];
        let number = |i: usize| (i as f32 * 0.7).sin() * most[i / each];
        let weight: Vec<f32> = (0..rows * each).map(number).collect();
        let mut t = Tensors::new().with_shape("{}");
        t.put_floats("Net.Weight", &[rows, 2, each / 2], &weight);
        t.put_floats("Net.Bias", &[3], &[0.1, 0.2, 0.3]);
        t.put_floats("Net.Long", &[WORTH_IT], &weight);
        t.put_ints("Net.Ways", &[2, WORTH_IT / 2], &[7; WORTH_IT]);

        let small = Tensors::read(&t.in_eight_bits().write().unwrap()).unwrap();
        assert_eq!(small.notes, t.notes);
        for same in ["Net.Bias", "Net.Long", "Net.Ways"] {
            assert_eq!(small.tensors[same], t.tensors[same], "{same}");
        }
        let of = &small.tensors["Net.Weight"];
        assert_eq!((of.data.len(), &of.dims), (rows * each, &vec![4, 2, 512]));
        let read = small.floats_of("Net.Weight", rows * each).unwrap();
        for (i, (now, was)) in read.iter().zip(&weight).enumerate() {
            // At most half a step off, in steps of its own row.
            let step = most[i / each] / 127.0;
            assert!((now - was).abs() <= step * 0.501, "{i}: {now} of {was}");
        }
        // As part of a model made of others it is the same.
        let mut many = Tensors::new();
        many.put("Yes", &small);
        assert_eq!(many.part("Yes").floats("Net.Weight").unwrap(), read);
        // And what is in 8 bits stays as it is.
        assert_eq!(small.in_eight_bits(), small);
    }

    #[test]
    fn eight_bits_without_their_steps_are_refused() {
        let mut t = Tensors::new();
        t.put_floats("W", &[2, WORTH_IT], &[1.0; 2 * WORTH_IT]);
        let small = t.in_eight_bits();
        let mut none = small.clone();
        none.tensors.remove("W.Steps");
        let e = none.floats("W").unwrap_err();
        assert!(e.to_string().contains("the file has no W.Steps"), "{e}");
        for wrong in [0, 3] {
            let mut t = small.clone();
            t.put_floats("W.Steps", &[wrong], &vec![1.0; wrong]);
            let e = t.floats("W").unwrap_err();
            assert!(e.to_string().contains("W has the wrong steps"), "{e}");
        }
    }

    #[test]
    fn numbers_that_are_none_stay_as_they_are() {
        let mut weight = vec![1.0; WORTH_IT];
        weight[9] = f32::NAN;
        let mut t = Tensors::new();
        t.put_floats("W", &[2, WORTH_IT / 2], &weight);
        let small = t.in_eight_bits();
        assert_eq!(small.tensors["W"].data, t.tensors["W"].data);
        assert!(!small.has("W.Steps"));
    }
}
