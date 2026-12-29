// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! What a page shows: its text, piece by piece, where it stands, and the
//! lines and paragraphs those pieces make.

use std::collections::HashMap;
use std::rc::Rc;

use super::file::File;
use super::font::Font;
use super::object::{Dict, Lexer, Obj, Token};

/// How deep drawings may lie in one another, and how often a page's state
/// may be put aside.
const DEPTH: usize = 8;
const ASIDE: usize = 256;

/// The most pieces of drawing a file is read for.
const STEPS: usize = 50_000_000;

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

/// How text is shown at some point of a page.
#[derive(Clone)]
struct State {
    to_page: Matrix,
    font: Rc<Font>,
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
    /// Fonts read so far, by object number.
    fonts: HashMap<u32, Rc<Font>>,
    missing: Rc<Font>,
    steps: usize,
}

impl<'a> Reader<'a> {
    pub fn new(file: &'a File<'a>) -> Reader<'a> {
        Reader {
            file,
            fonts: HashMap::new(),
            missing: Rc::new(Font::missing()),
            steps: 0,
        }
    }

    /// The text of page d, whose resources a page above it may hold.
    pub fn page(&mut self, d: &Dict, resources: &Obj) -> String {
        let contents = self.file.get(d, "Contents");
        let mut b = Vec::new();
        match &contents {
            // The parts of a page are one text, apart by a space.
            Obj::Array(all) => {
                for part in all.iter() {
                    b.extend(self.file.stream(part).unwrap_or_default());
                    b.push(b'\n');
                }
            }
            _ => b = self.file.stream(d.get("Contents")).unwrap_or_default(),
        }
        let mut page = Page::default();
        self.draw(&b, resources, Matrix::ONE, 0, &mut page);
        page.text()
    }

    fn font(&mut self, resources: &Obj, name: &[u8]) -> Rc<Font> {
        let f = self.file;
        let fonts = resources.dict().map(|d| f.get(d, "Font"));
        let fonts = fonts.as_ref().and_then(Obj::dict);
        let Some((_, v)) = fonts.and_then(|d| d.iter().find(|(n, _)| *n == name)) else {
            return self.missing.clone();
        };
        let id = match v {
            Obj::Ref(id, _) => Some(*id),
            _ => None,
        };
        if let Some(font) = id.and_then(|id| self.fonts.get(&id)) {
            return font.clone();
        }
        let font = match f.follow(v).dict() {
            Some(d) => Rc::new(Font::read(f, d)),
            None => self.missing.clone(),
        };
        if let Some(id) = id {
            self.fonts.insert(id, font.clone());
        }
        font
    }

    fn draw(&mut self, b: &[u8], resources: &Obj, to_page: Matrix, depth: usize, page: &mut Page) {
        let mut l = Lexer::new(b, 0);
        let mut args: Vec<Obj> = Vec::new();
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
                    if args.len() < 64 {
                        args.push(v);
                    }
                    continue;
                }
                Err(Token::End) => return,
                Err(Token::Word(w)) => w,
                Err(_) => continue,
            };
            self.steps += 1;
            if self.steps > STEPS {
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
                    let name = args.first().map_or(&b""[..], Obj::name);
                    now.font = self.font(resources, name);
                    now.size = n(1);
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
                    let name = args.first().map_or(&b""[..], Obj::name);
                    self.drawing(name, resources, now.to_page, depth, page);
                }
                _ => {}
            }
            args.clear();
        }
    }

    /// Draws what a page keeps aside by name, unless it is a picture.
    fn drawing(&mut self, name: &[u8], res: &Obj, to_page: Matrix, depth: usize, page: &mut Page) {
        let f = self.file;
        let all = res.dict().map(|d| f.get(d, "XObject"));
        let all = all.as_ref().and_then(Obj::dict);
        let Some((_, v)) = all.and_then(|d| d.iter().find(|(n, _)| *n == name)) else {
            return;
        };
        let form = f.follow(v);
        let Some(d) = form.dict() else { return };
        if f.get(d, "Subtype").name() != b"Form" {
            return;
        }
        let m = Matrix::of(f.get(d, "Matrix").array()).unwrap_or(Matrix::ONE);
        let own = match f.get(d, "Resources") {
            Obj::Null => res.clone(),
            r => r,
        };
        if let Some(b) = f.stream(v) {
            self.draw(&b, &own, m.then(to_page), depth + 1, page);
        }
    }
}

/// The pieces of text a page shows, in the order it shows them, which for
/// columns and boxes is nearly always the order they are read in.
#[derive(Default)]
struct Page(Vec<Piece>);

impl Page {
    /// Shows a list of texts and the gaps between them, as TJ has it.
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
            now.font.show(v.bytes(), |s| {
                p.text.push_str(s.text.as_deref().unwrap_or_default());
                let wide = if s.space { now.word_gap } else { 0.0 };
                moved += (s.width * now.size + now.letter_gap + wide) * now.stretch;
            });
            *at = at.moved(moved, 0.0);
            p.end = place(now, *at).x;
            piece = Some(p);
        }
        self.0.extend(piece.filter(|p| !p.text.is_empty()));
    }

    /// The pieces as lines, a blank line between paragraphs.
    fn text(&self) -> String {
        let mut out = String::new();
        let mut last: Option<&Piece> = None;
        for p in &self.0 {
            let Some(l) = last else {
                out.push_str(&p.text);
                last = Some(p);
                continue;
            };
            let size = l.size.max(p.size).max(0.01);
            let down = l.y - p.y;
            if p.turn != l.turn {
                out.push_str("\n\n");
            } else if down.abs() < 0.5 * size {
                // Bold made by printing the same twice.
                if p.text == l.text && (p.x - l.x).abs() < 0.2 * size {
                    continue;
                }
                let gap = p.x - l.end;
                let apart = gap > GAP * size || gap < -0.5 * size;
                if apart && !out.ends_with(' ') && !p.text.starts_with(' ') {
                    out.push(' ');
                }
            } else if down > 1.7 * size || down < 0.0 {
                out.push_str("\n\n");
            } else {
                out.push('\n');
            }
            out.push_str(&p.text);
            last = Some(p);
        }
        out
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
