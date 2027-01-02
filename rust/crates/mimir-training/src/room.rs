// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! How a run that teaches a network keeps to the memory it may use: how many
//! photos or sounds it learns from, and how many of a batch it takes at a time.
//! (What rows of a table take is in `memory.rs`.)

use ferrostat::data::Targets;
use ferrostat::nn::Module as _;
use ferrostat::random::Rng;
use ferrostat::tensor::{Shape, Tape};
use mimir_arch::kinds::network::Net;
use mimir_arch::kinds::{find, oddphoto, outline};
use mimir_arch::media::PHOTO_PIXELS;
use mimir_arch::registry::output;
use mimir_arch::room::{smaller, Steps};
use mimir_arch::{Architecture, Spec};
use mimir_os::cpus;

use crate::error::Result;
use crate::group::{agreed, Group};
use crate::held::{fits_on, Filling};
use crate::load::{Source, ODD_PHOTO};
use crate::memory::{Fit, Shares, BASE};
use crate::network::loss_of;
use crate::settings::Settings;
use crate::task::SEED;

/// So many bytes of photos or sounds are learned from however little room there
/// is beside what teaching the network takes. Its steps take up to as many, for
/// the sake of speed, before all else goes to what it learns from.
const FEW: usize = 16 << 20;

/// How often a run holds a network's weights beside its steps: the two numbers
/// its optimizer keeps of each, and the weights that did best so far.
const KEPT: usize = 3;

/// The bytes that each thread of a run works with beside all that, at most: as
/// many as one takes to work out how the windows over a sound must change. Over
/// a photo it takes less than half of that.
const SCRATCH: usize = 7 << 19;

/// What the threads of a run work with together.
fn scratch() -> usize {
    SCRATCH * cpus::count()
}

/// A network whose smallest steps take up to so many bytes, beside its weights
/// and their gradients, learns however little room there is.
const LITTLE: usize = 48 << 20;

/// The megabytes a run has to have room for to teach each of the large networks
/// in batches of 32, beside its file and what its threads work with: below that
/// [`Limit::of`] fails. The small ones learn however little there is.
const LARGE: [(&str, usize); 3] = [
    ("photo-mobilenet", 217),
    ("photo-resnet", 292),
    ("photo-pretrained", 316),
];

/// The least budget of a run of kind a that learns from a file of photos or
/// sounds of so many bytes, with so many labels. None when it learns however
/// little there is, and for other kinds.
pub(crate) fn least(a: &Architecture, labels: usize, file: i64) -> Option<i64> {
    let takes = match a.name.as_str() {
        "find-things" => find::takes(labels, false),
        "find-pretrained" => find::takes(labels, true),
        "outline-things" => outline::takes(labels, false),
        "outline-pretrained" => outline::takes(labels, true),
        name => (LARGE.iter().find(|(of, _)| *of == name)?.1 << 20) + scratch(),
    };
    let held = i64::try_from(takes).ok()?.saturating_add(file.max(0));
    // What [`beside`] takes off for the server.
    Some(held.saturating_add(held.min(BASE)))
}

/// The bytes a run may hold of what it learns from and works with: its budget
/// less what the server takes for any run, half of it at most, and the file it
/// was given. None where there is no limit.
pub(crate) fn beside(s: &Settings, file: usize) -> Option<usize> {
    let budget = usize::try_from(s.budget).ok().filter(|&b| b > 0)?;
    let base = usize::try_from(BASE).unwrap_or(usize::MAX);
    Some((budget - base.min(budget / 2)).saturating_sub(file))
}

/// What the steps of a run that teaches a network take, and may take.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Limit {
    /// The bytes it takes beside its steps and what it learns from.
    beside: usize,
    steps: Steps,
    /// The most bytes there are for its steps.
    most: usize,
}

impl Limit {
    /// For a network of kind a that is taught in batches of up to so many, when
    /// a run may hold `room` bytes, `held` of them already taken by what it
    /// learns from. Fails when even its smallest steps take more than there is
    /// without those.
    pub fn of(
        a: &Architecture,
        spec: &Spec,
        batch: usize,
        room: usize,
        held: usize,
    ) -> Result<Limit> {
        let mut tape = Tape::new();
        let mut net = Net::fresh(&mut tape, a, spec, &mut Rng::seed_from_u64(SEED))?;
        net.set_training(true);
        let (own, width) = (tape.memory(), net.width());
        let numbers = width.saturating_mul(batch * size_of::<f32>());
        let beside = (KEPT * own + scratch()).saturating_add(numbers);
        let free = |held: usize| room.saturating_sub(held.saturating_add(beside));
        // As many as four photos have numbers, which takes no time.
        let n = (4 * PHOTO_PIXELS / width.max(1)).max(4).min(batch.max(1));
        let (classes, values) = (vec![0; n], vec![0.0; n]);
        let y = match a.answers == output::NUMBER {
            true => Targets::Values(Shape::new(&[n, 1])?, &values),
            false => Targets::Classes(&classes),
        };
        let loss = loss_of(a.answers == output::NUMBER, 1.0, &[]);
        let most = free(0).max(2 * own + LITTLE);
        let steps = Steps::measure(&mut tape, n, Some(most), |tape| {
            let x = tape.input_fn(&[n, width], |_| 0.0)?;
            let said = net.forward(tape, x)?;
            Ok(loss(tape, said, y)?)
        })?;
        if steps.least() > most {
            return Err(mimir_arch::Error::Memory.into());
        }
        Ok(Limit {
            beside,
            steps,
            most: free(held).max(steps.least()),
        })
    }

