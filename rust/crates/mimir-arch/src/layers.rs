// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! Hidden layers someone designed (Go's internal/arch/layers.go).

use crate::error::{Error, Result};

/// One step of a designed table model.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Layer {
    /// Learns patterns with this many numbers.
    Dense(usize),
    /// Forgets this share of them while it learns, so it doesn't memorise.
    Dropout(f64),
}

/// The bounds of a design.
pub const MAX_LAYERS: usize = 8;
pub const MAX_UNITS: usize = 1024;
pub const MAX_RATE: f64 = 0.9;

/// The hidden part of a table model nobody designed. Models taught before
/// it carry no layers in their file and keep the older shape, 4 numbers
/// per input between 16 and 256.
pub const DEFAULT: [Layer; 2] = [Layer::Dense(256), Layer::Dense(256)];

/// Whether ls can be built (Go's `CheckLayers`).
pub fn check(ls: &[Layer]) -> Result<()> {
    let bad = |m: String| Err(Error::Layers(m));
    if ls.len() > MAX_LAYERS {
        return bad(format!("at most {MAX_LAYERS} steps"));
    }
    let mut dense = false;
    for l in ls {
        match *l {
            Layer::Dense(units) => {
                if !(1..=MAX_UNITS).contains(&units) {
                    return bad(format!("a learn-patterns step has 1 to {MAX_UNITS} units"));
                }
                dense = true;
            }
            Layer::Dropout(rate) => {
                if rate.is_nan() || rate <= 0.0 || rate > MAX_RATE {
                    return bad("a forget step forgets more than 0% and at most 90%".into());
                }
            }
        }
    }
    if !ls.is_empty() && !dense {
        return bad("add at least one learn-patterns step".into());
    }
    Ok(())
}

/// Writes ls as "dense:64,dropout:0.1,dense:32" (Go's `FormatLayers`).
pub fn format(ls: &[Layer]) -> String {
    let parts: Vec<String> = ls
        .iter()
        .map(|l| match l {
            Layer::Dense(units) => format!("dense:{units}"),
            Layer::Dropout(rate) => format!("dropout:{}", mimir_data::gofmt::sprint_float(*rate)),
        })
        .collect();
    parts.join(",")
}

/// Reads what [`format`] writes; "" is no design (Go's `ParseLayers`).
pub fn parse(s: &str) -> Result<Vec<Layer>> {
    if s.is_empty() {
        return Ok(Vec::new());
    }
    let mut out = Vec::new();
    for p in s.split(',') {
        let wrong = || Error::Layers(mimir_data::text::go_quote(p));
        let (kind, v) = p.split_once(':').ok_or_else(wrong)?;
        out.push(match kind {
            "dense" => Layer::Dense(v.parse().map_err(|_| wrong())?),
            "dropout" => Layer::Dropout(mimir_data::plain::go_parse_float(v).ok_or_else(wrong)?),
            _ => {
                return Err(Error::Layers(format!(
                    "unknown step {}",
                    mimir_data::text::go_quote(kind)
                )))
            }
        });
    }
    check(&out)?;
    Ok(out)
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
mod tests {
    use super::*;

    #[test]
    fn a_design_reads_as_it_was_written() {
        let ls = [Layer::Dense(64), Layer::Dropout(0.1), Layer::Dense(32)];
        assert_eq!(format(&ls), "dense:64,dropout:0.1,dense:32");
        assert_eq!(parse(&format(&ls)).unwrap(), ls);
        assert_eq!(parse("").unwrap(), []);
        for (bad, why) in [
            ("dense", "\"dense\""),
            ("wide:3", "unknown step \"wide\""),
            ("dropout:0.5", "add at least one learn-patterns step"),
            ("dense:5000", "a learn-patterns step has 1 to 1024 units"),
            (
                "dense:5,dropout:1",
                "a forget step forgets more than 0% and at most 90%",
            ),
        ] {
            assert_eq!(parse(bad).unwrap_err().message(), why);
        }
    }
}
