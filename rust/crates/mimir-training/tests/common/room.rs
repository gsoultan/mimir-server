// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! A group of workers in one process, for the tests of this crate and
//! those beside it.

use std::sync::{Barrier, Mutex};

use super::{Group, Result};

/// A group whose members are threads of this process.
pub struct Room {
    meet: Barrier,
    sums: Mutex<(Vec<f64>, f64)>,
}

pub struct Seat<'a> {
    room: &'a Room,
    rank: usize,
    size: usize,
}

impl Room {
    fn new(size: usize) -> Room {
        Room {
            meet: Barrier::new(size),
            sums: Mutex::default(),
        }
    }
}

impl Group for Seat<'_> {
    fn rank(&self) -> usize {
        self.rank
    }

    fn size(&self) -> usize {
        self.size
    }

    fn mean(&self, values: &[f32], weight: f64) -> Result<Vec<f32>> {
        {
            let mut sums = self.room.sums.lock().unwrap();
            sums.0.resize(values.len(), 0.0);
            for (s, &v) in sums.0.iter_mut().zip(values) {
                *s += f64::from(v) * weight;
            }
            sums.1 += weight;
        }
        self.room.meet.wait();
        let out = {
            let sums = self.room.sums.lock().unwrap();
            sums.0.iter().map(|&s| (s / sums.1) as f32).collect()
        };
        if self.room.meet.wait().is_leader() {
            *self.room.sums.lock().unwrap() = (Vec::new(), 0.0);
        }
        self.room.meet.wait();
        Ok(out)
    }
}

/// Runs f as each member of a group, all at once.
pub fn together<T: Send>(size: usize, f: impl Fn(&dyn Group) -> T + Sync) -> Vec<T> {
    let room = Room::new(size);
    std::thread::scope(|s| {
        let all: Vec<_> = (0..size)
            .map(|rank| {
                let (f, room) = (&f, &room);
                s.spawn(move || f(&Seat { room, rank, size }))
            })
            .collect();
        all.into_iter().map(|t| t.join().unwrap()).collect()
    })
}
