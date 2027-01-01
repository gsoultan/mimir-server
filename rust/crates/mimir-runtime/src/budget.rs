// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! How much memory the models' arithmetic may take.
//!
//! Each engine of ferrostat counts its own memory, so the one budget there
//! is, is shared out here: every engine holds a [`Share`], and may take what
//! the others leave. Work that would go past it fails with
//! [`Error::MemoryBudget`](crate::Error::MemoryBudget) before it
//! allocates. Two runs that start at the same moment may be promised the
//! same bytes; the budget is then passed by what one of them takes.
//!
//! A conversation is too large for that: its cache takes hundreds of
//! megabytes, all of them before its first word. So nothing of it is
//! allocated before it has room, which it asks for from a [`Place`] in
//! line. What is only kept for later goes first ([`Idle`]), the least
//! recently used before the rest. If that isn't enough, it waits for
//! something under way to end. Those behind it that fit go on meanwhile,
//! but only for a minute ([`PASSED_BY`]), so that one who needs much isn't
//! passed by for ever. Whoever waits holds no room, so nobody ever waits
//! for one who waits. While memory is short ([`set_memory_short`]), little
//! is kept in the first place.

use std::collections::VecDeque;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, LazyLock, MutexGuard, Weak};
use std::time::{Duration, Instant};

use crate::cancel::{Cancel, Watched};
use crate::error::{Error, Result};

static BUDGET: LazyLock<Arc<Watched<Budget>>> = LazyLock::new(Arc::default);

/// Counts uses; see [`tick`].
static CLOCK: AtomicU64 = AtomicU64::new(0);

/// The least a critical level cuts the compute budget to.
const MIN_THROTTLED: u64 = 64 << 20;

/// What the engines may take when no budget is set, ferrostat's own measure
/// for a value: a damaged or hostile file may declare values of any size.
const NO_BUDGET: usize = 64 << 30;

/// How long a conversation waits while memory is so short that it wouldn't
/// fit alone. What is under way ends by itself, but this may last.
const PATIENCE: Duration = Duration::from_secs(30);

/// How long others may go before one that waits for more than there is. From
/// then on they wait behind it, until what is under way has left it room.
const PASSED_BY: Duration = Duration::from_secs(60);

/// How long whoever waits lets changes pass before looking again. Models
/// that answer thousands of questions a second change what is held each
/// time.
const LOOKS: Duration = Duration::from_millis(5);

/// The budget and who holds what of it. Its lock is held for a few steps
/// only, and no other lock is taken under it.
#[derive(Default)]
struct Budget {
    /// The bound in bytes as it is now, and while memory isn't short; 0 for
    /// none.
    now: u64,
    normal: u64,
    /// Whether memory is short, so that little is kept for later.
    short: bool,
    /// What all shares hold together.
    held: usize,
    /// Raised when whoever waits may find room where there was none.
    changes: u64,
    /// The conversations about to start, in the order they came: as many as
    /// there are threads that wait.
    line: VecDeque<Waiting>,
    /// The number of the last place in line.
    places: u64,
    /// Who keeps something for later.
    keepers: Vec<Weak<dyn Idle>>,
}

/// A conversation about to start.
struct Waiting {
    place: u64,
    /// The bytes it starts with, unless it finds them ready.
    bytes: usize,
    since: Instant,
}

impl Budget {
    /// Whether one that came before place has waited for so long that it
    /// goes first. One that wouldn't fit even alone holds nobody up.
    fn is_held_up(&self, place: u64, now: Instant) -> bool {
        let long = |w: &Waiting| now.saturating_duration_since(w.since) >= PASSED_BY;
        self.before(place)
            .any(|w| w.bytes <= bytes_of(self.now) && long(w))
    }

    /// Whether whoever has place may take room now, with kept bytes of what
    /// is held only kept for later: those before it that fit go first.
    fn is_turn(&self, place: u64, kept: usize, now: Instant) -> bool {
        let fits = |w: &Waiting| self.missing(w.bytes) <= kept;
        !self.is_held_up(place, now) && !self.before(place).any(fits)
    }

    /// Those in line before place.
    fn before(&self, place: u64) -> impl Iterator<Item = &Waiting> {
        self.line.iter().take_while(move |w| w.place != place)
    }

