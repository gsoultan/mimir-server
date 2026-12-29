// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! Go 1.27's compress/flate at level 5, the level archive/zip deflates
//! with, so a ZIP's deflated file comes out byte for byte as the Go server
//! writes it: the fast level-5 matcher (level5.go, deflatefast.go), the
//! tokens and their size estimate (token.go), Huffman codes built and
//! length-limited as huffman_code.go builds them, and the block choices of
//! huffman_bit_writer.go (stored, fixed, dynamic, a table reused). One
//! `Write` of everything, then `Close`, as the zip writer does it.
//! testdata/flate.json holds Go's own output for many inputs.

const MAX_STORE_BLOCK_SIZE: usize = 65535;
const MAX_MATCH_LENGTH: i32 = 258;
const TABLE_BITS: u8 = 15;
const TABLE_SIZE: usize = 1 << TABLE_BITS;
const HASH_LONG_BYTES: u8 = 7;
const BASE_MATCH_OFFSET: i32 = 1;
const BASE_MATCH_LENGTH: i32 = 3;
const MAX_MATCH_OFFSET: i32 = 1 << 15;
const ALLOC_HISTORY: usize = MAX_STORE_BLOCK_SIZE * 5;
/// Go's `(1 << 31) - allocHistory - maxStoreBlockSize - 1`.
const BUFFER_RESET: i32 = i32::MAX - ALLOC_HISTORY as i32 - MAX_STORE_BLOCK_SIZE as i32;

const LENGTH_SHIFT: u32 = 22;
const OFFSET_MASK: u32 = (1 << LENGTH_SHIFT) - 1;
const MATCH_TYPE: u32 = 1 << 30;
const MATCH_OFFSET_ONLY_MASK: u32 = 0xffff;

const OFFSET_CODE_COUNT: usize = 30;
const END_BLOCK_MARKER: usize = 256;
const LENGTH_CODES_START: usize = 257;
const CODEGEN_CODE_COUNT: usize = 19;
const BAD_CODE: u8 = 255;
const MAX_PREDEFINED_TOKENS: usize = 250;
const LITERAL_COUNT: usize = 286;
const LENGTH_EXTRA_BITS_MIN_CODE: u8 = 8;
const OFFSET_EXTRA_BITS_MIN_CODE: u32 = 4;
const MAX_INT32: i64 = i32::MAX as i64;

const CODEGEN_ORDER: [usize; 19] = [
    16, 17, 18, 0, 8, 7, 9, 6, 10, 5, 11, 4, 12, 3, 13, 2, 14, 1, 15,
];

/// `data` deflated as Go's `flate.NewWriter(w, 5)` deflates it in one
/// `Write` and a `Close`.
pub fn compress(data: &[u8]) -> Vec<u8> {
    let mut c = Deflate::new();
    c.write(data);
    c.finish()
}

/// Deflates what comes a piece at a time, as [`compress`] deflates it
/// whole, holding one window of it.
pub struct Deflate(Compressor);

impl Default for Deflate {
    fn default() -> Self {
        Deflate::new()
    }
}

impl Deflate {
    pub fn new() -> Deflate {
        Deflate(Compressor {
            w: BitWriter::new(),
            window: vec![0; MAX_STORE_BLOCK_SIZE],
            window_end: 0,
            tokens: Tokens::new(),
            fast: L5::new(),
            sync: false,
        })
    }

    pub fn write(&mut self, data: &[u8]) {
        let c = &mut self.0;
        let mut b = data;
        while !b.is_empty() {
            if c.window_end == c.window.len() || c.sync {
                c.step();
            }
            let n = b.len().min(c.window.len() - c.window_end);
            c.window[c.window_end..c.window_end + n].copy_from_slice(&b[..n]);
            c.window_end += n;
            b = &b[n..];
        }
    }

    /// What is deflated so far and not taken yet.
    pub fn take(&mut self) -> Vec<u8> {
        std::mem::take(&mut self.0.w.out)
    }

    /// The end of the stream, after what was taken.
    pub fn finish(self) -> Vec<u8> {
        let mut c = self.0;
        c.sync = true;
        c.step();
        c.w.write_stored_header(0, true);
        c.w.flush();
        c.w.out
    }
}

struct Compressor {
    w: BitWriter,
    window: Vec<u8>,
    window_end: usize,
    tokens: Tokens,
    fast: L5,
    sync: bool,
}

impl Compressor {
    /// Go's `deflateFast`.
    fn step(&mut self) {
        let end = self.window_end;
        let window = &self.window[..end];
        if end < self.window.len() {
            if !self.sync {
                return;
            }
            if end < 128 {
                if end == 0 {
                    return;
                }
                if end <= 32 {
                    self.w.write_stored_header(end, false);
                    self.w.write_bytes(window);
                } else {
                    self.w.write_block_huff(false, window, true);
                }
                self.tokens.reset();
                self.window_end = 0;
                self.fast.reset();
                return;
            }
        }
        self.fast.encode(&mut self.tokens, window);
        if self.tokens.n == 0 {
            self.w.write_stored_header(end, false);
            self.w.write_bytes(window);
        } else if self.tokens.n > end - (end >> 4) {
            self.w.write_block_huff(false, window, self.sync);
        } else {
            self.w
                .write_block_dynamic(&mut self.tokens, false, window, self.sync);
        }
        self.tokens.reset();
        self.window_end = 0;
    }
}

fn load32(b: &[u8], i: i32) -> u32 {
    usize::try_from(i)
        .ok()
        .and_then(|i| b.get(i..i + 4))
        .map_or(0, |s| u32::from_le_bytes([s[0], s[1], s[2], s[3]]))
}

fn load64(b: &[u8], i: i32) -> u64 {
    usize::try_from(i)
        .ok()
        .and_then(|i| b.get(i..i + 8))
        .map_or(0, |s| {
            u64::from_le_bytes([s[0], s[1], s[2], s[3], s[4], s[5], s[6], s[7]])
        })
}

fn byte_at(b: &[u8], i: i32) -> Option<u8> {
    usize::try_from(i).ok().and_then(|i| b.get(i).copied())
}

/// Go's `hashLen` for 4 and 7 bytes.
fn hash_len(u: u64, b: u8, n: u8) -> usize {
    const PRIME4: u32 = 2_654_435_761;
    const PRIME7: u64 = 58_295_818_150_454_627;
    if n == 7 {
        (((u << (64 - 56)).wrapping_mul(PRIME7)) >> (64 - b)) as u32 as usize
    } else {
        ((u as u32).wrapping_mul(PRIME4) >> (32 - b)) as usize
    }
}

/// How many bytes a and b share from the start, up to a's length.
fn match_len(a: &[u8], b: &[u8]) -> i32 {
    a.iter().zip(b).take_while(|(x, y)| x == y).count() as i32
}

fn slice_from(src: &[u8], i: i32) -> &[u8] {
    usize::try_from(i)
        .ok()
        .and_then(|i| src.get(i..))
        .unwrap_or(&[])
}

fn match_len_limited(s: i32, t: i32, src: &[u8]) -> i32 {
    let a = slice_from(src, s);
    let a = &a[..a.len().min((MAX_MATCH_LENGTH - 4) as usize)];
    match_len(a, slice_from(src, t))
}

fn match_len_long(s: i32, t: i32, src: &[u8]) -> i32 {
    match_len(slice_from(src, s), slice_from(src, t))
}

#[derive(Clone, Copy, Default)]
struct Prev {
    cur: i32,
    prev: i32,
}

/// Go's `fastEncL5` and its `fastGen`.
struct L5 {
    hist: Vec<u8>,
    /// What Go's `cap(e.hist)` would be.
    hist_cap: usize,
    cur: i32,
    table: Vec<i32>,
    b_table: Vec<Prev>,
}

