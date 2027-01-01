// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! The id every request has: the caller's `X-Request-Id` when it is a sensible
//! one, else a new one. It goes back with the answer, and every line logged
//! while the request is worked on carries it, so that one can be found from
//! the other.

use std::cell::RefCell;
use std::future::{poll_fn, Future};
use std::rc::Rc;

/// The header an id arrives and leaves in.
pub const HEADER: &str = "x-request-id";

/// The longest id taken from a caller; a longer one is replaced.
const LONGEST: usize = 128;

thread_local! {
    /// The id of the request this core is working on right now.
    static CURRENT: RefCell<Option<Rc<str>>> = const { RefCell::new(None) };
}

/// The id of a request that sent `given`.
pub fn of(given: Option<&str>) -> Rc<str> {
    match given {
        Some(id) if is_valid(id) => Rc::from(id),
        _ => {
            let mut room = uuid::Uuid::encode_buffer();
            Rc::from(&*uuid::Uuid::new_v4().hyphenated().encode_lower(&mut room))
        }
    }
}

/// Takes the ids proxies and clients commonly send (UUIDs, hex, base64) and
/// nothing that could break a log line or a header.
fn is_valid(id: &str) -> bool {
    let fine = |c: u8| c.is_ascii_alphanumeric() || b"-_.:+/=".contains(&c);
    !id.is_empty() && id.len() <= LONGEST && id.bytes().all(fine)
}

/// The id of the request being worked on, if one is.
pub fn current() -> Option<Rc<str>> {
    CURRENT.try_with(|c| c.try_borrow().ok()?.clone()).ok()?
}

/// Puts back the id there was before, however the work in between ended.
struct Before(Option<Rc<str>>);

impl Drop for Before {
    fn drop(&mut self) {
        set(self.0.take());
    }
}

/// Makes `id` the current one, and gives the one before.
fn set(id: Option<Rc<str>>) -> Option<Rc<str>> {
    let swap = |c: &RefCell<Option<Rc<str>>>| {
        let mut current = c.try_borrow_mut().ok()?;
        std::mem::replace(&mut *current, id)
    };
    CURRENT.try_with(swap).ok()?
}

/// Does `work` as part of the request `id`.
pub fn within<T>(id: &Rc<str>, work: impl FnOnce() -> T) -> T {
    let _before = Before(set(Some(id.clone())));
    work()
}

/// [`within`], for work that waits: other requests' work comes in between.
pub async fn carrying<T>(id: Rc<str>, work: impl Future<Output = T>) -> T {
    let mut work = std::pin::pin!(work);
    poll_fn(|cx| within(&id, || work.as_mut().poll(cx))).await
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use super::*;

    #[test]
    fn sensible_ids_are_kept() {
        for id in ["abc-123_DEF.4:5", "0b8c1f1e-5f5a-4bd4-9d0f-1c2a3b4c5d6e"] {
            assert_eq!(&*of(Some(id)), id);
        }
        let long = "a".repeat(129);
        for id in ["", "a b", "a\nlevel=error", &long, "é"] {
            let made = of(Some(id));
            assert_ne!(&*made, id);
            assert!(is_valid(&made) && made.len() == 36, "{made}");
        }
        assert_ne!(of(None), of(None));
        assert_eq!(of(Some(&"a".repeat(128))).len(), 128);
    }

    #[test]
    fn work_carries_its_own_id() {
        assert_eq!(current(), None);
        let id = |s: &str| -> Rc<str> { Rc::from(s) };
        kinetio::Runtime::new().unwrap().block_on(async {
            let one = carrying(id("one"), async {
                assert_eq!(current().as_deref(), Some("one"));
                kinetio::time::sleep(std::time::Duration::from_millis(5)).await;
                current()
            });
            let two = carrying(id("two"), async {
                kinetio::time::sleep(std::time::Duration::from_millis(2)).await;
                current()
            });
            let (one, two) = kinetio::future::join(one, two).await;
            assert_eq!((one, two), (Some(id("one")), Some(id("two"))));
        });
        assert_eq!(current(), None);
        within(&id("a"), || {
            within(&id("b"), || assert_eq!(current().as_deref(), Some("b")));
            assert_eq!(current().as_deref(), Some("a"));
        });
        assert_eq!(current(), None);
    }
}
