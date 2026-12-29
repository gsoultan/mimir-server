// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! Turns at a model that does one thing at a time, since each run already
//! uses every core.

use std::sync::Arc;

use crate::cancel::{Cancel, Watched};
use crate::error::{Error, Result};
use crate::safe;

/// A model that callers use one after another. A caller who stops waiting
/// leaves the line.
pub(crate) struct Turn<T> {
    model: Arc<Watched<Option<T>>>,
    /// Makes the model anew from its weights.
    renew: fn(&T) -> ferrostat::Result<T>,
}

impl<T: Send + 'static> Turn<T> {
    pub fn new(model: T, renew: fn(&T) -> ferrostat::Result<T>) -> Turn<T> {
        Turn {
            model: Arc::new(Watched::new(Some(model))),
            renew,
        }
    }

    /// Runs f with the model once its turn comes. If f panics, the next
    /// caller finds the model made anew.
    pub fn take<R>(
        &self,
        cancel: &Cancel,
        what: &str,
        f: impl FnOnce(&mut T) -> Result<R>,
    ) -> Result<R> {
        let mut model = self.model.wait(cancel, Option::take)?;
        let got = cancel
            .check()
            .and_then(|()| safe::run(|| what.to_owned(), || f(&mut model)));
        if matches!(got, Err(Error::Panicked { .. })) {
            if let Ok(m) = (self.renew)(&model) {
                model = m;
            }
        }
        *self.model.lock() = Some(model);
        // Everyone who waits looks, since one of them may have left.
        self.model.ring();
        got
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{Duration, Instant};

    #[test]
    fn turns_come_one_at_a_time_and_survive_a_panic() {
        let turn = Turn::new(1, |_| Ok(100));
        let cancel = Cancel::new();
        let got = turn.take(&cancel, "counting", |n| {
            assert!(*n != 1, "one");
            Ok(())
        });
        assert_eq!(
            got.map_err(|e| e.to_string()),
            Err("internal error in counting: one".into())
        );
        std::thread::scope(|s| {
            for _ in 0..8 {
                s.spawn(|| {
                    let add = |n: &mut i32| {
                        let was = *n;
                        std::thread::sleep(Duration::from_millis(2));
                        *n = was + 1;
                        Ok(())
                    };
                    assert_eq!(turn.take(&Cancel::new(), "adding", add), Ok(()));
                });
            }
        });
        let slow = turn.take(&cancel, "waiting", |n| {
            assert_eq!(*n, 108);
            let late = Cancel::until(Instant::now() + Duration::from_millis(10));
            Ok(turn.take(&late, "never", |_| Ok(())))
        });
        assert_eq!(slow, Ok(Err(Error::DeadlineExceeded)));
    }
}
