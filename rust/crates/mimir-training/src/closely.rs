// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! Photos looked at closely: each one cut into overlapping pieces (see
//! [`mimir_arch::media::pieces`]), so that a small thing in a big photo,
//! such as a scratch, stays big enough for a photo model to see.
//!
//! The pieces learn from either the folder their photo is in, which suits
//! things that fill much of a photo, or the boxes drawn around the things,
//! which say which pieces show one: the rest of each photo is then
//! [`NORMAL`]. A photo's pieces are all learned from or all kept aside, so
//! a model is never scored on a photo it saw part of.

use mimir_arch::media::{pieces, Pieces, Shown, MAX_PIECE, MIN_PIECE, PHOTO_PIXELS, PHOTO_SIZE};
use mimir_arch::tensors::{Tensors, PIECE};
use mimir_arch::{Architecture, Spec, Watch};
use mimir_data::gorand::{Pcg, Rand};
use mimir_data::table::MIN_ROWS;
use mimir_teach::boxes::{read_boxes, BoxTable, RawBox};

use crate::archive::Archive;
use crate::error::{Error, Result};
use crate::examples::{fnv1a, split, Answers, Inputs, Parting, Pool};
use crate::group::Group;
use crate::held::Filling;
use crate::load::{
    each, files_of, good_or_odd, labels_of, parting, some_of, Loaded, Source, ODD_PHOTO,
};
use crate::room::{most, picked, Room};
use crate::settings::Settings;
use crate::tickets;

pub use mimir_arch::answer::NORMAL;
/// The most pieces of one photo learned from. A big photo makes thousands;
/// the ones taken are picked at random.
pub const PER_PHOTO: usize = 64;
/// The fewest, when there are so many photos that fewer of each must do, and
/// when there is memory for even fewer. Photos are left out before there are
/// fewer still.
const LEAST_PER_PHOTO: usize = 8;
const FEWEST_PER_PHOTO: usize = 2;
/// The most pieces in all, about a gigabyte.
const MOST_PIECES: usize = 150_000;
/// The same for a model that learns from good photos alone, which takes longer
/// over each of them.
const MOST_GOOD_PIECES: usize = 12_000;
/// The largest photo file.
const MAX_FILE: usize = 20 << 20;
/// How much of a box a piece must hold to show its thing: of the piece
/// instead when the box is bigger than it.
const HOLDS: f64 = 0.5;
/// The smallest and largest piece picked to fit the boxes, in a photo's
/// own dots.
const FIT_LEAST: usize = 64;
const FIT_MOST: usize = 1024;

/// Reads a ZIP of photos in one folder per answer, each photo cut into
/// pieces of `Settings::look_closely` dots, every piece with its photo's
/// answer.
pub(crate) fn from_folders(
    src: &Source,
    a: &Architecture,
    s: &Settings,
    seed: u64,
    watch: &dyn Watch,
    group: Option<&dyn Group>,
) -> Result<Loaded> {
    let piece = side(s.look_closely)?;
    let zip = Archive::open(&src.file)?;
    let (folders, _) = zip.folders();
    let labels = labels_of(a, &folders)?;
    let mut files = files_of(&folders, &labels);
    let mut cut = Cut::new(seed, files.len(), a.name == ODD_PHOTO);
    let all = files.len();
    let room = fit(src, a, s, &labels, cut.most(), group)?;
    some_of(&mut files, cut.keep_to(room.files));
    cut.pixels = room.into;
    cut.left = all - files.len();
    let pieces = |&(name, _): &(&str, usize)| read(&zip, name, piece);
    each(&files, watch, pieces, |&(_, c), pieces| match pieces {
        Some((file, p)) => cut.add(&file, &p, &vec![Some(c); p.len()], None),
        None => {
            cut.skipped += 1;
            Ok(())
        }
    })?;
    cut.into_loaded(labels, piece, s, seed)
}

/// How many of so many pieces there is room for (see [`most`]).
fn fit(
    src: &Source,
    a: &Architecture,
    s: &Settings,
    labels: &[String],
    pieces: usize,
    group: Option<&dyn Group>,
) -> Result<Room> {
    let like = Spec {
        input_shape: vec![3, PHOTO_SIZE, PHOTO_SIZE],
        labels: labels.to_vec(),
        ..Spec::default()
    };
    most(src, a, &like, s, (pieces, PHOTO_PIXELS), group)
}

