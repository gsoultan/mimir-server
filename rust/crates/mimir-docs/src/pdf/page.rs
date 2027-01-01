// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! What a page shows: its text, piece by piece, where it stands, and the
//! lines and paragraphs those pieces make.
//!
//! A page's text is written as it is read and ends once there is as much of
//! it as is wanted, so a page takes no more memory than what draws it, the
//! text wanted and the fonts in use.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::Rc;

use super::file::{File, MOST_OF_ONE};
use super::font::Font;
use super::object::{Args, Dict, Lexer, Obj, Token};
use crate::held::{Bytes, Spare};
use crate::work::Work;

/// How deep drawings may lie in one another, and how often a page's state
/// may be put aside.
const DEPTH: usize = 8;
const ASIDE: usize = 256;

/// The most pieces of drawing a file is read for, and how many bytes of work
/// one is about.
const STEPS: usize = 50_000_000;
const STEP: usize = 16;

/// How many letters and widths the fonts in use may have between them before
/// one more is read.
const FONTS: usize = 1 << 19;

/// How many values are kept before a word. The longest take six.
const ARGS: usize = 64;

/// A gap wider than this many sizes of the font is a space.
const GAP: f32 = 0.18;

#[derive(Clone, Copy, Debug, PartialEq)]
struct Matrix([f32; 6]);

impl Matrix {
    const ONE: Matrix = Matrix([1.0, 0.0, 0.0, 1.0, 0.0, 0.0]);

    fn of(v: &[Obj]) -> Option<Matrix> {
        let mut m = [0.0; 6];
        for (to, v) in m.iter_mut().zip(v) {
            *to = v.num()? as f32;
        }
        (v.len() >= 6).then_some(Matrix(m))
    }

    /// This one first, then other.
    fn then(self, other: Matrix) -> Matrix {
        let [a, b, c, d, e, f] = self.0;
        let [g, h, i, j, k, l] = other.0;
        Matrix([
            a * g + b * i,
            a * h + b * j,
            c * g + d * i,
            c * h + d * j,
            e * g + f * i + k,
            e * h + f * j + l,
        ])
    }

    fn moved(self, x: f32, y: f32) -> Matrix {
        Matrix([1.0, 0.0, 0.0, 1.0, x, y]).then(self)
    }
}

/// A piece of text and where it stands: along its line from x to end, on a
/// line at height y, turned by a multiple of 90 degrees.
#[derive(Clone, Debug)]
struct Piece {
    text: String,
    x: f32,
    end: f32,
    y: f32,
    size: f32,
    turn: u8,
}

/// A font's part of what all in use may take, given back when the last that
/// shows text with it is done.
struct Share {
    size: usize,
    all: Rc<Cell<usize>>,
}

impl Share {
    fn of(size: usize, all: &Rc<Cell<usize>>) -> Share {
        all.set(all.get().saturating_add(size));
        Share {
            size,
            all: all.clone(),
        }
    }
}

impl Drop for Share {
    fn drop(&mut self) {
        self.all.set(self.all.get().saturating_sub(self.size));
    }
}

/// A font in use.
type InUse = Rc<(Font, Share)>;

/// Fonts by object number.
type Fonts = RefCell<HashMap<u32, InUse>>;

impl Spare for Fonts {
    /// Those a page shows text with just now stay until it is done.
    fn let_go(&self) {
        if let Ok(mut fonts) = self.try_borrow_mut() {
            fonts.clear();
        }
    }
}

/// How text is shown at some point of a page.
#[derive(Clone)]
struct State {
    to_page: Matrix,
    font: InUse,
    size: f32,
    letter_gap: f32,
    word_gap: f32,
    stretch: f32,
    line: f32,
    rise: f32,
}

/// Reads the text of a file's pages.
pub struct Reader<'a> {
    file: &'a File<'a>,
    /// Those read so far.
    fonts: Rc<Fonts>,
    missing: InUse,
    /// What these and the fonts put aside on a page take together.
    in_use: Rc<Cell<usize>>,
    steps: usize,
}