    /// How many bytes are missing for this many more.
    fn missing(&self, bytes: usize) -> usize {
        let held = self.held.saturating_add(bytes);
        held.saturating_sub(bytes_of(self.now))
    }

    /// Whether this many bytes are free beside what all those in line start
    /// with. Each of them stands there for a moment, even with plenty free,
    /// so that someone is in line doesn't say that room is short.
    fn can_spare(&self, bytes: usize) -> bool {
        let wanted = self.line.iter().map(|w| w.bytes);
        self.missing(wanted.fold(bytes, usize::saturating_add)) == 0
    }

    /// Gives away bytes that were looked for.
    fn give(&mut self, bytes: usize) -> Share {
        self.held = self.held.saturating_add(bytes);
        Share {
            held: bytes,
            given: bytes,
        }
    }

    /// Has whoever waits look again.
    fn changed(&mut self) {
        self.changes = self.changes.wrapping_add(1);
        if !self.line.is_empty() {
            BUDGET.ring();
        }
    }
}

/// A bound as the bytes it leaves.
fn bytes_of(bound: u64) -> usize {
    match bound {
        0 => NO_BUDGET,
        b => usize::try_from(b).unwrap_or(usize::MAX),
    }
}

/// Bounds the memory the models' computations may hold to bytes. 0 removes
/// the bound.
pub fn set_compute_budget(bytes: u64) {
    set(bytes, bytes);
}

/// Sets the budget to [`compute_budget_at`] of a normal budget of normal
/// bytes. A conversation that fits the normal budget, but not what is left
/// of it now, waits a while before it is turned away; one that wouldn't fit
/// even then is refused at once.
pub fn set_compute_budget_at(critical: bool, normal: u64) {
    set(compute_budget_at(critical, normal), normal);
}

fn set(now: u64, normal: u64) {
    let mut b = BUDGET.lock();
    (b.now, b.normal) = (now, normal);
    b.changed();
}

/// Says whether memory is short. While it is, models keep little for their
/// next uses: what is put aside goes at once if it leaves more than half of
/// the budget held. It would keep memory short with nobody using it. What
/// is kept already goes with [`Cache::shed`](crate::Cache::shed).
pub fn set_memory_short(short: bool) {
    BUDGET.lock().short = short;
}

/// Whether memory was said to be short.
pub fn memory_short() -> bool {
    BUDGET.lock().short
}

/// The bound that is set, 0 for none. Training takes the same one.
pub fn compute_budget() -> u64 {
    BUDGET.lock().now
}

/// The compute budget for a normal budget of normal bytes: a quarter of it
/// while memory is critically short, though not under 64 MiB, so that work
/// goes on in smaller pieces rather than stopping.
pub fn compute_budget_at(critical: bool, normal: u64) -> u64 {
    if critical {
        normal.min((normal / 4).max(MIN_THROTTLED))
    } else {
        normal
    }
}

/// How many bytes of the budget are held now: by what runs, and by what is
/// kept for the next run or the next turn of a chat.
pub fn compute_in_use() -> u64 {
    BUDGET.lock().held as u64
}

/// The most that one conversation can ever have: the whole budget while
/// memory isn't short.
pub(crate) fn most() -> usize {
    bytes_of(BUDGET.lock().normal)
}

/// What one engine holds of the budget.
#[derive(Debug, Default)]
pub(crate) struct Share {
    held: usize,
    /// What it was given before it started. That stays its own, whatever it
    /// uses of it and however the budget is cut meanwhile, so that an
    /// answer under way is written to its end.
    given: usize,
}

impl Share {
    /// The most the engine may hold now, with what it holds already.
    pub fn limit(&self) -> usize {
        let b = BUDGET.lock();
        let others = b.held.saturating_sub(self.held);
        bytes_of(b.now).saturating_sub(others).max(self.given)
    }

    /// Says how much the engine holds now.
    pub fn holds(&mut self, bytes: usize) {
        let bytes = bytes.max(self.given);
        if bytes == self.held {
            return;
        }
        let mut b = BUDGET.lock();
        b.held = b.held.saturating_sub(self.held).saturating_add(bytes);
        if bytes < self.held {
            b.changed();
        }
        self.held = bytes;
    }

    /// How many bytes it counts for.
    pub fn bytes(&self) -> usize {
        self.held
    }
}