impl L5 {
    fn new() -> L5 {
        L5 {
            hist: Vec::new(),
            hist_cap: 0,
            cur: MAX_STORE_BLOCK_SIZE as i32,
            table: vec![0; TABLE_SIZE],
            b_table: vec![Prev::default(); TABLE_SIZE],
        }
    }

    fn reset(&mut self) {
        if self.hist_cap < ALLOC_HISTORY {
            self.hist = Vec::with_capacity(ALLOC_HISTORY);
            self.hist_cap = ALLOC_HISTORY;
        }
        if self.cur <= BUFFER_RESET {
            self.cur += MAX_MATCH_OFFSET + self.hist.len() as i32;
        }
        self.hist.clear();
    }

    fn add_block(&mut self, src: &[u8]) -> i32 {
        if self.hist.len() + src.len() > self.hist_cap {
            if self.hist_cap == 0 {
                self.hist = Vec::with_capacity(ALLOC_HISTORY);
                self.hist_cap = ALLOC_HISTORY;
            } else {
                let offset = self.hist.len() - MAX_MATCH_OFFSET as usize;
                self.hist
                    .copy_within(offset..offset + MAX_MATCH_OFFSET as usize, 0);
                self.cur += offset as i32;
                self.hist.truncate(MAX_MATCH_OFFSET as usize);
            }
        }
        let s = self.hist.len() as i32;
        self.hist.extend_from_slice(src);
        s
    }

    /// Go's `fastEncL5.encode`.
    fn encode(&mut self, dst: &mut Tokens, src: &[u8]) {
        const INPUT_MARGIN: i32 = 12 - 1;
        const MIN_NON_LITERAL_BLOCK_SIZE: usize = 1 + 1 + INPUT_MARGIN as usize;
        const HASH_SHORT_BYTES: u8 = 4;
        while self.cur >= BUFFER_RESET {
            if self.hist.is_empty() {
                self.table.fill(0);
                self.b_table.fill(Prev::default());
                self.cur = MAX_MATCH_OFFSET;
                break;
            }
            let min_off = self.cur + self.hist.len() as i32 - MAX_MATCH_OFFSET;
            for v in &mut self.table {
                *v = if *v <= min_off {
                    0
                } else {
                    *v - self.cur + MAX_MATCH_OFFSET
                };
            }
            for v in &mut self.b_table {
                if v.cur <= min_off {
                    v.cur = 0;
                    v.prev = 0;
                } else {
                    v.cur = v.cur - self.cur + MAX_MATCH_OFFSET;
                    v.prev = if v.prev <= min_off {
                        0
                    } else {
                        v.prev - self.cur + MAX_MATCH_OFFSET
                    };
                }
            }
            self.cur = MAX_MATCH_OFFSET;
        }
        let mut s = self.add_block(src);
        if src.len() < MIN_NON_LITERAL_BLOCK_SIZE {
            dst.n = src.len();
            return;
        }
        let cur = self.cur;
        let src = &self.hist;
        let table = &mut self.table;
        let b_table = &mut self.b_table;
        let push = |b: &mut Vec<Prev>, h: usize, v: i32| {
            if let Some(e) = b.get_mut(h) {
                e.prev = e.cur;
                e.cur = v;
            }
        };
        let mut next_emit = s;
        let s_limit = src.len() as i32 - INPUT_MARGIN;
        let mut cv = load64(src, s);
        'outer: loop {
            const SKIP_LOG: i32 = 6;
            const DO_EVERY: i32 = 1;
            let mut next_s = s;
            let mut l: i32;
            let mut t: i32;
            loop {
                let mut next_hash_s = hash_len(cv, TABLE_BITS, HASH_SHORT_BYTES);
                let mut next_hash_l = hash_len(cv, TABLE_BITS, HASH_LONG_BYTES);
                s = next_s;
                next_s = s + DO_EVERY + ((s - next_emit) >> SKIP_LOG);
                if next_s > s_limit {
                    break 'outer;
                }
                let s_candidate = table[next_hash_s];
                let mut l_candidate = b_table[next_hash_l];
                let next = load64(src, next_s);
                table[next_hash_s] = s + cur;
                push(b_table, next_hash_l, s + cur);
                next_hash_s = hash_len(next, TABLE_BITS, HASH_SHORT_BYTES);
                next_hash_l = hash_len(next, TABLE_BITS, HASH_LONG_BYTES);
                t = l_candidate.cur - cur;
                if s - t < MAX_MATCH_OFFSET {
                    if cv as u32 == load32(src, t) {
                        table[next_hash_s] = next_s + cur;
                        push(b_table, next_hash_l, next_s + cur);
                        let t2 = l_candidate.prev - cur;
                        l = 0;
                        if s - t2 < MAX_MATCH_OFFSET && cv as u32 == load32(src, t2) {
                            l = match_len_limited(s + 4, t + 4, src) + 4;
                            let ml1 = match_len_limited(s + 4, t2 + 4, src) + 4;
                            if ml1 > l {
                                t = t2;
                                l = ml1;
                            }
                        }
                        break;
                    }
                    t = l_candidate.prev - cur;
                    if s - t < MAX_MATCH_OFFSET && cv as u32 == load32(src, t) {
                        table[next_hash_s] = next_s + cur;
                        push(b_table, next_hash_l, next_s + cur);
                        l = 0;
                        break;
                    }
                }
                t = s_candidate - cur;
                if s - t < MAX_MATCH_OFFSET && cv as u32 == load32(src, t) {
                    l = match_len_limited(s + 4, t + 4, src) + 4;
                    l_candidate = b_table[next_hash_l];
                    table[next_hash_s] = next_s + cur;
                    push(b_table, next_hash_l, next_s + cur);
                    let mut t2 = l_candidate.cur - cur;
                    if next_s - t2 < MAX_MATCH_OFFSET {
                        if load32(src, t2) == next as u32 {
                            let ml = match_len_limited(next_s + 4, t2 + 4, src) + 4;
                            if ml > l {
                                t = t2;
                                s = next_s;
                                l = ml;
                                break;
                            }
                        }
                        t2 = l_candidate.prev - cur;
                        if next_s - t2 < MAX_MATCH_OFFSET && load32(src, t2) == next as u32 {
                            let ml = match_len_limited(next_s + 4, t2 + 4, src) + 4;
                            if ml > l {
                                t = t2;
                                s = next_s;
                                l = ml;
                                break;
                            }
                        }
                    }
                    break;
                }
                cv = next;
            }
            if l == 0 {
                l = match_len_long(s + 4, t + 4, src) + 4;
            } else if l == MAX_MATCH_LENGTH {
                l += match_len_long(s + l, t + l, src);
            }
            let s_at = s + l;
            if l < 30 && s_at < s_limit {
                const SKIP_BEGINNING: i32 = 2;
                let h = hash_len(load64(src, s_at), TABLE_BITS, HASH_LONG_BYTES);
                let e_long = b_table[h].cur;
                let t2 = e_long - cur - l + SKIP_BEGINNING;
                let s2 = s + SKIP_BEGINNING;
                let off = s2 - t2;
                if t2 >= 0 && off < MAX_MATCH_OFFSET && off > 0 {
                    let l2 = match_len_long(s2, t2, src);
                    if l2 > l {
                        t = t2;
                        l = l2;
                        s = s2;
                    }
                }
            }
            while t > 0 && s > next_emit && byte_at(src, t - 1) == byte_at(src, s - 1) {
                s -= 1;
                t -= 1;
                l += 1;
            }
            if next_emit < s {
                for &v in &src[next_emit as usize..s as usize] {
                    dst.add_literal(v);
                }
            }
            dst.add_match_long(l, (s - t - BASE_MATCH_OFFSET) as u32);
            s += l;
            next_emit = s;
            if next_s >= s {
                s = next_s + 1;
            }
            if s >= s_limit {
                break 'outer;
            }
            const HASH_EVERY: i32 = 3;
            let mut i = s - l + 1;
            if i < s - 1 {
                let mut cv = load64(src, i);
                let mut t = i + cur;
                table[hash_len(cv, TABLE_BITS, HASH_SHORT_BYTES)] = t;
                push(b_table, hash_len(cv, TABLE_BITS, HASH_LONG_BYTES), t);
                cv >>= 8;
                t += 1;
                push(b_table, hash_len(cv, TABLE_BITS, HASH_LONG_BYTES), t);
                cv >>= 8;
                t += 1;
                table[hash_len(cv, TABLE_BITS, HASH_SHORT_BYTES)] = t;
                i += 4;
                while i < s - 1 {
                    let cv = load64(src, i);
                    let t = i + cur;
                    push(b_table, hash_len(cv, TABLE_BITS, HASH_LONG_BYTES), t);
                    table[hash_len(cv >> 8, TABLE_BITS, HASH_SHORT_BYTES)] = t + 1;
                    i += HASH_EVERY;
                }
            }
            let x = load64(src, s - 1);
            let o = cur + s - 1;
            table[hash_len(x, TABLE_BITS, HASH_SHORT_BYTES)] = o;
            push(b_table, hash_len(x, TABLE_BITS, HASH_LONG_BYTES), o);
            cv = x >> 8;
        }
        // Emit the remainder.
        if (next_emit as usize) < src.len() {
            if dst.n == 0 {
                return;
            }
            for &v in &src[next_emit as usize..] {
                dst.add_literal(v);
            }
        }
    }
}