impl<'a> Reader<'a> {
    pub fn new(file: &'a File<'a>) -> Reader<'a> {
        let in_use = Rc::default();
        let fonts = Rc::default();
        file.work.held().gives_way::<Fonts>(&fonts);
        Reader {
            file,
            fonts,
            missing: Rc::new((Font::missing(), Share::of(0, &in_use))),
            in_use,
            steps: 0,
        }
    }

    /// The text of page d, whose resources a page above it may hold: up to
    /// `most` bytes, or a letter and a line's end more.
    pub fn page(&mut self, d: &Dict, resources: &Obj, most: usize) -> String {
        let b = self.contents(d);
        let mut page = Page {
            out: String::new(),
            last: None,
            left: most,
            held: b.len(),
            work: self.file.work,
        };
        self.draw(&b, resources, Matrix::ONE, 0, &mut page);
        page.out
    }

    /// What draws page d. Where it is in parts they are one text, apart by a
    /// space, and no longer together than one alone may be.
    fn contents(&self, d: &Dict) -> Bytes {
        let f = self.file;
        let Obj::Array(parts) = f.get(d, "Contents") else {
            return f.stream(d.get("Contents")).unwrap_or_default();
        };
        let mut b = Bytes::of(f.work.held());
        for part in parts.iter() {
            let room = MOST_OF_ONE.saturating_sub(b.len());
            if room == 0 {
                break;
            }
            let part = f.stream_within(part, room).unwrap_or_default();
            if !b.extend(&part) || !b.extend(b"\n") {
                break;
            }
        }
        b
    }

    fn font(&mut self, resources: &Obj, name: &[u8]) -> InUse {
        let f = self.file;
        let Some(v) = f.resource(resources, "Font", name) else {
            return self.missing.clone();
        };
        let id = match v {
            Obj::Ref(id, _) => Some(id),
            _ => None,
        };
        let known = id.and_then(|id| self.fonts.borrow().get(&id).cloned());
        if let Some(font) = known {
            return font;
        }
        if self.in_use.get() > FONTS {
            // Those of the pages before are read again if they come back.
            self.fonts.let_go();
        }
        let v = f.follow(&v);
        // Still too many are had only by a page that puts them all aside.
        let d = v.dict().filter(|_| self.in_use.get() <= FONTS);
        let Some(d) = d else {
            return self.missing.clone();
        };
        let font = Font::read(f, d);
        let share = Share::of(font.size(), &self.in_use);
        let font = Rc::new((font, share));
        if let Some(id) = id {
            self.fonts.borrow_mut().insert(id, font.clone());
        }
        font
    }

    fn draw(
        &mut self,
        b: &[u8],
        resources: &Obj,
        to_page: Matrix,
        depth: usize,
        page: &mut Page<'_>,
    ) {
        let held = self.file.work.held();
        let mut l = Lexer::of(b, 0, held);
        let mut args = Args::new(ARGS, held);
        let mut now = State {
            to_page,
            font: self.missing.clone(),
            size: 1.0,
            letter_gap: 0.0,
            word_gap: 0.0,
            stretch: 1.0,
            line: 0.0,
            rise: 0.0,
        };
        let mut aside: Vec<State> = Vec::new();
        // Where the next letter goes, and where the line started.
        let (mut at, mut start) = (Matrix::ONE, Matrix::ONE);
        loop {
            let word = match l.value() {
                Ok(v) => {
                    args.push(v);
                    continue;
                }
                Err(Token::End) => return,
                Err(Token::Word(w)) => w,
                Err(_) => continue,
            };
            self.steps += 1;
            if self.steps > STEPS || page.left == 0 || !page.work.pass(STEP) {
                return;
            }
            let n = |i: usize| args.get(i).and_then(Obj::num).unwrap_or(0.0) as f32;
            match word {
                b"q" if aside.len() < ASIDE => aside.push(now.clone()),
                b"Q" => now = aside.pop().unwrap_or(now),
                b"cm" => {
                    if let Some(m) = Matrix::of(&args) {
                        now.to_page = m.then(now.to_page);
                    }
                }
                b"BT" => (at, start) = (Matrix::ONE, Matrix::ONE),
                b"Tf" => {
                    let name = args.first().map_or(&b""[..], Obj::name).to_vec();
                    now.size = n(1);
                    // All else said before the word is not held meanwhile.
                    args.clear();
                    now.font = self.font(resources, &name);
                }
                b"Tc" => now.letter_gap = n(0),
                b"Tw" => now.word_gap = n(0),
                b"Tz" => now.stretch = n(0) / 100.0,
                b"TL" => now.line = n(0),
                b"Ts" => now.rise = n(0),
                b"Td" | b"TD" => {
                    if word == b"TD" {
                        now.line = -n(1);
                    }
                    start = start.moved(n(0), n(1));
                    at = start;
                }
                b"Tm" => {
                    if let Some(m) = Matrix::of(&args) {
                        (at, start) = (m, m);
                    }
                }
                b"T*" => {
                    start = start.moved(0.0, -now.line);
                    at = start;
                }
                b"Tj" => page.show(&now, &mut at, args.get(..1).unwrap_or_default()),
                b"TJ" => {
                    let all = args.first().map_or(&[][..], Obj::array);
                    page.show(&now, &mut at, all);
                }
                b"'" | b"\"" => {
                    if word == b"\"" {
                        (now.word_gap, now.letter_gap) = (n(0), n(1));
                    }
                    start = start.moved(0.0, -now.line);
                    at = start;
                    let last = args.len().saturating_sub(1);
                    page.show(&now, &mut at, args.get(last..).unwrap_or_default());
                }
                b"ID" => l.skip_picture(),
                b"Do" if depth < DEPTH => {
                    let name = args.first().map_or(&b""[..], Obj::name).to_vec();
                    args.clear();
                    self.drawing(&name, resources, now.to_page, depth, page);
                }
                _ => {}
            }
            args.clear();
        }
    }

    /// Where the drawing v is put, and its own resources or else those of
    /// what it lies in. None for a picture.
    fn form(&self, v: &Obj, around: &Obj) -> Option<(Matrix, Obj)> {
        let f = self.file;
        let form = f.follow(v);
        let d = form.dict()?;
        if f.get(d, "Subtype").name() != b"Form" {
            return None;
        }
        let m = Matrix::of(f.get(d, "Matrix").array()).unwrap_or(Matrix::ONE);
        let own = match f.get(d, "Resources") {
            Obj::Null => around.clone(),
            r => r,
        };
        Some((m, own))
    }

    /// Draws what a page keeps aside by name, unless it is a picture. Only its
    /// bytes and its resources are held while it is drawn, for there may be
    /// another in it.
    fn drawing(
        &mut self,
        name: &[u8],
        res: &Obj,
        to_page: Matrix,
        depth: usize,
        page: &mut Page<'_>,
    ) {
        let f = self.file;
        let Some(v) = f.resource(res, "XObject", name) else {
            return;
        };
        let Some((m, own)) = self.form(&v, res) else {
            return;
        };
        // One byte more tells one that is too long from one that fits.
        let room = MOST_OF_ONE.saturating_sub(page.held) + 1;
        let Some(b) = f.stream_within(&v, room) else {
            return;
        };
        page.held += b.len();
        if page.held <= MOST_OF_ONE {
            self.draw(&b, &own, m.then(to_page), depth + 1, page);
        }
        page.held -= b.len();
    }
}