/// Reads a ZIP of photos and a boxes.csv, each photo cut into pieces of
/// `Settings::look_closely` dots, or a size that fits the boxes when that
/// is 0. A piece that shows a thing answers what it is, one that shows none
/// answers [`NORMAL`], and one that shows only a sliver of one isn't learned
/// from, being neither.
pub(crate) fn from_boxes(
    src: &Source,
    a: &Architecture,
    s: &Settings,
    seed: u64,
    watch: &dyn Watch,
    group: Option<&dyn Group>,
) -> Result<Loaded> {
    let zip = Archive::open(&src.file)?;
    let t = read_boxes(&zip)?;
    if t.labels.iter().any(|l| l == NORMAL) {
        return Err(Error::Table(format!(
            "no box can say {NORMAL}: that is what the rest of each photo is called"
        )));
    }
    let piece = match s.look_closely {
        0 => fitting(&t),
        n => side(n)?,
    };
    let mut labels = t.labels.clone();
    labels.push(NORMAL.to_owned());
    let normal = t.labels.len();
    let mut cut = Cut::new(seed, t.photos.len(), a.name == ODD_PHOTO);
    // Where not all photos can be, each thing keeps its share of them.
    let first = |boxes: &Vec<RawBox>| {
        let label = boxes.first().map(|b| &b.label);
        label.and_then(|l| t.labels.binary_search(l).ok())
    };
    let shown: Vec<usize> = (t.boxes.iter().map(first))
        .map(|c| c.unwrap_or(normal))
        .collect();
    let room = fit(src, a, s, &labels, cut.most(), group)?;
    let photos = picked(&shown, cut.keep_to(room.files));
    cut.pixels = room.into;
    cut.left = t.photos.len() - photos.len();
    let pieces = |&i: &usize| read(&zip, t.photos.get(i)?, piece);
    each(&photos, watch, pieces, |&i, pieces| {
        let (Some((file, p)), Some(boxes)) = (pieces, t.boxes.get(i)) else {
            cut.skipped += 1;
            return Ok(());
        };
        let marks: Vec<Option<usize>> = p
            .places
            .iter()
            .map(|&at| shows(at, boxes, &t.labels).map(|c| c.unwrap_or(normal)))
            .collect();
        cut.add(&file, &p, &marks, Some(normal))
    })?;
    cut.into_loaded(labels, piece, s, seed)
}

/// A model's file with a note of the size of the pieces it looks at, which
/// its answers cut photos into too.
pub(crate) fn noted(file: &[u8], piece: usize) -> Result<Vec<u8>> {
    let mut t = Tensors::read(file)?;
    t.notes.insert(PIECE.to_owned(), piece.to_string());
    Ok(t.write()?)
}

/// How the photo model in file looks at photos: the size of the pieces it cuts
/// them into, 0 for none, and how they are shown to it.
pub fn looks(file: &[u8]) -> (usize, Shown) {
    match Tensors::read(file) {
        Ok(t) => (t.piece().unwrap_or(0), t.shown()),
        Err(_) => (0, Shown::default()),
    }
}

/// The piece size asked for, if it is one.
fn side(n: usize) -> Result<usize> {
    if !(MIN_PIECE..=MAX_PIECE).contains(&n) {
        return Err(Error::Table(format!(
            "pieces to look closely at are {MIN_PIECE} to {MAX_PIECE} dots a side, not {n}"
        )));
    }
    Ok(n)
}

/// A piece size that fits the boxes: twice the longer side of the middle
/// box, so most things lie whole inside a piece with room around them.
#[allow(
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    clippy::cast_precision_loss
)]
pub(crate) fn fitting(t: &BoxTable) -> usize {
    let mut sides: Vec<f64> = t
        .boxes
        .iter()
        .flatten()
        .map(|b| (b.x2 - b.x1).max(b.y2 - b.y1))
        .filter(|s| s.is_finite() && *s > 0.0)
        .collect();
    sides.sort_by(f64::total_cmp);
    let middle = sides.get(sides.len() / 2).copied().unwrap_or(0.0);
    ((2.0 * middle).round() as usize).clamp(FIT_LEAST, FIT_MOST)
}