/// Go's `tokens`.
struct Tokens {
    extra_hist: [u16; 32],
    off_hist: [u16; 32],
    lit_hist: [u16; 256],
    n: usize,
    tokens: Vec<u32>,
}

impl Tokens {
    fn new() -> Tokens {
        Tokens {
            extra_hist: [0; 32],
            off_hist: [0; 32],
            lit_hist: [0; 256],
            n: 0,
            tokens: vec![0; 65536],
        }
    }

    fn reset(&mut self) {
        if self.n == 0 {
            return;
        }
        self.n = 0;
        self.lit_hist = [0; 256];
        self.extra_hist = [0; 32];
        self.off_hist = [0; 32];
    }

    fn push(&mut self, t: u32) {
        if let Some(slot) = self.tokens.get_mut(self.n) {
            *slot = t;
        }
        self.n += 1;
    }

    fn add_literal(&mut self, lit: u8) {
        self.push(u32::from(lit));
        let h = &mut self.lit_hist[usize::from(lit)];
        *h = h.wrapping_add(1);
    }

    fn add_match_long(&mut self, mut xlength: i32, xoffset: u32) {
        let oc = offset_code(xoffset);
        let xoffset = xoffset | (oc << 16);
        while xlength > 0 {
            let mut xl = xlength;
            if xl > 258 {
                xl = if xl > 258 + BASE_MATCH_LENGTH {
                    258
                } else {
                    258 - BASE_MATCH_LENGTH
                };
            }
            xlength -= xl;
            xl -= BASE_MATCH_LENGTH;
            let lc = usize::from(LENGTH_CODES1[usize::from(xl as u8)]);
            self.extra_hist[lc] = self.extra_hist[lc].wrapping_add(1);
            let o = (oc & 31) as usize;
            self.off_hist[o] = self.off_hist[o].wrapping_add(1);
            self.push(MATCH_TYPE | ((xl as u32) << LENGTH_SHIFT) | xoffset);
        }
    }

    fn add_eob(&mut self) {
        self.push(END_BLOCK_MARKER as u32);
        self.extra_hist[0] = self.extra_hist[0].wrapping_add(1);
    }

    fn slice(&self) -> &[u32] {
        &self.tokens[..self.n.min(self.tokens.len())]
    }

    /// Go's `EstimatedBits`: the Shannon size of the tokens, roughly.
    fn estimated_bits(&self) -> i64 {
        let mut shannon = 0.0_f32;
        let mut bits: i64 = 0;
        let mut n_matches: i64 = 0;
        let total = self.n;
        let size = |v: u16, inv: f32| {
            let n = f32::from(v);
            go_min32(15.0, go_max32(1.0, -fast_log2(n * inv))) * n
        };
        if total > 0 {
            let inv = 1.0 / total as f32;
            for &v in &self.lit_hist {
                if v > 0 {
                    shannon += size(v, inv);
                }
            }
            shannon += 15.0;
            for (i, &v) in self.extra_hist[1..LITERAL_COUNT - 256].iter().enumerate() {
                if v > 0 {
                    shannon += size(v, inv);
                    bits += i64::from(LENGTH_EXTRA_BITS[i & 31]) * i64::from(v);
                    n_matches += i64::from(v);
                }
            }
        }
        if n_matches > 0 {
            let inv = 1.0 / n_matches as f32;
            for (i, &v) in self.off_hist[..OFFSET_CODE_COUNT].iter().enumerate() {
                if v > 0 {
                    shannon += size(v, inv);
                    bits += i64::from(OFFSET_EXTRA_BITS[i & 31]) * i64::from(v);
                }
            }
        }
        shannon as i64 + bits
    }
}

/// Go's builtin `min` and `max` on float32 (no NaN here).
fn go_min32(a: f32, b: f32) -> f32 {
    if b < a {
        b
    } else {
        a
    }
}

fn go_max32(a: f32, b: f32) -> f32 {
    if b > a {
        b
    } else {
        a
    }
}

/// Go's `mFastLog2`, its constants as Go rounds them to float32.
fn fast_log2(val: f32) -> f32 {
    let (a, b, c) = (
        f32::from_bits(0xbeb0_8ff9), // -0.34484843
        f32::from_bits(0x4001_9420), // 2.02466578
        f32::from_bits(0x3f2c_c4c7), // 0.67487759
    );
    let mut ux = val.to_bits() as i32;
    let mut log2 = (((ux >> 23) & 255) - 128) as f32;
    ux &= -0x7f80_0001;
    ux = ux.wrapping_add(127 << 23);
    let uval = f32::from_bits(ux as u32);
    log2 += (a * uval + b) * uval - c;
    log2
}

fn offset_code(off: u32) -> u32 {
    if off < 256 {
        OFFSET_CODES[off as usize]
    } else {
        OFFSET_CODES14[usize::from((off >> 7) as u8)]
    }
}

/// A Huffman code: its length in the low 8 bits, the code above.
type Hcode = u32;

fn hcode(code: u16, length: u8) -> Hcode {
    u32::from(length) | (u32::from(code) << 8)
}

fn hlen(h: Hcode) -> u8 {
    h as u8
}

fn code64(h: Hcode) -> u64 {
    u64::from(h >> 8)
}

fn reverse_bits(x: u16, b: u8) -> u16 {
    (x << ((16 - b) & 15)).reverse_bits()
}

#[derive(Clone, Copy, Default)]
struct Node {
    literal: u16,
    freq: u16,
}

#[derive(Clone, Copy, Default)]
struct LevelInfo {
    level: i32,
    last_freq: i32,
    next_char_freq: i32,
    next_pair_freq: i32,
    needed: i32,
}

/// Go's `huffmanEncoder`. `codes` is as long as Go's slice's capacity:
/// Go reads past its length up to there.
#[derive(Clone)]
struct Encoder {
    codes: Vec<Hcode>,
    bit_count: [i32; 17],
}

