// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! Weights between a tape, where they learn, and a file, where they keep
//! the names and shapes that their model's family gives them.

use ferrostat::nn::{LayerNorm, Linear};
use ferrostat::tensor::{Tape, Var};
use mim::{DType, Metadata, SectionKind};
use mimir_data::gorand::Rand;

use crate::error::{Error, Result};

/// A matrix of these rows, row by row, turned to have them as columns.
pub(crate) fn transposed(m: &[f32], rows: usize) -> Vec<f32> {
    let cols = m.len().checked_div(rows).unwrap_or(0);
    let mut out = vec![0.0; m.len()];
    for (r, row) in m.chunks(cols.max(1)).enumerate() {
        for (c, &v) in row.iter().enumerate() {
            if let Some(o) = out.get_mut(c * rows + r) {
                *o = v;
            }
        }
    }
    out
}

/// Sets a weight of the tape from values, which are [out, in] when out is
/// given, as a file has them, and turned to the tape's [in, out].
pub(crate) fn put(tape: &mut Tape<f32>, p: Var, values: &[f32], out: Option<usize>) -> Result<()> {
    let (to, _) = tape.param_mut(p)?;
    if to.len() != values.len() {
        return Err(Error::Other(
            "a weight is of another size than its shape".into(),
        ));
    }
    match out {
        Some(rows) => to.copy_from_slice(&transposed(values, rows)),
        None => to.copy_from_slice(values),
    }
    Ok(())
}

/// n numbers drawn from N(0, std²), as Go draws them.
pub(crate) fn normal(rng: &mut Rand, std: f64, n: usize) -> Vec<f32> {
    (0..n).map(|_| (rng.norm_float64() * std) as f32).collect()
}

/// A tensor of a file: its name, shape and little-endian bytes.
pub(crate) type Tensor = (String, Vec<u64>, Vec<u8>);

/// The tensors of a file, gathered from a tape.
#[derive(Default)]
pub(crate) struct Named(pub Vec<Tensor>);

impl Named {
    /// A weight of the tape as it is, in the shape given.
    pub fn add(&mut self, name: &str, tape: &Tape<f32>, p: Var, shape: &[usize]) -> Result<()> {
        let values = tape.value(p)?.data();
        self.floats(name, values, shape)
    }

    /// A weight of the tape, [in, out], as the file's [out, in].
    pub fn turned(&mut self, name: &str, tape: &Tape<f32>, p: Var) -> Result<()> {
        let t = tape.value(p)?;
        let &[inp, out] = t.dims() else {
            return Err(Error::Other(format!("{name} is no matrix")));
        };
        self.floats(name, &transposed(t.data(), inp), &[out, inp])
    }

    /// A layer's weight and bias, as `<name>.weight` and `<name>.bias`.
    pub fn linear(&mut self, name: &str, tape: &Tape<f32>, l: &Linear) -> Result<()> {
        self.turned(&format!("{name}.weight"), tape, l.weight)?;
        if let Some(b) = l.bias {
            let n = tape.value(b)?.numel();
            self.add(&format!("{name}.bias"), tape, b, &[n])?;
        }
        Ok(())
    }

    /// A norm's scale and shift, as `<name>.weight` and `<name>.bias`.
    pub fn norm(&mut self, name: &str, tape: &Tape<f32>, n: &LayerNorm) -> Result<()> {
        let d = tape.value(n.gamma)?.numel();
        self.add(&format!("{name}.weight"), tape, n.gamma, &[d])?;
        self.add(&format!("{name}.bias"), tape, n.beta, &[d])
    }

    /// Values in a shape.
    pub fn floats(&mut self, name: &str, values: &[f32], shape: &[usize]) -> Result<()> {
        if shape.iter().product::<usize>() != values.len() {
            return Err(Error::Other(format!(
                "{name} is of another size than its shape"
            )));
        }
        let shape = shape.iter().map(|&d| d as u64).collect();
        let bytes = values.iter().flat_map(|v| v.to_le_bytes()).collect();
        self.0.push((name.to_owned(), shape, bytes));
        Ok(())
    }

    /// A Mimir Model file of the tensors and metadata.
    pub fn write(&self, metadata: &Metadata) -> Result<Vec<u8>> {
        let about = metadata.encode()?;
        let mut w = mim::Writer::new();
        for (name, shape, data) in &self.0 {
            w.add_tensor(name, DType::F32, shape, data)?;
        }
        w.add_section(SectionKind::METADATA, false, &about)?;
        Ok(w.to_vec()?)
    }
}

/// Comparison of the files taught here with those Go teaches from the same
/// small inputs (testdata/media_files.json).
#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
pub(crate) mod golden {
    use mim::{MetadataView, Value};
    use serde_json::Value as Json;

    /// Panics unless the file holds the tensors, in their shapes, and the
    /// metadata of Go's file named which.
    pub fn same_as_go(file: &[u8], which: &str) {
        let all: Json = serde_json::from_str(include_str!("../testdata/media_files.json")).unwrap();
        let go = &all[which];
        let f = mim::File::parse(file).unwrap();
        let mut ours: Vec<Json> = f
            .tensors()
            .map(|t| {
                let mut row = vec![Json::from(t.name)];
                row.extend(t.shape.dims().iter().map(|&d| Json::from(d)));
                Json::Array(row)
            })
            .collect();
        ours.sort_by(|a, b| a[0].as_str().cmp(&b[0].as_str()));
        assert_eq!(Json::Array(ours), go["tensors"], "{which}: tensors");
        let md = f.metadata().unwrap();
        let want = go["metadata"].as_object().unwrap();
        let keys: Vec<&str> = md.iter().map(|(k, _)| k).collect();
        assert_eq!(keys.len(), want.len(), "{which}: keys {keys:?}");
        for (k, w) in want {
            let got = json(&value(&md, k));
            let close = match (got.as_f64(), w.as_f64()) {
                (Some(a), Some(b)) => (a - b).abs() <= 1e-6 * b.abs().max(1e-12),
                _ => &got == w,
            };
            assert!(close, "{which}: {k}: ours {got}, Go's {w}");
        }
    }

    fn value(md: &MetadataView<'_>, key: &str) -> Value {
        md.get(key).map(|v| v.to_owned()).expect(key)
    }

    fn json(v: &Value) -> Json {
        match v {
            Value::Int(i) => Json::from(*i),
            Value::Uint(u) => Json::from(*u),
            Value::Float(f) => Json::from(*f),
            Value::Bool(b) => Json::from(*b),
            Value::String(s) => Json::from(s.as_str()),
            Value::Ints(v) => Json::from(v.clone()),
            Value::Floats(v) => Json::from(v.clone()),
            Value::Strings(v) => Json::from(v.clone()),
            other => panic!("no JSON for {other:?}"),
        }
    }
}
