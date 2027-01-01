// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! Whose each rented machine is. A provider lists the machines of a whole
//! fleet, so each launcher notes here which ones it looks after, and leaves
//! those of the others alone whatever they are named.

use std::collections::HashMap;
use std::sync::Mutex;

use super::config::Config;
use super::machine::old_name;
use super::Found;
use crate::event::lock;

/// Whether two configs rent with one account at one place, for any worker.
pub(super) fn same_account(a: &Config, b: &Config) -> bool {
    fn account(c: &Config) -> [&str; 4] {
        [&c.provider, &c.region, &c.token_id, &c.token_secret]
    }
    account(a) == account(b)
}

/// What the launchers of one fleet know of each other. Any core may ask.
#[derive(Default)]
pub(super) struct Claims(Mutex<Known>);

#[derive(Default)]
struct Known {
    /// What each launcher rents with.
    slots: Vec<Config>,
    /// The machines looked after, by provider and id, until each is gone.
    machines: HashMap<(String, String), Claim>,
}

struct Claim {
    slot: usize,
    shared: bool,
}

/// What a launcher that looked for machines has to look after.
#[derive(Debug, PartialEq, Eq)]
pub(super) enum Taken {
    Ours(Found),
    /// There is none, or each has its launcher.
    None,
    /// There is one that a launcher which rents there now, and has no
    /// machine, may go on with: it looks too, and has the machine unless it
    /// finds another.
    Undecided,
}

fn key(config: &Config, id: &str) -> (String, String) {
    (config.provider.clone(), id.to_owned())
}

impl Known {
    /// Whether a launcher that rents with the account of `config`, for a
    /// worker with the same [old name](old_name), has no machine.
    fn wants(&self, config: &Config) -> bool {
        let name = old_name(&config.worker_id);
        let has = |slot| self.machines.values().any(|c| c.slot == slot);
        let rents = |c: &Config| c.enabled && same_account(c, config);
        let mut slots = self.slots.iter().enumerate();
        slots.any(|(slot, c)| rents(c) && old_name(&c.worker_id) == name && !has(slot))
    }
}

impl Claims {
    /// Says what each launcher rents with from now on.
    pub fn configure(&self, slots: Vec<Config>) {
        lock(&self.0).slots = slots;
    }

    /// Notes a machine that launcher `slot` started.
    pub fn started(&self, slot: usize, config: &Config, id: &str) {
        let claim = Claim {
            slot,
            shared: false,
        };
        lock(&self.0).machines.insert(key(config, id), claim);
    }

    /// Gives launcher `slot` the first of the machines found with `config`
    /// that nobody looks after. It goes on with that one when it `follows`,
    /// and has it removed otherwise.
    pub fn take(&self, slot: usize, config: &Config, found: Vec<Found>, follows: bool) -> Taken {
        let mut known = lock(&self.0);
        let mut free = found;
        free.retain(|m| !known.machines.contains_key(&key(config, &m.id)));
        let wanted = !follows && known.wants(config);
        let Some(at) = free.iter().position(|m| !(m.shared && wanted)) else {
            return if free.is_empty() {
                Taken::None
            } else {
                Taken::Undecided
            };
        };
        let machine = free.swap_remove(at);
        let claim = Claim {
            slot,
            shared: machine.shared,
        };
        known.machines.insert(key(config, &machine.id), claim);
        Taken::Ours(machine)
    }

    /// Notes that a machine is gone.
    pub fn gone(&self, config: &Config, id: &str) {
        lock(&self.0).machines.remove(&key(config, id));
    }

    /// The workers that may be on a machine found with `config` by a name
    /// that is [shared](Found::shared): all that had it, but for those with
    /// a machine that is surely theirs.
    pub fn may_be_on(&self, config: &Config) -> Vec<String> {
        let known = lock(&self.0);
        let placed = |slot| known.machines.values().any(|c| c.slot == slot && !c.shared);
        let name = old_name(&config.worker_id);
        let slots = known.slots.iter().enumerate();
        slots
            .filter(|(slot, c)| old_name(&c.worker_id) == name && !placed(*slot))
            .map(|(_, c)| c.worker_id.clone())
            .collect()
    }
}