impl Encoder {
    fn new(size: usize) -> Encoder {
        let bits = usize::BITS - (size - 1).leading_zeros();
        Encoder {
            codes: vec![0; 1 << bits],
            bit_count: [0; 17],
        }
    }

    fn code(&self, i: usize) -> Hcode {
        self.codes.get(i).copied().unwrap_or(0)
    }

    fn bit_length(&self, freq: &[u16]) -> i64 {
        freq.iter()
            .enumerate()
            .filter(|(_, &f)| f != 0)
            .map(|(i, &f)| i64::from(f) * i64::from(hlen(self.code(i))))
            .sum()
    }

    fn can_encode_len(&self, freq: &[u16]) -> i64 {
        let mut total = 0;
        for (i, &f) in freq.iter().enumerate() {
            if f != 0 {
                let code = self.code(i);
                if code == 0 {
                    return MAX_INT32;
                }
                total += i64::from(f) * i64::from(hlen(code));
            }
        }
        total
    }

    /// Go's `huffmanEncoder.generate`.
    fn generate(&mut self, freq: &[u16], max_bits: i32) {
        let mut list: Vec<Node> = Vec::with_capacity(freq.len() + 1);
        for (i, &f) in freq.iter().enumerate() {
            if f != 0 {
                list.push(Node {
                    literal: i as u16,
                    freq: f,
                });
            } else if let Some(c) = self.codes.get_mut(i) {
                *c = 0;
            }
        }
        if list.len() <= 2 {
            for (i, node) in list.iter().enumerate() {
                if let Some(c) = self.codes.get_mut(usize::from(node.literal)) {
                    *c = hcode(i as u16, 1);
                }
            }
            return;
        }
        list.sort_by_key(|n| (i64::from(n.freq) << 10) + i64::from(n.literal));
        let counts = self.bit_counts(&list, max_bits);
        self.assign(&counts, &mut list);
    }

    /// Go's `bitCounts`: how many literals get each code length, at most
    /// `max_bits` long.
    fn bit_counts(&mut self, list: &[Node], max_bits: i32) -> Vec<i32> {
        let n = list.len() as i32;
        let mut list = list.to_vec();
        list.push(Node {
            literal: u16::MAX,
            freq: u16::MAX,
        });
        let max_bits = max_bits.min(n - 1);
        let freq = |i: usize| list.get(i).map_or(0, |e| i32::from(e.freq));
        let mut levels = [LevelInfo::default(); 17];
        let mut leaf_counts = [[0_i32; 16]; 17];
        for level in 1..=max_bits {
            let l = level as usize;
            levels[l] = LevelInfo {
                level,
                last_freq: freq(1),
                next_char_freq: freq(2),
                next_pair_freq: freq(0) + freq(1),
                needed: 0,
            };
            leaf_counts[l][l] = 2;
            if level == 1 {
                levels[l].next_pair_freq = i32::MAX;
            }
        }
        let mb = max_bits as usize;
        levels[mb].needed = 2 * n - 4;
        let mut level = mb;
        while level < 16 {
            let mut l = levels[level];
            if l.next_pair_freq == i32::MAX && l.next_char_freq == i32::MAX {
                levels[level].needed = 0;
                levels[level + 1].next_pair_freq = i32::MAX;
                level += 1;
                continue;
            }
            let prev_freq = l.last_freq;
            if l.next_char_freq < l.next_pair_freq {
                let nn = leaf_counts[level][level] + 1;
                l.last_freq = l.next_char_freq;
                leaf_counts[level][level] = nn;
                let e = list.get(nn as usize).copied().unwrap_or(Node {
                    literal: u16::MAX,
                    freq: u16::MAX,
                });
                l.next_char_freq = if e.literal < u16::MAX {
                    i32::from(e.freq)
                } else {
                    i32::MAX
                };
            } else {
                l.last_freq = l.next_pair_freq;
                let save = leaf_counts[level][level];
                leaf_counts[level] = leaf_counts[level - 1];
                leaf_counts[level][level] = save;
                levels[(l.level - 1) as usize].needed = 2;
            }
            l.needed -= 1;
            levels[level] = l;
            if l.needed == 0 {
                if l.level == max_bits {
                    break;
                }
                levels[(l.level + 1) as usize].next_pair_freq = prev_freq + l.last_freq;
                level += 1;
            } else {
                while levels[level - 1].needed > 0 {
                    level -= 1;
                }
            }
        }
        let counts = leaf_counts[mb];
        // How many literals get each code length, from 1 bit up.
        for (bits, level) in (1..=mb).rev().enumerate() {
            self.bit_count[bits + 1] = counts[level] - counts[level - 1];
        }
        self.bit_count[..=mb].to_vec()
    }

    /// Go's `assignEncodingAndSize`.
    fn assign(&mut self, bit_count: &[i32], list: &mut [Node]) {
        let mut code: u16 = 0;
        let mut end = list.len();
        for (n, &bits) in bit_count.iter().enumerate() {
            code <<= 1;
            if n == 0 || bits == 0 {
                continue;
            }
            let bits = bits as usize;
            let chunk = &mut list[end - bits..end];
            chunk.sort_by_key(|n| n.literal);
            for node in chunk.iter() {
                if let Some(c) = self.codes.get_mut(usize::from(node.literal)) {
                    *c = hcode(reverse_bits(code, n as u8), n as u8);
                }
                code = code.wrapping_add(1);
            }
            end -= bits;
        }
    }
}

fn fixed_literal_encoding() -> &'static Encoder {
    static FIXED: std::sync::OnceLock<Encoder> = std::sync::OnceLock::new();
    FIXED.get_or_init(|| {
        let mut h = Encoder::new(LITERAL_COUNT);
        for ch in 0..LITERAL_COUNT as u16 {
            let (bits, size) = match ch {
                0..=143 => (ch + 48, 8),
                144..=255 => (ch + 400 - 144, 9),
                256..=279 => (ch - 256, 7),
                _ => (ch + 192 - 280, 8),
            };
            h.codes[usize::from(ch)] = hcode(reverse_bits(bits, size), size);
        }
        h
    })
}

fn fixed_offset_encoding() -> &'static Encoder {
    static FIXED: std::sync::OnceLock<Encoder> = std::sync::OnceLock::new();
    FIXED.get_or_init(|| {
        let mut h = Encoder::new(30);
        for ch in 0..30_u16 {
            h.codes[usize::from(ch)] = hcode(reverse_bits(ch, 5), 5);
        }
        h
    })
}

fn huff_offset() -> &'static Encoder {
    static OFF: std::sync::OnceLock<Encoder> = std::sync::OnceLock::new();
    OFF.get_or_init(|| {
        let mut freq = [0_u16; OFFSET_CODE_COUNT];
        freq[0] = 1;
        let mut h = Encoder::new(OFFSET_CODE_COUNT);
        h.generate(&freq, 15);
        h
    })
}

/// Which table a block is written with.
#[derive(Clone, Copy, PartialEq)]
enum Table {
    Fixed,
    Own,
}

/// Go's `huffmanBitWriter`, its bits going straight into `out` in order.
struct BitWriter {
    out: Vec<u8>,
    bits: u64,
    nbits: u32,
    wrote_huffman: bool,
    literal_encoding: Encoder,
    tmp_lit_encoding: Encoder,
    offset_encoding: Encoder,
    codegen_encoding: Encoder,
    prev_header: i64,
    log_new_table_penalty: u32,
    literal_freq: [u16; LENGTH_CODES_START + 32],
    offset_freq: [u16; 32],
    codegen_freq: [u16; CODEGEN_CODE_COUNT],
    codegen: [u8; LITERAL_COUNT + OFFSET_CODE_COUNT + 1],
}

