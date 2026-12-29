// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! The machine's GPU. When there is one, the models made and taught from
//! then on compute there, but for the kinds that only know the processor.

use std::path::Path;

use ferrostat::engine::{set_default_device, Device};

use crate::log;

/// The kinds of GPU looked for: what people call each, the device, and the
/// file its driver makes, for the systems that have one.
const KINDS: [(&str, Device, &str); 3] = [
    ("NVIDIA", Device::Cuda(0), "/dev/nvidiactl"),
    ("AMD", Device::Rocm(0), "/dev/kfd"),
    ("Apple", Device::Metal, ""),
];

/// Has models compute on the first GPU of this machine; false when there is
/// none, or `most` is below zero, which asks for the processor. Called once
/// at start, before any model is made.
pub fn start(most: i64) -> bool {
    if most < 0 {
        return false;
    }
    for (kind, device, file) in KINDS {
        match set_default_device(device) {
            Ok(_) => {
                log::info("models compute on the GPU", &[("gpu", kind.into())]);
                if most > 1 {
                    log::warn(
                        "a training run uses one GPU; -gpus asks for more",
                        &[("gpus", most.into())],
                    );
                }
                return true;
            }
            // There is one, and it can't be used: the driver's libraries
            // may be missing, or this user may not open it.
            Err(why) if Path::new(file).exists() => log::warn(
                "a GPU is there but can't be used; models compute on the processor",
                &[("gpu", kind.into()), ("error", why.to_string().into())],
            ),
            Err(_) => {}
        }
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;
    use ferrostat::engine::default_device;

    #[test]
    fn below_zero_asks_for_the_processor() {
        assert!(!start(-1));
        assert_eq!(default_device(), Device::Cpu);
    }
}
