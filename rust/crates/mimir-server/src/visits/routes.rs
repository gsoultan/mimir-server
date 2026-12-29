// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! `PlanVisits`: who makes which of the visits a caller sends, on which day
//! and in what order, worked out while they wait.
//!
//! The planner takes up to seconds of a CPU for the largest requests it
//! allows ([`route`] says what bounds it), so only a small plan is made on
//! the core. The others are made on another thread, a few at a time for the
//! whole server ([`Room`]), which leaves CPUs to all else it does.

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::LazyLock;
use std::time::Duration;

use kakarot::{Ctx, Error, Result};
use kinetio::time::timeout;
use mimir_api::mimir::v1 as pb;
use mimir_os::cpus;

use super::route;
use super::service::{i32_of, invalid, Visits};
use crate::auth::rate_limited;
use crate::files;
use crate::predict::places::{Place, Places};

/// The most stops and days of salespeople in a small plan: with so few it
/// is made in less than a millisecond.
const SMALL_PLAN: usize = 64;

/// How many plans may wait to be made. They hold no more than what is asked
/// of them.
const MOST_WAITING: usize = 64;

/// How long one waits before its caller is told to try again.
const PATIENCE: Duration = Duration::from_secs(30);

/// Where the cores have their larger plans made: on half of the CPUs.
static ROOM: LazyLock<Room> =
    LazyLock::new(|| Room::new((cpus::count() / 2).max(1), MOST_WAITING, PATIENCE));

/// Room for long work whose caller is waiting for it.
struct Room {
    places: Places,
    /// How many wait for a place, and how many may.
    waiting: AtomicUsize,
    most_waiting: usize,
    patience: Duration,
}

/// One of those who wait for a place, until dropped.
struct Waiting<'a>(&'a AtomicUsize);

impl Drop for Waiting<'_> {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::Relaxed);
    }
}

fn busy() -> Error {
    Error::new(
        rate_limited(),
        "The server is busy with other route plans. Try again in a moment.",
    )
}

impl Room {
    fn new(places: usize, most_waiting: usize, patience: Duration) -> Room {
        Room {
            places: Places::new(places),
            waiting: AtomicUsize::new(0),
            most_waiting,
            patience,
        }
    }

    /// A place, unless too many wait for one or it takes too long.
    async fn place(&self) -> Result<Place> {
        let before = self.waiting.fetch_add(1, Ordering::Relaxed);
        let _waiting = Waiting(&self.waiting);
        if before >= self.most_waiting {
            return Err(busy());
        }
        let place = timeout(self.patience, self.places.take()).await;
        place.map_err(|_| busy())
    }

    /// Does `work` on another thread once there is a place. A caller who
    /// leaves meanwhile doesn't stop it, so it is the work that has the place.
    async fn work<T: Send + 'static>(
        &self,
        work: impl FnOnce() -> T + Send + 'static,
    ) -> Result<T> {
        let place = self.place().await?;
        let work = move || {
            let _place = place;
            work()
        };
        Ok(files::aside(work).await)
    }
}

impl Visits {
    pub(super) async fn plan_visits(
        &self,
        _ctx: Ctx,
        req: pb::PlanVisitsRequest,
    ) -> Result<pb::PlanVisitsResponse> {
        plan(req, &ROOM).await
    }
}

/// The plan for `req`, made in `room` when it isn't small. One that asks for
/// too much is refused before anything is made of it.
async fn plan(req: pb::PlanVisitsRequest, room: &Room) -> Result<pb::PlanVisitsResponse> {
    let (stops, people) = (req.stops.len(), req.salespeople.len());
    let days = route::days_for(stops, people, req.days.into()).map_err(refused)?;
    let input = input(req);
    let made = if is_small(&input, days) {
        make(&input)
    } else {
        room.work(move || make(&input)).await?
    };
    made.map_err(refused)
}

/// The planner's words as people read them.
fn refused(why: String) -> Error {
    let mut c = why.chars();
    let first = c.next().map(|f| f.to_uppercase().collect::<String>());
    invalid(format!("{}{}.", first.unwrap_or_default(), c.as_str()))
}

/// Whether making a plan takes less than handing it to another thread
/// would hold up the core.
fn is_small(input: &route::Request, days: i64) -> bool {
    let days = usize::try_from(days).unwrap_or(usize::MAX);
    let routes = input.salespeople.len().saturating_mul(days);
    let stops = input.stops.iter().map(|s| s.id.len() + s.salesperson.len());
    let ids = stops.chain(input.salespeople.iter().map(|p| p.id.len()));
    input.stops.len().saturating_add(routes) <= SMALL_PLAN && ids.sum::<usize>() <= files::SMALL
}

/// What the planner is asked. It has no use for the names.
fn input(req: pb::PlanVisitsRequest) -> route::Request {
    let stop = |s: pb::VisitStop| route::Stop {
        id: s.id,
        lat: s.latitude,
        lon: s.longitude,
        priority: s.priority,
        minutes: s.visit_minutes.into(),
        open: s.open_minute.into(),
        close: s.close_minute.into(),
        salesperson: s.salesperson_id,
        must: s.must_visit,
        ..route::Stop::default()
    };
    let salesperson = |p: pb::Salesperson| route::Salesperson {
        id: p.id,
        lat: p.start_latitude,
        lon: p.start_longitude,
        start: p.day_start_minute.into(),
        end: p.day_end_minute.into(),
        max_visits: p.max_visits.into(),
        ..route::Salesperson::default()
    };
    route::Request {
        days: req.days.into(),
        speed_kmh: req.speed_kmh,
        road_factor: req.road_factor,
        stops: req.stops.into_iter().map(stop).collect(),
        salespeople: req.salespeople.into_iter().map(salesperson).collect(),
        ..route::Request::default()
    }
}