impl BitWriter {
    fn new() -> BitWriter {
        BitWriter {
            out: Vec::new(),
            bits: 0,
            nbits: 0,
            wrote_huffman: false,
            literal_encoding: Encoder::new(LITERAL_COUNT),
            tmp_lit_encoding: Encoder::new(LITERAL_COUNT),
            offset_encoding: Encoder::new(OFFSET_CODE_COUNT),
            codegen_encoding: Encoder::new(CODEGEN_CODE_COUNT),
            prev_header: 0,
            // Levels 1 to 6.
            log_new_table_penalty: 7,
            literal_freq: [0; LENGTH_CODES_START + 32],
            offset_freq: [0; 32],
            codegen_freq: [0; CODEGEN_CODE_COUNT],
            codegen: [0; LITERAL_COUNT + OFFSET_CODE_COUNT + 1],
        }
    }

    fn write_bits(&mut self, b: u64, nb: u32) {
        self.bits |= b << self.nbits;
        self.nbits += nb;
        while self.nbits >= 8 {
            self.out.push(self.bits as u8);
            self.bits >>= 8;
            self.nbits -= 8;
        }
    }

    fn write_code(&mut self, c: Hcode) {
        self.write_bits(code64(c), u32::from(hlen(c)));
    }

    fn eob(&self) -> Hcode {
        self.literal_encoding.code(END_BLOCK_MARKER)
    }

    fn flush(&mut self) {
        if self.prev_header > 0 {
            self.write_code(self.eob());
            self.prev_header = 0;
        }
        if self.nbits > 0 {
            self.out.push(self.bits as u8);
        }
        self.bits = 0;
        self.nbits = 0;
    }

    fn write_bytes(&mut self, bytes: &[u8]) {
        self.out.extend_from_slice(bytes);
    }

    fn can_reuse(&self, t: &Tokens) -> bool {
        let off = &self.offset_encoding;
        if (0..OFFSET_CODE_COUNT).any(|i| t.off_hist[i] != 0 && off.code(i) == 0) {
            return false;
        }
        let lit = &self.literal_encoding;
        if (0..LITERAL_COUNT - 256).any(|i| t.extra_hist[i] != 0 && lit.code(256 + i) == 0) {
            return false;
        }
        !(0..256).any(|i| t.lit_hist[i] != 0 && lit.code(i) == 0)
    }

    /// Go's `generateCodegen`: the code lengths of both tables, run-length
    /// coded.
    /// The offsets come from the literals-only table when `huff`.
    fn generate_codegen(&mut self, num_literals: usize, num_offsets: usize, huff: bool) {
        self.codegen_freq = [0; CODEGEN_CODE_COUNT];
        let lit_enc = &self.literal_encoding;
        let off_enc = if huff {
            huff_offset()
        } else {
            &self.offset_encoding
        };
        let mut codegen = self.codegen;
        for (i, c) in codegen[..num_literals].iter_mut().enumerate() {
            *c = hlen(lit_enc.code(i));
        }
        for (i, c) in codegen[num_literals..num_literals + num_offsets]
            .iter_mut()
            .enumerate()
        {
            *c = hlen(off_enc.code(i));
        }
        codegen[num_literals + num_offsets] = BAD_CODE;
        let freq = &mut self.codegen_freq;
        let mut bump = |c: u8| {
            if let Some(f) = freq.get_mut(usize::from(c)) {
                *f = f.wrapping_add(1);
            }
        };
        let mut size = codegen[0];
        let mut count: i32 = 1;
        let mut out = 0;
        let mut in_index = 1;
        while size != BAD_CODE {
            let next_size = codegen[in_index];
            in_index += 1;
            if next_size == size {
                count += 1;
                continue;
            }
            if size != 0 {
                codegen[out] = size;
                out += 1;
                bump(size);
                count -= 1;
                while count >= 3 {
                    let n = count.min(6);
                    codegen[out] = 16;
                    codegen[out + 1] = (n - 3) as u8;
                    out += 2;
                    bump(16);
                    count -= n;
                }
            } else {
                while count >= 11 {
                    let n = count.min(138);
                    codegen[out] = 18;
                    codegen[out + 1] = (n - 11) as u8;
                    out += 2;
                    bump(18);
                    count -= n;
                }
                if count >= 3 {
                    codegen[out] = 17;
                    codegen[out + 1] = (count - 3) as u8;
                    out += 2;
                    bump(17);
                    count = 0;
                }
            }
            count -= 1;
            while count >= 0 {
                codegen[out] = size;
                out += 1;
                bump(size);
                count -= 1;
            }
            size = next_size;
            count = 1;
        }
        codegen[out] = BAD_CODE;
        self.codegen = codegen;
    }

    fn codegens(&self) -> usize {
        let mut n = self.codegen_freq.len();
        while n > 4 && self.codegen_freq[CODEGEN_ORDER[n - 1]] == 0 {
            n -= 1;
        }
        n
    }

    fn header_size(&self) -> (i64, usize) {
        let n = self.codegens();
        let f = |i: usize| i64::from(self.codegen_freq[i]);
        (
            3 + 5
                + 5
                + 4
                + 3 * n as i64
                + self.codegen_encoding.bit_length(&self.codegen_freq)
                + f(16) * 2
                + f(17) * 3
                + f(18) * 7,
            n,
        )
    }

    fn own_size(&self) -> i64 {
        self.literal_encoding.bit_length(&self.literal_freq)
            + self.offset_encoding.bit_length(&self.offset_freq)
    }

    fn dynamic_size(&self, extra_bits: i64) -> (i64, usize) {
        let (header, n) = self.header_size();
        (header + self.own_size() + extra_bits, n)
    }

    fn extra_bit_size(&self) -> i64 {
        let mut total = 0;
        for (i, &n) in self.literal_freq[257..LITERAL_COUNT].iter().enumerate() {
            total += i64::from(n) * i64::from(LENGTH_EXTRA_BITS[i & 31]);
        }
        for (i, &n) in self.offset_freq[..OFFSET_CODE_COUNT].iter().enumerate() {
            total += i64::from(n) * i64::from(OFFSET_EXTRA_BITS[i & 31]);
        }
        total
    }

    fn fixed_size(&self, extra_bits: i64) -> i64 {
        3 + fixed_literal_encoding().bit_length(&self.literal_freq)
            + fixed_offset_encoding().bit_length(&self.offset_freq)
            + extra_bits
    }

    fn stored_size(input: &[u8]) -> (i64, bool) {
        if input.len() <= MAX_STORE_BLOCK_SIZE {
            ((input.len() as i64 + 5) * 8, true)
        } else {
            (0, false)
        }
    }

    fn write_dynamic_header(
        &mut self,
        num_literals: usize,
        num_offsets: usize,
        num_codegens: usize,
        eof: bool,
    ) {
        self.write_bits(if eof { 5 } else { 4 }, 3);
        self.write_bits((num_literals - 257) as u64, 5);
        self.write_bits((num_offsets - 1) as u64, 5);
        self.write_bits((num_codegens - 4) as u64, 4);
        for &i in &CODEGEN_ORDER[..num_codegens] {
            let v = hlen(self.codegen_encoding.code(i));
            self.write_bits(u64::from(v), 3);
        }
        let mut i = 0;
        loop {
            let word = self.codegen[i];
            i += 1;
            if word == BAD_CODE {
                break;
            }
            self.write_code(self.codegen_encoding.code(usize::from(word)));
            let extra = match word {
                16 => 2,
                17 => 3,
                18 => 7,
                _ => 0,
            };
            if extra > 0 {
                self.write_bits(u64::from(self.codegen[i]), extra);
                i += 1;
            }
        }
    }