    /// The bytes to teach the network with when it has more to learn from than
    /// there is room for.
    fn modest(&self, batch: usize) -> usize {
        self.beside + self.steps.takes(self.steps.part(batch, FEW))
    }

    /// How many examples of a batch to take at a time, and the bytes those may
    /// take, when there may be less now than there was.
    pub fn part(&self, batch: usize, now: Option<usize>) -> (usize, usize) {
        let most = smaller(self.most, now);
        let part = self.steps.part(batch, most);
        (part, most.max(self.steps.takes(part)))
    }
}

/// How many photos or sounds a run learns from, and where they go.
#[derive(Debug)]
pub(crate) struct Room {
    pub files: usize,
    pub into: Filling,
}

/// How many of so many photos or sounds, of so many bytes each, a run of kind a
/// learns from: all of them when they fit beside what teaching its model takes,
/// or on the disk, or else as many as do fit. The members of a group all learn
/// from as many as the one with the least room can.
pub(crate) fn most(
    src: &Source,
    a: &Architecture,
    spec: &Spec,
    s: &Settings,
    (files, bytes): (usize, usize),
    group: Option<&dyn Group>,
) -> Result<Room> {
    let mut held = files;
    let all = files.saturating_mul(bytes);
    if let Some(room) = beside(s, src.file.memory()).filter(|_| all > FEW) {
        let batch = s.batch_size.min(files);
        let takes = match a.name == ODD_PHOTO {
            true => oddphoto::TAKES,
            false => Limit::of(a, spec, batch, room, 0)?.modest(batch),
        };
        held = files.min(room.saturating_sub(takes).max(FEW) / bytes.max(1));
    }
    let folder = (src.spare.as_deref()).filter(|folder| held < files && fits_on(folder, all));
    // Where a file can't be made, it learns from fewer.
    let disk = folder.and_then(|folder| Filling::on(folder).ok());
    let rows = if disk.is_some() { files } else { held };
    let files = match group {
        Some(group) => agreed(group, Fit { rows, made: 0 })?.rows,
        None => rows,
    };
    Ok(Room {
        files,
        into: disk.filter(|_| held < files).unwrap_or_default(),
    })
}