impl Drop for Share {
    fn drop(&mut self) {
        self.given = 0;
        self.holds(0);
    }
}

/// The time by the clock of uses, which only says what came before what.
/// It is one clock for all models, and no two uses are at the same time.
pub(crate) fn tick() -> u64 {
    CLOCK.fetch_add(1, Ordering::Relaxed) + 1
}

/// Keeps things between their uses which it can do without: the next use is
/// then slower, but not different.
pub(crate) trait Idle: Send + Sync {
    /// What it keeps: when each was last used by [`tick`], and the bytes it
    /// holds of the budget. What is in use isn't kept.
    fn kept(&self) -> Vec<(u64, usize)>;

    /// Lets go of what was last used then, if it is still kept.
    fn let_go(&self, used: u64);
}

/// Has k asked for what it keeps whenever room is short, until it is gone.
/// Whoever is asked calls [`changed`] when it keeps something more.
pub(crate) fn keeper(k: Weak<dyn Idle>) {
    let mut b = BUDGET.lock();
    b.keepers.retain(|k| k.strong_count() > 0);
    b.keepers.push(k);
    // It may keep something already.
    b.changed();
}

/// Says that something was put aside that may go. While memory is short, it
/// goes now if it is too much.
pub(crate) fn changed() {
    let mut b = BUDGET.lock();
    b.changed();
    let short = b.short;
    drop(b);
    if short {
        shed();
    }
}

/// Something kept for later, and by whom.
struct Kept {
    used: u64,
    bytes: usize,
    by: Arc<dyn Idle>,
}

impl Kept {
    fn let_go(&self) {
        self.by.let_go(self.used);
    }
}

/// Everything that is kept, the least recently used first.
fn kept() -> Vec<Kept> {
    // Upgraded under the lock, but asked without it: they have locks too.
    let keepers: Vec<_> = BUDGET
        .lock()
        .keepers
        .iter()
        .filter_map(Weak::upgrade)
        .collect();
    let mut all = Vec::new();
    for by in &keepers {
        let some = by.kept().into_iter().filter(|(_, bytes)| *bytes > 0);
        all.extend(some.map(|(used, bytes)| Kept {
            used,
            bytes,
            by: Arc::clone(by),
        }));
    }
    all.sort_unstable_by_key(|k| k.used);
    all
}

fn bytes_in(all: &[Kept]) -> usize {
    all.iter().fold(0, |n, k| n.saturating_add(k.bytes))
}

/// How many bytes are only kept for the models' next uses, such as the
/// caches of chats that have ended.
pub fn kept_for_later() -> u64 {
    bytes_in(&kept()) as u64
}

/// Lets go of so many bytes of what is only kept, or a little more, and says
/// how many: the least recently used first. For memory that others need,
/// which the models' own budget knows nothing of.
pub fn let_go_of_kept(bytes: u64) -> u64 {
    let mut freed = 0u64;
    for k in kept() {
        if freed >= bytes {
            break;
        }
        k.let_go();
        freed = freed.saturating_add(k.bytes as u64);
    }
    freed
}

/// What of all that is kept has to go for bytes more: the least recently
/// used, and no more of it than that takes. None when even all of it
/// wouldn't do.
fn going(mut all: Vec<Kept>, bytes: usize) -> Vec<Kept> {
    let mut freed = 0usize;
    let last = all.iter().position(|k| {
        freed = freed.saturating_add(k.bytes);
        freed >= bytes
    });
    all.truncate(last.map_or(0, |last| last + 1));
    all
}

/// The budget with bytes free, for which what is kept goes if need be;
/// `None` if even that isn't enough, and then nothing goes.
fn cleared(bytes: usize) -> Option<MutexGuard<'static, Budget>> {
    loop {
        let b = BUDGET.lock();
        let missing = b.missing(bytes);
        if missing == 0 {
            return Some(b);
        }
        drop(b);
        let going = going(kept(), missing);
        if going.is_empty() {
            return None;
        }
        going.iter().for_each(Kept::let_go);
    }
}

/// Whether bytes fit beside what is in use. What is only kept goes for
/// them if need be. It never waits.
pub(crate) fn make_room(bytes: usize) -> bool {
    cleared(bytes).is_some()
}

