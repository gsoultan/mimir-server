// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! What a call keeps until its answer has gone out. A handler is done as
//! soon as its answer has been taken over from it, but a large one stays in
//! memory until the caller has taken nearly all of it. What bounds how many
//! of those there are has to last as long. So [`until_sent`] goes around
//! what hands the answer to the caller, a little at a time: see
//! [`crate::obs::watched`].

use std::any::Any;
use std::cell::RefCell;
use std::future::{poll_fn, Future};
use std::mem::swap;
use std::pin::pin;

type Kept = Vec<Box<dyn Any>>;

thread_local! {
    /// What the call that is running on this thread keeps; `None` when none
    /// is that says when its answer has gone.
    static HERE: RefCell<Option<Kept>> = const { RefCell::new(None) };
}

/// Keeps `what` until the answer to the call that is running now has been
/// sent but for its last piece, or its caller has gone. Outside such a call
/// it is let go at once: nothing would ever do so later.
pub fn keep(what: impl Any) {
    let left = HERE.with_borrow_mut(|kept| match kept {
        Some(kept) => {
            kept.push(Box::new(what));
            None
        }
        None => Some(what),
    });
    drop(left);
}

/// `kept` is what [`keep`] adds to, for as long as this lives.
struct Running<'a>(&'a mut Option<Kept>);

impl<'a> Running<'a> {
    fn new(kept: &'a mut Option<Kept>) -> Running<'a> {
        HERE.with_borrow_mut(|here| swap(here, kept));
        Running(kept)
    }
}

impl Drop for Running<'_> {
    fn drop(&mut self) {
        HERE.with_borrow_mut(|here| swap(here, self.0));
    }
}

/// Runs a call, and lets go of what it said to [`keep`] once it is over.
pub async fn until_sent<T>(call: impl Future<Output = T>) -> T {
    let mut kept = Some(Kept::new());
    let mut call = pin!(call);
    poll_fn(|cx| {
        let _running = Running::new(&mut kept);
        call.as_mut().poll(cx)
    })
    .await
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    use std::panic::{catch_unwind, AssertUnwindSafe};
    use std::rc::Rc;

    use kinetio::sync::oneshot;
    use kinetio::yield_now;

    #[test]
    fn what_is_kept_lasts_as_long_as_its_call() {
        kinetio::block_on(async {
            let (one, two) = (Rc::new(()), Rc::new(()));
            let (go, wait) = oneshot::channel::<()>();
            let long = kinetio::spawn(until_sent({
                let one = one.clone();
                async move {
                    keep(one);
                    wait.await
                }
            }));
            // Another call on the same core, meanwhile.
            until_sent(async {
                keep(two.clone());
                yield_now().await;
                assert_eq!(Rc::strong_count(&two), 2);
            })
            .await;
            assert_eq!((Rc::strong_count(&one), Rc::strong_count(&two)), (2, 1));
            go.send(()).unwrap();
            long.await.unwrap().unwrap();
            assert_eq!(Rc::strong_count(&one), 1);
        });
    }

    #[test]
    fn a_call_that_breaks_off_keeps_nothing() {
        let kept = Rc::new(());
        let broken = catch_unwind(AssertUnwindSafe(|| {
            kinetio::block_on(until_sent(async {
                keep(kept.clone());
                std::panic::resume_unwind(Box::new("broken"));
            }))
        }));
        assert!(broken.is_err());
        assert_eq!(Rc::strong_count(&kept), 1);
        HERE.with_borrow(|here| assert!(here.is_none()));
    }

    #[test]
    fn nothing_is_kept_where_nothing_would_let_it_go() {
        let kept = Rc::new(());
        keep(kept.clone());
        assert_eq!(Rc::strong_count(&kept), 1);
    }
}