    fn write_stored_header(&mut self, length: usize, eof: bool) {
        if self.prev_header > 0 {
            self.write_code(self.eob());
            self.prev_header = 0;
        }
        if length == 0 && eof {
            self.write_fixed_header(eof);
            self.write_bits(0, 7);
            self.flush();
            return;
        }
        self.write_bits(u64::from(eof), 3);
        self.flush();
        self.write_bits(length as u64, 16);
        self.write_bits(u64::from(!(length as u16)), 16);
    }

    fn write_fixed_header(&mut self, eof: bool) {
        if self.prev_header > 0 {
            self.write_code(self.eob());
            self.prev_header = 0;
        }
        self.write_bits(if eof { 3 } else { 2 }, 3);
    }

    fn write_stored(&mut self, input: &[u8], eof: bool) {
        self.write_stored_header(input.len(), eof);
        self.write_bytes(input);
    }

    fn write_fixed(&mut self, tokens: &mut Tokens, eof: bool, sync: bool) {
        self.write_fixed_header(eof);
        if !sync {
            tokens.add_eob();
        }
        self.write_tokens(tokens.slice(), Table::Fixed);
    }

    /// Go's `writeBlockDynamic`.
    fn write_block_dynamic(&mut self, tokens: &mut Tokens, eof: bool, input: &[u8], sync: bool) {
        let sync = sync || eof;
        if sync {
            tokens.add_eob();
        } else {
            tokens.extra_hist[0] = 1;
        }
        if (self.wrote_huffman || eof) && self.prev_header > 0 {
            self.write_code(self.eob());
            self.prev_header = 0;
            self.wrote_huffman = false;
        }
        if self.prev_header > 0 && !self.can_reuse(tokens) {
            self.write_code(self.eob());
            self.prev_header = 0;
        }
        let (num_literals, num_offsets) = self.index_tokens(tokens);
        let mut extra_bits = 0;
        let (ssize, storable) = BitWriter::stored_size(input);
        if storable || self.prev_header > 0 {
            extra_bits = self.extra_bit_size();
        }
        let mut size;
        if self.prev_header > 0 {
            let mut new_size = self.prev_header + tokens.estimated_bits();
            new_size += i64::from(hlen(self.eob())) + (new_size >> self.log_new_table_penalty);
            let reuse_size = self.own_size() + extra_bits;
            if new_size < reuse_size {
                self.write_code(self.eob());
                size = new_size;
                self.prev_header = 0;
            } else {
                size = reuse_size;
            }
            if tokens.n < MAX_PREDEFINED_TOKENS {
                let pre_size = self.fixed_size(extra_bits) + 7;
                if pre_size < size {
                    if storable && ssize <= size {
                        self.write_stored(input, eof);
                        return;
                    }
                    self.write_fixed(tokens, eof, sync);
                    return;
                }
            }
            if storable && ssize <= size {
                self.write_stored(input, eof);
                return;
            }
        }
        if self.prev_header == 0 {
            self.literal_freq[END_BLOCK_MARKER] = 1;
            self.generate();
            self.generate_codegen(num_literals, num_offsets, false);
            let freq = self.codegen_freq;
            self.codegen_encoding.generate(&freq, 7);
            let num_codegens;
            (size, num_codegens) = self.dynamic_size(extra_bits);
            if tokens.n < MAX_PREDEFINED_TOKENS {
                let pre_size = self.fixed_size(extra_bits);
                if pre_size <= size {
                    if storable && ssize <= pre_size {
                        self.write_stored(input, eof);
                        return;
                    }
                    self.write_fixed(tokens, eof, sync);
                    return;
                }
            }
            if storable && ssize <= size {
                self.write_stored(input, eof);
                return;
            }
            self.write_dynamic_header(num_literals, num_offsets, num_codegens, eof);
            if !sync {
                self.prev_header = self.header_size().0;
            }
            self.wrote_huffman = false;
        }
        if sync {
            self.prev_header = 0;
        }
        self.write_tokens(tokens.slice(), Table::Own);
    }

    fn index_tokens(&mut self, t: &Tokens) -> (usize, usize) {
        self.literal_freq[..256].copy_from_slice(&t.lit_hist);
        self.literal_freq[256..256 + 32].copy_from_slice(&t.extra_hist);
        self.offset_freq = t.off_hist;
        if t.n == 0 {
            return (0, 0);
        }
        let mut num_literals = self.literal_freq.len();
        while num_literals > 0 && self.literal_freq[num_literals - 1] == 0 {
            num_literals -= 1;
        }
        let mut num_offsets = self.offset_freq.len();
        while num_offsets > 0 && self.offset_freq[num_offsets - 1] == 0 {
            num_offsets -= 1;
        }
        if num_offsets == 0 {
            self.offset_freq[0] = 1;
            num_offsets = 1;
        }
        (num_literals, num_offsets)
    }

    fn generate(&mut self) {
        let lit = self.literal_freq;
        let off = self.offset_freq;
        self.literal_encoding.generate(&lit[..LITERAL_COUNT], 15);
        self.offset_encoding.generate(&off[..OFFSET_CODE_COUNT], 15);
    }

    /// Go's `writeTokens`, with the fixed tables or the writer's own.
    fn write_tokens(&mut self, tokens: &[u32], table: Table) {
        let (lit, off) = match table {
            Table::Fixed => (fixed_literal_encoding(), fixed_offset_encoding()),
            Table::Own => (&self.literal_encoding, &self.offset_encoding),
        };
        let (lit, off) = (lit.clone(), off.clone());
        let mut tokens = tokens;
        let mut defer_eob = false;
        if tokens.last() == Some(&(END_BLOCK_MARKER as u32)) {
            tokens = &tokens[..tokens.len() - 1];
            defer_eob = true;
        }
        for &t in tokens {
            if t < 256 {
                self.write_code(lit.code(t as usize));
                continue;
            }
            let length = (t >> LENGTH_SHIFT) as u8;
            let len_code = LENGTH_CODES[usize::from(length)] & 31;
            self.write_code(lit.code(LENGTH_CODES_START + usize::from(len_code)));
            if len_code >= LENGTH_EXTRA_BITS_MIN_CODE {
                let extra = length - LENGTH_BASE[usize::from(len_code)];
                self.write_bits(
                    u64::from(extra),
                    u32::from(LENGTH_EXTRA_BITS[usize::from(len_code)]),
                );
            }
            let offset = t & OFFSET_MASK;
            let off_code = (offset >> 16) & 31;
            self.write_code(off.code(off_code as usize));
            if off_code >= OFFSET_EXTRA_BITS_MIN_CODE {
                let comb = OFFSET_COMBINED[off_code as usize];
                self.write_bits(
                    u64::from(offset.wrapping_sub(comb >> 8) & MATCH_OFFSET_ONLY_MASK),
                    comb & 0xff,
                );
            }
        }
        if defer_eob {
            self.write_code(lit.code(END_BLOCK_MARKER));
        }
    }