/// As [`make_room`], and gives the bytes.
pub(crate) fn take(bytes: usize) -> Option<Share> {
    cleared(bytes).map(|mut b| b.give(bytes))
}

/// Lets go of what is kept, the least recently used first, until no more
/// than half of the budget is held. For when memory runs short: what is
/// kept for later would keep it so. A sixteenth of the budget may stay
/// beside whatever is in use, since so little frees nothing that counts,
/// and small models would work slower for it.
pub(crate) fn shed() {
    let (held, now) = {
        let b = BUDGET.lock();
        (b.held, bytes_of(b.now))
    };
    if held <= now / 2 {
        return;
    }
    let all = kept();
    let mut stays = bytes_in(&all);
    let in_use = held.saturating_sub(stays);
    let may = (now / 2).saturating_sub(in_use).max(now / 16);
    for k in all {
        if stays <= may {
            return;
        }
        k.let_go();
        stays = stays.saturating_sub(k.bytes);
    }
}

/// Bytes that are free and that nobody in line needs. It never waits.
pub(crate) fn spare(bytes: usize) -> Option<Share> {
    let mut b = BUDGET.lock();
    b.can_spare(bytes).then(|| b.give(bytes))
}

/// A place in the line of conversations about to start.
pub(crate) struct Place {
    place: u64,
    bytes: usize,
}

/// Takes the last place in line, for a conversation that starts with so many
/// bytes. It never waits.
pub(crate) fn line_up(bytes: usize) -> Place {
    let mut b = BUDGET.lock();
    b.places += 1;
    let place = b.places;
    b.line.push_back(Waiting {
        place,
        bytes,
        since: Instant::now(),
    });
    Place { place, bytes }
}

impl Drop for Place {
    fn drop(&mut self) {
        let mut b = BUDGET.lock();
        b.line.retain(|w| w.place != self.place);
        b.changed();
    }
}

/// What a conversation starts with.
pub(crate) enum Room<T> {
    /// Bytes that nobody else holds.
    New(Share),
    /// Something the asker has already, with the bytes it holds.
    Kept(T),
}

impl Place {
    /// Waits while someone before it goes first: one that fits in what is
    /// free or only kept for later, or one that has waited for so long that
    /// nobody may go before it any more. That holds even for an asker that
    /// finds its bytes ready, since these are what the other waits for.
    pub fn turn(&self, cancel: &Cancel) -> Result<()> {
        if BUDGET.lock().before(self.place).next().is_none() {
            return Ok(());
        }
        let _hook = BUDGET.ring_on(cancel);
        loop {
            cancel.check()?;
            // Whatever changes from here on has it look again.
            let seen = BUDGET.lock().changes;
            let kept = bytes_in(&kept());
            let b = BUDGET.lock();
            if b.is_turn(self.place, kept, Instant::now()) {
                return Ok(());
            }
            until_changed(b, seen, cancel, None)?;
        }
    }

    /// Waits until its bytes fit beside what is in use, and gives them. What
    /// is kept for later goes for them. Should the asker's own be among it,
    /// mine may take that back instead by when it was used last, and all
    /// the rest stays. If there says meanwhile that the asker has what it
    /// needs, it does with that.
    ///
    /// The wait ends with that for what is under way, which ends by itself,
    /// or once cancel says stop; when even an empty budget wouldn't do, as
    /// while memory is critically short, after [`PATIENCE`] with
    /// [`Error::LowMemory`].
    pub fn room<T>(
        &self,
        cancel: &Cancel,
        there: impl Fn() -> Option<T>,
        mine: impl Fn(u64) -> Option<T>,
    ) -> Result<Room<T>> {
        let _hook = BUDGET.ring_on(cancel);
        let mut short: Option<Instant> = None;
        loop {
            cancel.check()?;
            // Whatever changes from here on has it look again.
            let seen = BUDGET.lock().changes;
            if let Some(there) = there() {
                return Ok(Room::Kept(there));
            }
            let kept = kept();
            let now = Instant::now();
            let mut b = BUDGET.lock();
            let turn = b.is_turn(self.place, bytes_in(&kept), now);
            let missing = b.missing(self.bytes);
            if turn && missing == 0 {
                return Ok(Room::New(b.give(self.bytes)));
            }
            let alone = self.bytes <= bytes_of(b.now);
            drop(b);

            let going = match turn {
                true => going(kept, missing),
                false => Vec::new(),
            };
            if let Some(mine) = going.iter().find_map(|k| mine(k.used)) {
                return Ok(Room::Kept(mine));
            }
            if !going.is_empty() {
                going.iter().for_each(Kept::let_go);
                continue;
            }

            short = (!alone).then(|| short.unwrap_or(now));
            let patience = short.map(|since| since + PATIENCE);
            if patience.is_some_and(|until| now >= until) {
                return Err(Error::LowMemory(String::new()));
            }
            until_changed(BUDGET.lock(), seen, cancel, patience)?;
        }
    }
}