/// What the piece at `[left, top, width, height]` shows: `Some(Some(c))` a
/// thing of label c, `Some(None)` nothing, and `None` too little of a thing
/// to say.
pub(crate) fn shows(at: [u32; 4], boxes: &[RawBox], labels: &[String]) -> Option<Option<usize>> {
    let [x, y, w, h] = at.map(f64::from);
    let area = w * h;
    let mut best: Option<(f64, &RawBox)> = None;
    for b in boxes {
        let across = (b.x2.min(x + w) - b.x1.max(x)).max(0.0);
        let down = (b.y2.min(y + h) - b.y1.max(y)).max(0.0);
        let own = ((b.x2 - b.x1) * (b.y2 - b.y1)).min(area);
        if own <= 0.0 {
            continue;
        }
        let share = across * down / own;
        if best.is_none_or(|(most, _)| share > most) {
            best = Some((share, b));
        }
    }
    match best {
        Some((share, b)) if share >= HOLDS => labels.binary_search(&b.label).ok().map(Some),
        Some((share, _)) if share > 0.0 => None,
        _ => Some(None),
    }
}

/// A photo's file and its pieces, or None when it can't be read.
fn read(zip: &Archive<'_>, name: &str, piece: usize) -> Option<(Vec<u8>, Pieces)> {
    let file = zip.read(name, MAX_FILE).ok()?;
    let p = pieces(&file, piece).ok()?;
    Some((file, p))
}

/// Settings s with the share kept aside made a whole number of photos: the
/// pieces of the photos with the lowest tickets, as many photos as the
/// share says. Without it the pieces of one photo could fall on both sides.
#[allow(clippy::cast_precision_loss)]
fn whole_photos(s: &Settings, tickets: &[u64], counts: &[usize]) -> Settings {
    let n = tickets.len();
    if n == 0 {
        return s.clone();
    }
    let mut firsts = Vec::with_capacity(counts.len());
    let mut at = 0;
    for &c in counts {
        if let Some(&t) = tickets.get(at) {
            firsts.push((t, c));
        }
        at += c;
    }
    firsts.sort_unstable();
    let photos = ((counts.len() as f64 * s.hold_out).round() as usize).min(counts.len());
    let aside: usize = firsts.iter().take(photos).map(|&(_, c)| c).sum();
    // Half a piece over, so that the split, which rounds down, keeps aside
    // exactly these.
    Settings {
        hold_out: (aside as f64 + 0.5) / n as f64,
        ..s.clone()
    }
}

/// The pieces taken so far.
struct Cut {
    pixels: Filling,
    classes: Vec<usize>,
    /// A number for each photo's file, and how many of its pieces were
    /// taken.
    photos: Vec<u64>,
    counts: Vec<usize>,
    /// How many photos there are, and the most pieces taken of each.
    of: usize,
    per: usize,
    /// Whether they are for a model that learns from good photos alone.
    good: bool,
    /// Photos that couldn't be read, and ones there was no room for.
    skipped: usize,
    left: usize,
    rng: Rand,
}

impl Cut {
    fn new(seed: u64, photos: usize, good: bool) -> Cut {
        let most = if good { MOST_GOOD_PIECES } else { MOST_PIECES };
        Cut {
            pixels: Filling::default(),
            classes: Vec::new(),
            photos: Vec::new(),
            counts: Vec::new(),
            of: photos,
            per: (most / photos.max(1)).clamp(LEAST_PER_PHOTO, PER_PHOTO),
            good,
            skipped: 0,
            left: 0,
            rng: Rand::new(Pcg::new(seed, 0x7069_6563)),
        }
    }

    /// The most pieces they can make.
    fn most(&self) -> usize {
        self.of * self.per
    }

    /// Takes no more pieces in all than these: fewer of each photo first, and
    /// then of fewer photos. Gives how many photos to take them of.
    fn keep_to(&mut self, pieces: usize) -> usize {
        let each = pieces / self.of.max(1);
        self.per = self.per.min(each.max(FEWEST_PER_PHOTO));
        self.of = self.of.min(pieces / self.per);
        self.of
    }