/// The text of a page so far. Its pieces come in the order the page shows
/// them, which for columns and boxes is nearly always the order they are
/// read in, and each is written where it goes after the last.
struct Page<'a> {
    out: String,
    last: Option<Piece>,
    /// How many more bytes of text are wanted.
    left: usize,
    /// How many bytes draw it at the moment: its own and those of the
    /// drawings in one another it has come to. No more are drawn than one
    /// stream may have.
    held: usize,
    work: &'a Work<'a>,
}

impl Page<'_> {
    /// Shows a list of texts and the gaps between them, as TJ has it, as far
    /// as text is still wanted.
    fn show(&mut self, now: &State, at: &mut Matrix, all: &[Obj]) {
        let mut piece: Option<Piece> = None;
        for v in all {
            if let Some(gap) = v.num() {
                let gap = -gap as f32 / 1000.0;
                *at = at.moved(gap * now.size * now.stretch, 0.0);
                if let Some(p) = piece
                    .as_mut()
                    .filter(|p| gap > GAP && !p.text.ends_with(' '))
                {
                    p.text.push(' ');
                }
                continue;
            }
            if v.bytes().is_empty() {
                continue;
            }
            let mut p = piece.take().unwrap_or_else(|| place(now, *at));
            let mut moved = 0.0;
            now.font.0.show(v.bytes(), |s| {
                p.text.push_str(s.text.as_deref().unwrap_or_default());
                let wide = if s.space { now.word_gap } else { 0.0 };
                moved += (s.width * now.size + now.letter_gap + wide) * now.stretch;
                p.text.len() < self.left && self.work.pass(1)
            });
            *at = at.moved(moved, 0.0);
            p.end = place(now, *at).x;
            let done = p.text.len() >= self.left;
            piece = Some(p);
            if done {
                break;
            }
        }
        if let Some(p) = piece.filter(|p| !p.text.is_empty()) {
            self.write(p);
        }
    }

    /// Writes a piece: on the line of the last one, on the next, or after a
    /// blank line where a paragraph starts.
    fn write(&mut self, p: Piece) {
        let had = self.out.len();
        if let Some(l) = &self.last {
            let size = l.size.max(p.size).max(0.01);
            let down = l.y - p.y;
            if p.turn != l.turn {
                self.out.push_str("\n\n");
            } else if down.abs() < 0.5 * size {
                // Bold made by printing the same twice.
                if p.text == l.text && (p.x - l.x).abs() < 0.2 * size {
                    return;
                }
                let gap = p.x - l.end;
                let apart = gap > GAP * size || gap < -0.5 * size;
                if apart && !self.out.ends_with(' ') && !p.text.starts_with(' ') {
                    self.out.push(' ');
                }
            } else if down > 1.7 * size || down < 0.0 {
                self.out.push_str("\n\n");
            } else {
                self.out.push('\n');
            }
        }
        self.out.push_str(&p.text);
        self.left = self.left.saturating_sub(self.out.len() - had);
        self.last = Some(p);
    }
}