/// Which of these files to learn from, when there is room for so many: each
/// answer keeps its share of them.
pub(crate) fn picked(answers: &[usize], most: usize) -> Vec<usize> {
    if most >= answers.len() {
        return (0..answers.len()).collect();
    }
    let answers: Vec<i32> = (answers.iter())
        .map(|&c| i32::try_from(c).unwrap_or(i32::MAX))
        .collect();
    Shares::of(&answers, answers.len()).pick(most)
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use mimir_arch::{lookup, Error as Arch};

    use super::*;
    use crate::error::Error;
    use crate::group::room::together;

    const MB: usize = 1 << 20;

    fn with(budget: usize) -> Settings {
        Settings {
            budget: i64::try_from(budget).unwrap(),
            batch_size: 32,
            ..Settings::default()
        }
    }

    fn photos(labels: usize) -> Spec {
        Spec {
            input_shape: vec![PHOTO_PIXELS],
            labels: (0..labels).map(|i| i.to_string()).collect(),
            ..Spec::default()
        }
    }

    #[test]
    fn a_run_may_hold_what_the_server_and_its_file_leave() {
        let base = usize::try_from(BASE).unwrap();
        assert_eq!(beside(&with(1 << 30), 500), Some((1 << 30) - base - 500));
        // A small server has room for small runs.
        assert_eq!(beside(&with(base + 1000), 0), Some(base / 2 + 500));
        assert_eq!(beside(&with(base), base), Some(0));
        assert_eq!(beside(&with(0), 500), None);
    }

    /// A large network takes its batches in parts where there isn't room for
    /// all of one, and isn't taught where there isn't for a few photos.
    #[test]
    fn steps_take_what_is_left() {
        let a = lookup("photo-resnet").unwrap();
        let of = |room, held| Limit::of(a, &photos(3), 32, room * MB, held * MB);
        let roomy = of(2000, 100).unwrap();
        assert_eq!(
            roomy.part(32, None),
            (32, 2000 * MB - 100 * MB - roomy.beside)
        );
        let (part, bytes) = roomy.part(32, Some(300 * MB));
        assert!((4..32).contains(&part) && bytes == 300 * MB, "{part}");

        let tight = of(600, 100).unwrap();
        let (part, bytes) = tight.part(32, None);
        assert!((4..32).contains(&part), "{part}");
        assert!(bytes <= 500 * MB && bytes >= tight.steps.takes(part));
        // What it learns from doesn't keep it from learning: that is narrowed
        // before, and what is learned from however little there is may go beyond.
        let (few, bytes) = of(600, 600).unwrap().part(32, None);
        assert_eq!((few, bytes), (4, tight.steps.least()));
        assert_eq!(of(100, 0).unwrap_err(), Error::from(Arch::Memory));

        // A small one learns whatever there is, from fewer at a time.
        let a = lookup("photo-cnn").unwrap();
        let small = |room| Limit::of(a, &photos(3), 16, room, 0).unwrap();
        assert_eq!(small(0).part(16, None).0, 4);
        let roomy = small(33 * MB + scratch());
        assert_eq!(roomy.part(16, None).0, 16);
        assert_eq!(roomy.part(16, Some(0)).0, 4);
    }

    /// A run is said to have too little memory just where it finds it has.
    #[test]
    fn large_networks_need_what_they_are_said_to() {
        for (kind, megabytes) in LARGE {
            let a = lookup(kind).unwrap();
            let spec = Spec {
                input_shape: vec![3 * a.photo_size() * a.photo_size()],
                ..photos(3)
            };
            let of = |room| Limit::of(a, &spec, 32, room, 0);
            let room = megabytes * MB + scratch();
            assert!(of(room).is_ok(), "{kind} takes more");
            assert!(of(room - 4 * MB).is_err(), "{kind} takes less");
            // And it is told of budgets where the run has that room.
            for file in [0, 50 * MB] {
                let budget = least(a, 3, i64::try_from(file).unwrap()).unwrap();
                let has = beside(&with(usize::try_from(budget).unwrap()), file).unwrap();
                assert!(has.abs_diff(room) < 2, "{kind}: {has}");
            }
        }
        for kind in ["photo-cnn", "sound", "odd-photo", "table-mlp"] {
            assert_eq!(least(lookup(kind).unwrap(), 3, 0), None, "{kind}");
        }
        for what in ["find", "outline"] {
            let [small, ready] = ["things", "pretrained"].map(|of| {
                let a = lookup(&format!("{what}-{of}")).unwrap();
                [1, 200].map(|labels| least(a, labels, 0).unwrap())
            });
            assert!(small[0] < small[1] && ready[0] < ready[1]);
            assert!(small[0] < ready[0], "{what}");
        }
    }

    #[test]
    fn as_many_are_learned_from_as_fit() {
        let (src, a) = (Source::default(), lookup("photo-cnn").unwrap());
        let most = |budget, files, group: Option<&dyn Group>| {
            let size = (files, PHOTO_PIXELS);
            most(&src, a, &photos(3), &with(budget), size, group)
                .unwrap()
                .files
        };
        let (few, many) = (FEW / PHOTO_PIXELS, 1_000_000);
        assert_eq!(most(0, many, None), many);
        assert_eq!(most(1000 * MB, 1000, None), 1000);
        // Each takes its bytes, and a small part of the rest goes to the steps.
        let (half, whole) = (most(500 * MB, many, None), most(1000 * MB, many, None));
        assert!(whole > half && whole * PHOTO_PIXELS < 744 * MB, "{whole}");
        assert!(whole * PHOTO_PIXELS > 700 * MB && half * PHOTO_PIXELS < 250 * MB);
        assert_eq!((most(1, many, None), most(1, few, None)), (few, few));
        // A group learns from as many as the one of them with the least can.
        let all = together(3, |g| most([500, 1000, 2000][g.rank()] * MB, many, Some(g)));
        assert_eq!(all, [half; 3]);
    }

    #[test]
    fn every_answer_keeps_its_share() {
        let answers: Vec<usize> = (0..1000).map(|i| usize::from(i % 10 == 0)).collect();
        assert_eq!(picked(&answers, 1000), (0..1000).collect::<Vec<_>>());
        let some = picked(&answers, 200);
        let rare = some.iter().filter(|&&i| answers[i] == 1).count();
        assert_eq!((some.len(), rare), (200, 20));
        assert!(some.is_sorted(), "they stay in order");
    }
}