/// The plan as the caller reads it, or why there is none.
fn make(input: &route::Request) -> Result<pb::PlanVisitsResponse, String> {
    let plan = route::make(input)?;
    let visit = |v: route::Visit| pb::PlannedVisit {
        stop_id: v.stop,
        arrive_minute: i32_of(v.arrive),
        leave_minute: i32_of(v.leave),
        km_from_previous: v.km,
    };
    let route = |r: route::Route| pb::Route {
        salesperson_id: r.salesperson,
        day: i32_of(r.day),
        km: r.km,
        end_minute: i32_of(r.end),
        visits: r.visits.into_iter().map(visit).collect(),
    };
    Ok(pb::PlanVisitsResponse {
        unplanned_stop_ids: plan.unplanned,
        total_km: plan.km,
        planned_priority: plan.planned,
        total_priority: plan.total_priority,
        routes: plan.routes.into_iter().map(route).collect(),
    })
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use super::*;

    use std::rc::Rc;
    use std::sync::atomic::AtomicBool;
    use std::sync::mpsc::channel;
    use std::sync::Arc;

    use kinetio::time::sleep;

    /// Far longer than a plan takes, so a test that fails doesn't hang.
    const LONG: Duration = Duration::from_secs(20);
    /// Longer still, for those who wait and shouldn't be told to go.
    const HOUR: Duration = Duration::from_secs(60 * 60);

    /// `n` stops in a town, for one salesperson.
    fn town(n: u32) -> pb::PlanVisitsRequest {
        let stop = |i: u32| pb::VisitStop {
            id: format!("c{i}"),
            latitude: -6.2 + f64::from(i * 7 % 40) / 1000.0,
            longitude: 106.8 + f64::from(i * 11 % 40) / 1000.0,
            visit_minutes: 1,
            ..Default::default()
        };
        let ani = pb::Salesperson {
            id: "ani".into(),
            start_latitude: -6.2,
            start_longitude: 106.8,
            ..Default::default()
        };
        pb::PlanVisitsRequest {
            stops: (0..n).map(stop).collect(),
            salespeople: vec![ani],
            ..Default::default()
        }
    }

    /// Lets the others on this core go on until `done`.
    async fn until(done: impl Fn() -> bool) {
        let soon = async {
            while !done() {
                sleep(Duration::from_millis(1)).await;
            }
        };
        timeout(LONG, soon).await.unwrap();
    }

    fn waiting(room: &Room) -> usize {
        room.waiting.load(Ordering::Relaxed)
    }

    /// What is done here waits for a word that only comes once it is begun,
    /// from the core that asked for it.
    #[test]
    fn the_core_goes_on_while_a_plan_is_made() {
        kinetio::block_on(async {
            let begun = Arc::new(AtomicBool::new(false));
            let (go_on, told) = channel();
            let now = begun.clone();
            let work = move || {
                now.store(true, Ordering::Relaxed);
                told.recv_timeout(LONG / 2)
            };
            let made = async { Room::new(1, 1, HOUR).work(work).await };
            let made = kinetio::spawn(made);
            until(|| begun.load(Ordering::Relaxed)).await;
            let _ = go_on.send(());
            assert_eq!(made.await.unwrap().unwrap(), Ok(()));
        });
    }

    #[test]
    fn a_small_plan_waits_for_nobody() {
        kinetio::block_on(async {
            let room = Room::new(1, 0, HOUR);
            let _taken = room.places.take().await;
            let made = plan(town(20), &room).await.unwrap();
            assert_eq!(made.routes.first().unwrap().visits.len(), 20);
            // What can't be planned is refused as soon.
            let none = plan(town(0), &room).await.unwrap_err();
            assert_eq!(none.message, "There are no stops to plan.");
            let many = plan(town(2001), &room).await.unwrap_err();
            let words = "2001 stops; at most 2000 can be planned at once.";
            assert_eq!(many.message, words);
        });
    }

    #[test]
    fn when_too_many_wait_the_next_is_told_to_come_back() {
        kinetio::block_on(async {
            let room = Rc::new(Room::new(1, 2, HOUR));
            let taken = room.places.take().await;
            let ask = || {
                let room = room.clone();
                kinetio::spawn(async move { plan(town(100), &room).await })
            };
            let (first, second) = (ask(), ask());
            until(|| waiting(&room) == 2).await;
            let told = timeout(LONG, plan(town(100), &room)).await;
            let told = told.expect("waited").unwrap_err();
            assert!(told.is(rate_limited()));
            let words = "The server is busy with other route plans. Try again in a moment.";
            assert_eq!(told.message, words);
            // One who leaves makes room for another.
            first.abort();
            until(|| waiting(&room) == 1).await;
            let third = ask();
            until(|| waiting(&room) == 2).await;
            drop(taken);
            for asked in [second, third] {
                assert!(timeout(LONG, asked).await.unwrap().unwrap().is_ok());
            }
            assert_eq!(waiting(&room), 0);
        });
    }

    #[test]
    fn nobody_waits_for_a_place_for_good() {
        kinetio::block_on(async {
            let room = Room::new(1, 1, Duration::from_millis(20));
            let taken = room.places.take().await;
            let told = timeout(LONG, plan(town(100), &room)).await;
            let told = told.expect("waited for good").unwrap_err();
            assert!(told.is(rate_limited()));
            assert_eq!(waiting(&room), 0);
            drop(taken);
            assert!(plan(town(100), &room).await.is_ok());
        });
    }
}