    /// Takes some of a photo's pieces, with the class each answers or None
    /// to leave it. When normal is given, pieces of the other classes are
    /// taken first, up to half of them, as they are usually few.
    fn add(
        &mut self,
        file: &[u8],
        p: &Pieces,
        marks: &[Option<usize>],
        normal: Option<usize>,
    ) -> Result<()> {
        let (mut things, mut plain) = (Vec::new(), Vec::new());
        for (i, m) in marks.iter().enumerate() {
            match *m {
                Some(c) if normal.is_some_and(|n| n != c) => things.push((i, c)),
                Some(c) => plain.push((i, c)),
                None => {}
            }
        }
        self.rng.shuffle(&mut things);
        self.rng.shuffle(&mut plain);
        things.truncate(self.per / 2);
        plain.truncate(self.per - things.len());
        let mut taken = 0;
        for (i, c) in things.into_iter().chain(plain) {
            self.pixels.add(&p.piece(i))?;
            self.classes.push(c);
            taken += 1;
        }
        if taken == 0 {
            self.skipped += 1;
            return Ok(());
        }
        self.photos.push(fnv1a(file.iter().copied()));
        self.counts.push(taken);
        Ok(())
    }

    fn into_loaded(
        self,
        labels: Vec<String>,
        piece: usize,
        s: &Settings,
        seed: u64,
    ) -> Result<Loaded> {
        if self.counts.len() < MIN_ROWS {
            return Err(Error::Table(format!(
                "only {} photos could be read; at least {MIN_ROWS} are needed",
                self.counts.len()
            )));
        }
        let (labels, classes) = match self.good {
            true => good_or_odd(&labels, &self.classes)?,
            false => (labels, self.classes),
        };
        let tickets = tickets::of_pieces(&self.photos, &self.counts, s, seed);
        let s = &whole_photos(s, &tickets, &self.counts);
        let pool = Pool {
            inputs: Inputs::Photos {
                pixels: self.pixels.done()?,
                size: PHOTO_PIXELS,
                x: Vec::new(),
                width: 0,
            },
            answers: Answers::Labels(classes),
        };
        let shape = vec![3, PHOTO_SIZE, PHOTO_SIZE];
        let how = Parting {
            pieces: true,
            ..parting(s, seed, &tickets)
        };
        let (train, test) = split(pool, shape.clone(), &how)?;
        Ok(Loaded {
            skipped: self.skipped,
            left: self.left,
            piece,
            ..Loaded::plain(train, test, shape, labels)
        })
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
pub(crate) mod tests {
    use image::codecs::png::PngEncoder;
    use image::{ImageEncoder, Rgb, RgbImage};
    use mimir_arch::lookup;

    use super::*;
    use crate::settings::DatasetKind;
    use crate::zip::tests::zip;

    fn thing(label: &str, x1: f64, y1: f64, x2: f64, y2: f64) -> RawBox {
        RawBox {
            label: label.into(),
            x1,
            y1,
            x2,
            y2,
        }
    }

    #[test]
    fn a_piece_shows_a_thing_it_holds_most_of() {
        let labels = ["dent".to_owned(), "scratch".to_owned()];
        let at = [100, 100, 96, 96];
        // Whole inside: the scratch.
        let inside = [thing("scratch", 120.0, 120.0, 140.0, 140.0)];
        assert_eq!(shows(at, &inside, &labels), Some(Some(1)));
        // A quarter inside: too little to say either way.
        let sliver = [thing("dent", 90.0, 90.0, 110.0, 110.0)];
        assert_eq!(shows(at, &sliver, &labels), None);
        // Nowhere near: nothing.
        let far = [thing("dent", 0.0, 0.0, 20.0, 20.0)];
        assert_eq!(shows(at, &far, &labels), Some(None));
        assert_eq!(shows(at, &[], &labels), Some(None));
        // Bigger than the piece and covering it: the dent.
        let big = [thing("dent", 0.0, 0.0, 400.0, 400.0)];
        assert_eq!(shows(at, &big, &labels), Some(Some(0)));
        // The one it holds most of wins.
        let both = [sliver[0].clone(), inside[0].clone()];
        assert_eq!(shows(at, &both, &labels), Some(Some(1)));
    }

    #[test]
    fn pieces_fit_the_boxes_when_no_size_is_asked_for() {
        let t = |sides: &[f64]| BoxTable {
            boxes: vec![sides
                .iter()
                .map(|&s| thing("a", 0.0, 0.0, s, s / 2.0))
                .collect()],
            ..BoxTable::default()
        };
        assert_eq!(fitting(&t(&[20.0, 30.0, 40.0])), FIT_LEAST);
        assert_eq!(fitting(&t(&[100.0, 200.0, 300.0])), 400);
        assert_eq!(fitting(&t(&[5000.0])), FIT_MOST);
        assert_eq!(fitting(&t(&[])), FIT_LEAST);
    }

    #[test]
    fn a_photos_pieces_draw_its_ticket() {
        let s = Settings {
            hold_out: 0.2,
            ..Settings::default()
        };
        let t = tickets::of_pieces(&[7, 9], &[2, 3], &s, 1);
        assert_eq!(t.len(), 5);
        assert!(t[0] == t[1] && t[2] == t[3] && t[3] == t[4] && t[1] != t[2]);
    }

    /// A grey photo 480 by 480 with a white square 20 dots a side at x, y.
    fn photo(x: u32, y: u32) -> Vec<u8> {
        let img = RgbImage::from_fn(480, 480, |i, j| {
            if (x..x + 20).contains(&i) && (y..y + 20).contains(&j) {
                Rgb([255, 255, 255])
            } else {
                Rgb([90, 90, 90])
            }
        });
        let mut b = Vec::new();
        PngEncoder::new(&mut b)
            .write_image(&img, 480, 480, image::ExtendedColorType::Rgb8)
            .unwrap();
        b
    }

    pub(crate) fn with_boxes() -> Source {
        let mut csv = String::from("photo,what,left,top,width,height\n");
        let mut files = Vec::new();
        for i in 0..12u32 {
            let (x, y) = (30 * i + 10, 400 - 25 * i);
            csv.push_str(&format!("p{i}.png,scratch,{x},{y},20,20\n"));
            files.push((format!("p{i}.png"), photo(x, y)));
        }
        // A photo with nothing wrong.
        csv.push_str("clean.png,,,,,\n");
        files.push(("clean.png".into(), photo(1000, 1000)));
        files.push(("boxes.csv".into(), csv.into_bytes()));
        let named: Vec<(&str, &[u8])> = files
            .iter()
            .map(|(n, b)| (n.as_str(), b.as_slice()))
            .collect();
        Source {
            kind: DatasetKind::Boxes,
            file: zip(&named).into(),
            ..Source::default()
        }
    }

    /// A run that nobody stops, which teaches a model of this kind.
    struct Never;

    fn boxes(src: &Source, s: &Settings) -> Result<Loaded> {
        from_boxes(src, lookup("photo-cnn").unwrap(), s, 3, &Never, None)
    }

    fn folders(src: &Source, s: &Settings) -> Result<Loaded> {
        from_folders(src, lookup("photo-cnn").unwrap(), s, 3, &Never, None)
    }

    impl Watch for Never {
        fn stopped(&self) -> bool {
            false
        }
    }

    fn settings(piece: usize) -> Settings {
        Settings {
            hold_out: 0.25,
            batch_size: 8,
            look_closely: piece,
            ..Settings::default()
        }
    }

    #[test]
    fn photos_with_boxes_teach_pieces_of_things_and_normal_ones() {
        let l = boxes(&with_boxes(), &settings(0)).unwrap();
        assert_eq!(l.spec.labels, ["scratch", "normal"]);
        // Boxes 20 a side make pieces of the least size.
        assert_eq!(l.piece, FIT_LEAST);
        assert_eq!(l.spec.input_shape, [3, PHOTO_SIZE, PHOTO_SIZE]);
        let test = l.test.as_ref().unwrap();
        let all = l.train.len() + test.len();
        // 13 photos of 480 make 14 by 14 pieces of 64, and PER_PHOTO of each
        // are taken.
        assert_eq!(all, 13 * PER_PHOTO);
        let classes = |e: &crate::examples::Examples| {
            let mut n = [0, 0];
            for i in 0..e.len() {
                n[e.label(i).unwrap()] += 1;
            }
            n
        };
        let (learn, scored) = (classes(&l.train), classes(test));
        assert!(learn[0] > 0 && learn[1] > 0, "{learn:?}");
        // Whole photos are kept aside: a multiple of PER_PHOTO pieces.
        assert_eq!(test.len() % PER_PHOTO, 0);
        assert!(scored[1] > 0);
    }

    /// Where there isn't room for all, there are fewer pieces of each photo,
    /// and only then fewer photos.
    #[test]
    fn what_there_is_room_for_is_taken_of_every_photo() {
        let keep = |photos, good, pieces| {
            let mut cut = Cut::new(1, photos, good);
            let of = cut.keep_to(cut.most().min(pieces));
            (of, cut.per)
        };
        assert_eq!(keep(100, false, usize::MAX), (100, 64));
        assert_eq!(keep(1000, true, usize::MAX), (1000, 12));
        assert_eq!(keep(100, false, 3200), (100, 32));
        assert_eq!(keep(100, false, 250), (100, 2));
        assert_eq!(keep(100, false, 90), (45, 2));
        assert_eq!(keep(0, false, 90), (0, 2));
    }

    #[test]
    fn a_size_is_checked_and_normal_is_no_box() {
        let e = boxes(&with_boxes(), &settings(8)).unwrap_err();
        assert!(e.to_string().contains("16 to 4096"), "{e}");
        let l = boxes(&with_boxes(), &settings(160)).unwrap();
        assert_eq!(l.piece, 160);
        let mut named = with_boxes();
        let csv = b"photo,what,left,top,width,height\np0.png,normal,1,1,5,5\n";
        named.file = zip(&[("p0.png", &photo(0, 0)), ("boxes.csv", csv)]).into();
        let e = boxes(&named, &settings(0)).unwrap_err();
        assert!(e.to_string().contains("no box can say normal"), "{e}");
    }

    #[test]
    fn folders_teach_every_piece_their_answer() {
        let mut files = Vec::new();
        for i in 0..6u32 {
            files.push((format!("ok/{i}.png"), photo(1000, 1000)));
            files.push((format!("bad/{i}.png"), photo(40 * i, 40 * i)));
        }
        let named: Vec<(&str, &[u8])> = files
            .iter()
            .map(|(n, b)| (n.as_str(), b.as_slice()))
            .collect();
        let src = Source {
            kind: DatasetKind::Photos,
            file: zip(&named).into(),
            ..Source::default()
        };
        let l = folders(&src, &settings(240)).unwrap();
        assert_eq!(l.spec.labels, ["bad", "ok"]);
        // 480 cut into 240 makes 48-dot pieces of a photo shrunk to 96: 3
        // by 3.
        let all = l.train.len() + l.test.as_ref().map_or(0, |t| t.len());
        assert_eq!(all, 12 * 9);
        let e = folders(&src, &settings(0)).unwrap_err();
        assert!(e.to_string().contains("not 0"), "{e}");
    }

    impl crate::task::Follow for Never {}

    #[test]
    fn a_photo_model_taught_on_pieces_notes_their_size() {
        let s = Settings {
            epochs: 1,
            learning_rate: 0.01,
            ..settings(0)
        };
        let source = with_boxes();
        let t = crate::task::Task {
            arch: lookup("photo-cnn").unwrap(),
            source: &source,
            settings: s,
            history: Vec::new(),
            checkpoints: None,
            base: None,
            ready: None,
            group: None,
        };
        let out = crate::task::fit(&t, &Never).unwrap();
        assert_eq!(out.spec.labels, ["scratch", "normal"]);
        assert_eq!(
            Tensors::read(&out.weights).unwrap().piece(),
            Some(FIT_LEAST)
        );
        // It opens as any photo model does.
        let m = mimir_arch::open(t.arch, &out.spec, &out.weights).unwrap();
        assert_eq!(m.width(), PHOTO_PIXELS);
    }
}