/// Sleeps until something has changed since it was last seen, cancel says
/// stop or the time is up, and a moment longer, for what else changes.
fn until_changed(
    b: MutexGuard<'_, Budget>,
    seen: u64,
    cancel: &Cancel,
    until: Option<Instant>,
) -> Result<()> {
    // Looked at under the lock, which whoever says stop takes too before the
    // bell rings.
    cancel.check()?;
    if b.changes == seen {
        let until = [until, cancel.deadline()].into_iter().flatten().min();
        drop(BUDGET.sleep(b, until));
    } else {
        drop(b);
    }
    std::thread::sleep(LOOKS);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Those behind one that needs more than there is go on, but not when it
    /// has waited for a minute, or when it fits.
    #[test]
    fn those_who_fit_pass_one_that_waits_but_not_for_ever() {
        let begun = Instant::now();
        let line = [(1, 600), (2, 600), (3, 100), (4, 100)];
        let mut b = Budget {
            now: 1000,
            held: 850,
            line: line
                .map(|(place, bytes)| Waiting {
                    place,
                    bytes,
                    since: begun + Duration::from_secs(place),
                })
                .into(),
            ..Budget::default()
        };
        // Who may take what is free, of those who fit in it.
        let go = |b: &Budget, kept: usize, after: u64| {
            let now = begun + Duration::from_secs(after);
            let may = |w: &&Waiting| b.missing(w.bytes) <= kept && b.is_turn(w.place, kept, now);
            b.line.iter().find(may).map(|w| w.place)
        };
        assert_eq!(go(&b, 0, 5), Some(3));
        assert!(!b.is_turn(4, 0, begun), "the one before it fits as well");
        // A minute after the first one came nobody passes it.
        assert_eq!(go(&b, 0, 60), Some(3));
        assert_eq!(go(&b, 0, 61), None);
        assert!(b.is_held_up(4, begun + Duration::from_secs(61)));
        // It takes the room once there is enough, also what is only kept.
        assert_eq!(go(&b, 450, 61), Some(1));
        assert_eq!(go(&b, 450, 5), Some(1));
        b.held = 300;
        assert_eq!(go(&b, 0, 61), Some(1));
        // One that wouldn't fit alone holds nobody up, however long.
        (b.now, b.held) = (250, 100);
        assert_eq!(go(&b, 0, 300), Some(3));
        b.line.pop_front();
        b.line.pop_front();
        assert_eq!(go(&b, 0, 300), Some(3));
        assert!(b.is_held_up(4, begun + Duration::from_secs(300)));
    }

    /// Bytes are only spare when those in line have room beside them.
    #[test]
    fn what_those_in_line_need_is_not_spare() {
        let waits = |bytes| Waiting {
            place: 1,
            bytes,
            since: Instant::now(),
        };
        let mut b = Budget {
            now: 1000,
            held: 500,
            ..Budget::default()
        };
        assert!(b.can_spare(500) && !b.can_spare(501));
        b.line.push_back(waits(300));
        assert!(b.can_spare(200) && !b.can_spare(201));
        // One that waits for more than there is gets all that is free.
        b.line.push_back(waits(600));
        assert!(!b.can_spare(0));
        b.line.push_back(waits(usize::MAX));
        assert!(!b.can_spare(1));
    }

    #[test]
    fn critical_memory_cuts_the_budget_to_a_quarter() {
        for (critical, normal, want) in [
            (false, 1 << 30, 1 << 30),
            (true, 1 << 30, 1 << 28),
            (true, 128 << 20, 64 << 20),
            (true, 32 << 20, 32 << 20),
        ] {
            assert_eq!(compute_budget_at(critical, normal), want);
        }
    }
}
