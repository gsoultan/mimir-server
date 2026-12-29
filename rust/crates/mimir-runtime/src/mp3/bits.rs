// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! Reading a frame bit by bit.

/// Bytes read bit by bit from the highest bit of each. Past the end there
/// are zeros.
#[derive(Clone)]
pub(super) struct Bits<'a> {
    bytes: &'a [u8],
    at: usize,
}

impl<'a> Bits<'a> {
    pub(super) fn new(bytes: &'a [u8]) -> Bits<'a> {
        Bits { bytes, at: 0 }
    }

    /// How many bits are read.
    pub(super) fn at(&self) -> usize {
        self.at
    }

    /// Goes on reading at the given bit.
    pub(super) fn go_to(&mut self, at: usize) {
        self.at = at;
    }

    pub(super) fn skip(&mut self, n: usize) {
        self.at += n;
    }

    /// The next 32 bits, which stay to be read.
    pub(super) fn peek(&self) -> u32 {
        let rest = self.bytes.get(self.at / 8..).unwrap_or(&[]);
        let mut next = [0; 8];
        for (to, b) in next.iter_mut().zip(rest) {
            *to = *b;
        }
        let shifted = u64::from_be_bytes(next) << (self.at % 8);
        (shifted >> 32) as u32
    }

    /// Reads a number of n bits, at most 32.
    pub(super) fn take(&mut self, n: u32) -> u32 {
        let v = self.peek().checked_shr(32 - n).unwrap_or(0);
        self.skip(n as usize);
        v
    }

    /// Reads one bit.
    pub(super) fn bit(&mut self) -> bool {
        self.take(1) == 1
    }
}
