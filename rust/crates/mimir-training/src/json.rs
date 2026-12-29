// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! JSON as the Go server writes it to the database: a whole number without
//! a fraction, `1` rather than `1.0`, and nothing where a list is null.

use std::io;

use serde::{Deserialize, Deserializer, Serialize};
use serde_json::ser::{CompactFormatter, Formatter};

/// The largest whole number written without a fraction; every one below it
/// is exact as an `f64`.
const WHOLE: f64 = 9.0e15;

/// Writes numbers as Go's `encoding/json` does.
struct Go;

impl Formatter for Go {
    fn write_f64<W: ?Sized + io::Write>(&mut self, w: &mut W, v: f64) -> io::Result<()> {
        if v.fract() == 0.0 && v.abs() < WHOLE {
            return CompactFormatter.write_i64(w, v as i64);
        }
        CompactFormatter.write_f64(w, v)
    }

    fn write_f32<W: ?Sized + io::Write>(&mut self, w: &mut W, v: f32) -> io::Result<()> {
        if v.fract() == 0.0 && f64::from(v.abs()) < WHOLE {
            return CompactFormatter.write_i64(w, v as i64);
        }
        CompactFormatter.write_f32(w, v)
    }
}

/// v as JSON; `{}` when it can't be written, which plain fields always can.
pub fn write<T: Serialize>(v: &T) -> String {
    let mut out = Vec::new();
    let mut to = serde_json::Serializer::with_formatter(&mut out, Go);
    match v.serialize(&mut to) {
        Ok(()) => String::from_utf8(out).unwrap_or_else(|_| "{}".into()),
        Err(_) => "{}".into(),
    }
}

/// Whether v is its type's empty value, which Go's `omitempty` leaves out.
pub(crate) fn empty<T: Default + PartialEq>(v: &T) -> bool {
    *v == T::default()
}

/// Reads null as the empty value, as Go does.
pub(crate) fn or_empty<'de, D, T>(d: D) -> Result<T, D::Error>
where
    D: Deserializer<'de>,
    T: Default + Deserialize<'de>,
{
    Ok(Option::<T>::deserialize(d)?.unwrap_or_default())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn numbers_are_written_as_go_writes_them() {
        assert_eq!(write(&vec![1.0, 0.5, -3.0, 1e-7, 0.0]), "[1,0.5,-3,1e-7,0]");
        assert_eq!(write(&2.0f32), "2");
    }
}