/// An empty piece where a letter shown at a place goes.
fn place(now: &State, at: Matrix) -> Piece {
    let [a, b, c, d, e, f] = at.moved(0.0, now.rise).then(now.to_page).0;
    // Along which way the text runs on the page.
    let turn = if a.abs() >= b.abs() {
        if a >= 0.0 {
            0
        } else {
            2
        }
    } else if b > 0.0 {
        1
    } else {
        3
    };
    let (x, y) = match turn {
        0 => (e, f),
        1 => (f, -e),
        2 => (-e, -f),
        _ => (-f, e),
    };
    Piece {
        text: String::new(),
        x,
        end: x,
        y,
        size: (c.hypot(d) * now.size).abs(),
        turn,
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::super::file::MOST;
    use super::*;

    #[test]
    fn fonts_put_aside_take_no_more_than_so_much() {
        // Each of eight fonts explains a hundred thousand numbers, and that
        // an x is an A.
        let some = |i: usize| (i..i + 1000).map(|n| format!("<{n:06x}><0041>"));
        let table: String = (0..100_000)
            .step_by(1000)
            .map(|i| some(i).collect::<String>() + "endbfchar ")
            .chain(["<78><0041> endbfchar".to_owned()])
            .collect();
        let fonts: String = (10..18).map(|i| format!("/F{i} {i} 0 R")).collect();
        let shown: String = (10..18).map(|i| format!("q /F{i} 1 Tf(x)Tj ")).collect();
        let mut file = format!(
            "1 0 obj<</Type/Catalog>>endobj
            2 0 obj<</Font<<{fonts}>>>>endobj
            3 0 obj<</Contents 4 0 R>>endobj
            4 0 obj<<>>stream\n{shown}\nendstream endobj
            5 0 obj<</Contents 6 0 R>>endobj
            6 0 obj<<>>stream\n/F17 1 Tf(x)Tj\nendstream endobj
            7 0 obj<<>>stream\n{table}\nendstream endobj\n"
        );
        for i in 10..18 {
            file += &format!("{i} 0 obj<</Subtype/Type1/ToUnicode 7 0 R>>endobj\n");
        }
        let work = Work::new(MOST, &|| false);
        let f = File::open(file.as_bytes(), &work).unwrap();
        let mut reader = Reader::new(&f);
        let mut text_of = |id: u32| {
            let page = f.follow(&Obj::Ref(id, 0));
            let resources = f.follow(&Obj::Ref(2, 0));
            reader.page(page.dict().unwrap(), &resources, 100)
        };
        // Six fit, and the others' letters are taken as they are written.
        assert_eq!(text_of(3), "AAAAAAxx");
        // The next page has room for its own.
        assert_eq!(text_of(5), "A");
        drop(reader.fonts);
        assert_eq!(reader.in_use.get(), 0);
    }

    #[test]
    fn a_page_in_parts_is_no_longer_than_one_may_be() {
        let part = " ".repeat(1 << 20);
        let parts = "3 0 R ".repeat(100);
        let file = format!(
            "1 0 obj<</Type/Catalog>>endobj
            2 0 obj<</Contents[{parts}]>>endobj
            3 0 obj<</Length {}>>stream\n{part}\nendstream endobj",
            part.len()
        );
        let work = Work::new(MOST, &|| false);
        let f = File::open(file.as_bytes(), &work).unwrap();
        let page = f.follow(&Obj::Ref(2, 0));
        let b = Reader::new(&f).contents(page.dict().unwrap());
        assert_eq!(b.len(), MOST_OF_ONE + 1);
    }

    #[test]
    fn drawings_in_one_another_take_no_more_than_one_may() {
        // A drawing that shows an x and, below it, itself.
        let drawing = "(x)Tj 1 0 0 1 0 -9 cm /X Do";
        let file = format!(
            "1 0 obj<</Type/Catalog>>endobj
            2 0 obj<</XObject<</X 3 0 R>>>>endobj
            3 0 obj<</Subtype/Form>>stream\n{drawing}\nendstream endobj"
        );
        let work = Work::new(MOST, &|| false);
        let f = File::open(file.as_bytes(), &work).unwrap();
        let resources = f.follow(&Obj::Ref(2, 0));
        for (room, shown) in [(100, DEPTH), (3, 3), (0, 0)] {
            let held = MOST_OF_ONE - room * drawing.len();
            let mut page = Page {
                out: String::new(),
                last: None,
                left: 100,
                held,
                work: &work,
            };
            Reader::new(&f).drawing(b"X", &resources, Matrix::ONE, 0, &mut page);
            assert_eq!(page.out.matches('x').count(), shown);
            assert_eq!(page.held, held);
        }
    }
}