    /// Go's `writeBlockHuff`: literals only, with a table of their own.
    fn write_block_huff(&mut self, eof: bool, input: &[u8], sync: bool) {
        const NUM_LITERALS: usize = END_BLOCK_MARKER + 1;
        const NUM_OFFSETS: usize = 1;
        const GUESS_HEADER_SIZE_BITS: i64 = 70 * 8;
        self.literal_freq = [0; LENGTH_CODES_START + 32];
        if !self.wrote_huffman {
            self.offset_freq = [0; 32];
        }
        for &b in input {
            let f = &mut self.literal_freq[usize::from(b)];
            *f = f.wrapping_add(1);
        }
        let (ssize, storable) = BitWriter::stored_size(input);
        if storable && input.len() > 1024 {
            let mut abs = 0.0_f64;
            let avg = input.len() as f64 / 256.0;
            let max = (input.len() * 2) as f64;
            for &v in &self.literal_freq[..256] {
                let diff = f64::from(v) - avg;
                abs += diff * diff;
                if abs >= max {
                    break;
                }
            }
            if abs < max {
                self.write_stored(input, eof);
                return;
            }
        }
        self.literal_freq[END_BLOCK_MARKER] = 1;
        let freq = self.literal_freq;
        self.tmp_lit_encoding.generate(&freq[..NUM_LITERALS], 15);
        let mut est_bits = self.tmp_lit_encoding.can_encode_len(&freq[..NUM_LITERALS]);
        if est_bits < MAX_INT32 {
            est_bits += self.prev_header;
            if self.prev_header == 0 {
                est_bits += GUESS_HEADER_SIZE_BITS;
            }
            est_bits += est_bits >> self.log_new_table_penalty;
        }
        if storable && ssize <= est_bits {
            self.write_stored(input, eof);
            return;
        }
        if self.prev_header > 0 {
            let reuse_size = self.literal_encoding.can_encode_len(&freq[..256]);
            if est_bits < reuse_size {
                self.write_code(self.eob());
                self.prev_header = 0;
            }
        }
        if self.prev_header == 0 {
            std::mem::swap(&mut self.literal_encoding, &mut self.tmp_lit_encoding);
            self.generate_codegen(NUM_LITERALS, NUM_OFFSETS, true);
            let cg = self.codegen_freq;
            self.codegen_encoding.generate(&cg, 7);
            let n = self.codegens();
            self.write_dynamic_header(NUM_LITERALS, NUM_OFFSETS, n, eof);
            self.wrote_huffman = true;
            self.prev_header = self.header_size().0;
        }
        for &b in input {
            self.write_code(self.literal_encoding.code(usize::from(b)));
        }
        if eof || sync {
            self.write_code(self.eob());
            self.prev_header = 0;
            self.wrote_huffman = false;
        }
    }
}

/// Go's `lengthCodes`.
const LENGTH_CODES: [u8; 256] = [
    0, 1, 2, 3, 4, 5, 6, 7, 8, 8, 9, 9, 10, 10, 11, 11, 12, 12, 12, 12, 13, 13, 13, 13, 14, 14, 14,
    14, 15, 15, 15, 15, 16, 16, 16, 16, 16, 16, 16, 16, 17, 17, 17, 17, 17, 17, 17, 17, 18, 18, 18,
    18, 18, 18, 18, 18, 19, 19, 19, 19, 19, 19, 19, 19, 20, 20, 20, 20, 20, 20, 20, 20, 20, 20, 20,
    20, 20, 20, 20, 20, 21, 21, 21, 21, 21, 21, 21, 21, 21, 21, 21, 21, 21, 21, 21, 21, 22, 22, 22,
    22, 22, 22, 22, 22, 22, 22, 22, 22, 22, 22, 22, 22, 23, 23, 23, 23, 23, 23, 23, 23, 23, 23, 23,
    23, 23, 23, 23, 23, 24, 24, 24, 24, 24, 24, 24, 24, 24, 24, 24, 24, 24, 24, 24, 24, 24, 24, 24,
    24, 24, 24, 24, 24, 24, 24, 24, 24, 24, 24, 24, 24, 25, 25, 25, 25, 25, 25, 25, 25, 25, 25, 25,
    25, 25, 25, 25, 25, 25, 25, 25, 25, 25, 25, 25, 25, 25, 25, 25, 25, 25, 25, 25, 25, 26, 26, 26,
    26, 26, 26, 26, 26, 26, 26, 26, 26, 26, 26, 26, 26, 26, 26, 26, 26, 26, 26, 26, 26, 26, 26, 26,
    26, 26, 26, 26, 26, 27, 27, 27, 27, 27, 27, 27, 27, 27, 27, 27, 27, 27, 27, 27, 27, 27, 27, 27,
    27, 27, 27, 27, 27, 27, 27, 27, 27, 27, 27, 27, 28,
];

/// Go's `lengthCodes1`.
const LENGTH_CODES1: [u8; 256] = [
    1, 2, 3, 4, 5, 6, 7, 8, 9, 9, 10, 10, 11, 11, 12, 12, 13, 13, 13, 13, 14, 14, 14, 14, 15, 15,
    15, 15, 16, 16, 16, 16, 17, 17, 17, 17, 17, 17, 17, 17, 18, 18, 18, 18, 18, 18, 18, 18, 19, 19,
    19, 19, 19, 19, 19, 19, 20, 20, 20, 20, 20, 20, 20, 20, 21, 21, 21, 21, 21, 21, 21, 21, 21, 21,
    21, 21, 21, 21, 21, 21, 22, 22, 22, 22, 22, 22, 22, 22, 22, 22, 22, 22, 22, 22, 22, 22, 23, 23,
    23, 23, 23, 23, 23, 23, 23, 23, 23, 23, 23, 23, 23, 23, 24, 24, 24, 24, 24, 24, 24, 24, 24, 24,
    24, 24, 24, 24, 24, 24, 25, 25, 25, 25, 25, 25, 25, 25, 25, 25, 25, 25, 25, 25, 25, 25, 25, 25,
    25, 25, 25, 25, 25, 25, 25, 25, 25, 25, 25, 25, 25, 25, 26, 26, 26, 26, 26, 26, 26, 26, 26, 26,
    26, 26, 26, 26, 26, 26, 26, 26, 26, 26, 26, 26, 26, 26, 26, 26, 26, 26, 26, 26, 26, 26, 27, 27,
    27, 27, 27, 27, 27, 27, 27, 27, 27, 27, 27, 27, 27, 27, 27, 27, 27, 27, 27, 27, 27, 27, 27, 27,
    27, 27, 27, 27, 27, 27, 28, 28, 28, 28, 28, 28, 28, 28, 28, 28, 28, 28, 28, 28, 28, 28, 28, 28,
    28, 28, 28, 28, 28, 28, 28, 28, 28, 28, 28, 28, 28, 29,
];

/// Go's `offsetCodes`.
const OFFSET_CODES: [u32; 256] = [
    0, 1, 2, 3, 4, 4, 5, 5, 6, 6, 6, 6, 7, 7, 7, 7, 8, 8, 8, 8, 8, 8, 8, 8, 9, 9, 9, 9, 9, 9, 9, 9,
    10, 10, 10, 10, 10, 10, 10, 10, 10, 10, 10, 10, 10, 10, 10, 10, 11, 11, 11, 11, 11, 11, 11, 11,
    11, 11, 11, 11, 11, 11, 11, 11, 12, 12, 12, 12, 12, 12, 12, 12, 12, 12, 12, 12, 12, 12, 12, 12,
    12, 12, 12, 12, 12, 12, 12, 12, 12, 12, 12, 12, 12, 12, 12, 12, 13, 13, 13, 13, 13, 13, 13, 13,
    13, 13, 13, 13, 13, 13, 13, 13, 13, 13, 13, 13, 13, 13, 13, 13, 13, 13, 13, 13, 13, 13, 13, 13,
    14, 14, 14, 14, 14, 14, 14, 14, 14, 14, 14, 14, 14, 14, 14, 14, 14, 14, 14, 14, 14, 14, 14, 14,
    14, 14, 14, 14, 14, 14, 14, 14, 14, 14, 14, 14, 14, 14, 14, 14, 14, 14, 14, 14, 14, 14, 14, 14,
    14, 14, 14, 14, 14, 14, 14, 14, 14, 14, 14, 14, 14, 14, 14, 14, 15, 15, 15, 15, 15, 15, 15, 15,
    15, 15, 15, 15, 15, 15, 15, 15, 15, 15, 15, 15, 15, 15, 15, 15, 15, 15, 15, 15, 15, 15, 15, 15,
    15, 15, 15, 15, 15, 15, 15, 15, 15, 15, 15, 15, 15, 15, 15, 15, 15, 15, 15, 15, 15, 15, 15, 15,
    15, 15, 15, 15, 15, 15, 15, 15,
];

/// Go's `offsetCodes14`.
const OFFSET_CODES14: [u32; 256] = [
    14, 15, 16, 17, 18, 18, 19, 19, 20, 20, 20, 20, 21, 21, 21, 21, 22, 22, 22, 22, 22, 22, 22, 22,
    23, 23, 23, 23, 23, 23, 23, 23, 24, 24, 24, 24, 24, 24, 24, 24, 24, 24, 24, 24, 24, 24, 24, 24,
    25, 25, 25, 25, 25, 25, 25, 25, 25, 25, 25, 25, 25, 25, 25, 25, 26, 26, 26, 26, 26, 26, 26, 26,
    26, 26, 26, 26, 26, 26, 26, 26, 26, 26, 26, 26, 26, 26, 26, 26, 26, 26, 26, 26, 26, 26, 26, 26,
    27, 27, 27, 27, 27, 27, 27, 27, 27, 27, 27, 27, 27, 27, 27, 27, 27, 27, 27, 27, 27, 27, 27, 27,
    27, 27, 27, 27, 27, 27, 27, 27, 28, 28, 28, 28, 28, 28, 28, 28, 28, 28, 28, 28, 28, 28, 28, 28,
    28, 28, 28, 28, 28, 28, 28, 28, 28, 28, 28, 28, 28, 28, 28, 28, 28, 28, 28, 28, 28, 28, 28, 28,
    28, 28, 28, 28, 28, 28, 28, 28, 28, 28, 28, 28, 28, 28, 28, 28, 28, 28, 28, 28, 28, 28, 28, 28,
    29, 29, 29, 29, 29, 29, 29, 29, 29, 29, 29, 29, 29, 29, 29, 29, 29, 29, 29, 29, 29, 29, 29, 29,
    29, 29, 29, 29, 29, 29, 29, 29, 29, 29, 29, 29, 29, 29, 29, 29, 29, 29, 29, 29, 29, 29, 29, 29,
    29, 29, 29, 29, 29, 29, 29, 29, 29, 29, 29, 29, 29, 29, 29, 29,
];

/// Go's `lengthExtraBits`.
const LENGTH_EXTRA_BITS: [u8; 32] = [
    0, 0, 0, 0, 0, 0, 0, 0, 1, 1, 1, 1, 2, 2, 2, 2, 3, 3, 3, 3, 4, 4, 4, 4, 5, 5, 5, 5, 0, 0, 0, 0,
];

/// Go's `lengthBase`.
const LENGTH_BASE: [u8; 32] = [
    0, 1, 2, 3, 4, 5, 6, 7, 8, 10, 12, 14, 16, 20, 24, 28, 32, 40, 48, 56, 64, 80, 96, 112, 128,
    160, 192, 224, 255, 0, 0, 0,
];

/// Go's `offsetExtraBits`.
const OFFSET_EXTRA_BITS: [u8; 32] = [
    0, 0, 0, 0, 1, 1, 2, 2, 3, 3, 4, 4, 5, 5, 6, 6, 7, 7, 8, 8, 9, 9, 10, 10, 11, 11, 12, 12, 13,
    13, 14, 14,
];

/// Go's `offsetCombined`.
const OFFSET_COMBINED: [u32; 32] = [
    0x0, 0x0, 0x0, 0x0, 0x401, 0x601, 0x802, 0xc02, 0x1003, 0x1803, 0x2004, 0x3004, 0x4005, 0x6005,
    0x8006, 0xc006, 0x10007, 0x18007, 0x20008, 0x30008, 0x40009, 0x60009, 0x8000a, 0xc000a,
    0x10000b, 0x18000b, 0x20000c, 0x30000c, 0x40000d, 0x60000d, 0x0, 0x0,
];

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::panic)]
mod tests {
    use super::super::example::example;
    use super::super::{all, PHOTOS, PHOTO_TABLE};
    use super::*;
    use crate::gorand::{Pcg, Rand};
    use sha2::{Digest, Sha256};

    fn hex(b: &[u8]) -> String {
        b.iter().map(|x| format!("{x:02x}")).collect()
    }

    /// The inputs testdata/flate.json was made from, as the Go program
    /// that wrote it made them.
    fn inputs() -> Vec<(&'static str, Vec<u8>)> {
        let mut text = Vec::new();
        if cfg!(target_arch = "x86_64") {
            let (_, all) = all();
            for t in all
                .iter()
                .filter(|t| t.data != PHOTOS && t.data != PHOTO_TABLE)
            {
                text.extend_from_slice(&example(t).data);
                if text.len() > 500_000 {
                    break;
                }
            }
        }
        let mut r = Rand::new(Pcg::new(5, 6));
        let mut random = Vec::with_capacity(140_000);
        while random.len() < 140_000 {
            random.extend_from_slice(&r.uint64().to_le_bytes());
        }
        let skew: Vec<u8> = (0..90_000)
            .map(|_| {
                if r.int_n(50) == 0 {
                    b'b' + r.int_n(3) as u8
                } else {
                    b'a'
                }
            })
            .collect();
        let mut out = Vec::new();
        if !text.is_empty() {
            for n in [
                0, 1, 5, 11, 12, 13, 31, 32, 33, 64, 127, 128, 129, 200, 500, 1000, 1024, 1025,
                4096, 10000, 47069, 65534, 65535, 65536, 70000, 131070, 131071, 131072, 200000,
                400000,
            ] {
                out.push(("text", text[..n].to_vec()));
            }
        }
        for n in [100, 1000, 1025, 5000, 70000, 140000] {
            out.push(("random", random[..n].to_vec()));
        }
        for n in [100, 2000, 90000] {
            out.push(("skew", skew[..n].to_vec()));
        }
        out.push(("abc", b"abc".repeat(40_000)));
        out.push(("zeros", vec![0; 100_000]));
        let mut long = b"the same line again and again\n".repeat(3000);
        long.extend_from_slice(&random[..5000]);
        long.extend_from_slice(&[b'x'; 1000]);
        out.push(("long", long));
        out
    }

    /// Byte for byte as Go 1.27's `flate.NewWriter(w, 5)` deflates: short,
    /// long, text, random and skewed input, across block edges.
    #[test]
    fn deflates_as_go_does() {
        let d: serde_json::Value =
            serde_json::from_str(include_str!("../../testdata/flate.json")).unwrap();
        let want = d["vectors"].as_array().unwrap();
        let got = inputs();
        let mut checked = 0;
        for (kind, input) in &got {
            let w = want
                .iter()
                .find(|w| w["kind"] == *kind && w["len"].as_u64() == Some(input.len() as u64))
                .unwrap();
            let out = compress(input);
            // In pieces it comes out the same.
            let mut pieces = Deflate::new();
            let mut taken = Vec::new();
            for piece in input.chunks(700) {
                pieces.write(piece);
                taken.append(&mut pieces.take());
            }
            taken.append(&mut pieces.finish());
            assert!(out == taken, "{kind} {} in pieces", input.len());
            if let Some(h) = w["hex"].as_str() {
                assert_eq!(hex(&out), h, "{kind} {}", input.len());
            }
            assert_eq!(
                out.len() as u64,
                w["out"].as_u64().unwrap(),
                "{kind} {}",
                input.len()
            );
            assert_eq!(
                hex(&Sha256::digest(&out)),
                w["sha256"].as_str().unwrap(),
                "{kind} {}",
                input.len()
            );
            checked += 1;
        }
        let all = if cfg!(target_arch = "x86_64") { 42 } else { 12 };
        assert_eq!((checked, want.len()), (all, 42));
    }
}
