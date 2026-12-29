// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! Go's image/jpeg encoder (writer.go and dct.go) for an RGBA picture, so
//! the made-up example photos come out byte for byte as the Go server
//! writes them: baseline, 4:2:0, the spec's Huffman tables, Go's
//! integer forward DCT and its rounding.

/// An RGBA picture, four bytes a pixel, row by row (Go's `image.RGBA`
/// from the origin).
pub struct Rgba {
    pub width: usize,
    pub height: usize,
    pub pix: Vec<u8>,
}

impl Rgba {
    pub fn new(width: usize, height: usize) -> Rgba {
        Rgba {
            width,
            height,
            pix: vec![0; width * height * 4],
        }
    }

    pub fn set(&mut self, x: usize, y: usize, c: [u8; 4]) {
        let i = (y * self.width + x) * 4;
        if let Some(p) = self.pix.get_mut(i..i + 4) {
            p.copy_from_slice(&c);
        }
    }

    fn at(&self, x: usize, y: usize) -> [u8; 3] {
        let i = (y * self.width + x) * 4;
        match self.pix.get(i..i + 3) {
            Some(p) => [p[0], p[1], p[2]],
            None => [0; 3],
        }
    }
}

type Block = [i32; 64];

/// The unscaled quantization tables, in zig-zag order (section K.1).
const UNSCALED_QUANT: [[u8; 64]; 2] = [
    [
        16, 11, 12, 14, 12, 10, 16, 14, 13, 14, 18, 17, 16, 19, 24, 40, 26, 24, 22, 22, 24, 49, 35,
        37, 29, 40, 58, 51, 61, 60, 57, 51, 56, 55, 64, 72, 92, 78, 64, 68, 87, 69, 55, 56, 80,
        109, 81, 87, 95, 98, 103, 104, 103, 62, 77, 113, 121, 112, 100, 120, 92, 101, 103, 99,
    ],
    [
        17, 18, 18, 24, 21, 24, 47, 26, 26, 47, 99, 66, 56, 66, 99, 99, 99, 99, 99, 99, 99, 99, 99,
        99, 99, 99, 99, 99, 99, 99, 99, 99, 99, 99, 99, 99, 99, 99, 99, 99, 99, 99, 99, 99, 99, 99,
        99, 99, 99, 99, 99, 99, 99, 99, 99, 99, 99, 99, 99, 99, 99, 99, 99, 99,
    ],
];

/// A Huffman table: how many codes of each length, then the values.
struct Spec {
    count: [u8; 16],
    value: &'static [u8],
}

/// The spec's Huffman tables (section K.3): luminance DC and AC, then
/// chrominance DC and AC.
const SPECS: [Spec; 4] = [
    Spec {
        count: [0, 1, 5, 1, 1, 1, 1, 1, 1, 0, 0, 0, 0, 0, 0, 0],
        value: &[0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11],
    },
    Spec {
        count: [0, 2, 1, 3, 3, 2, 4, 3, 5, 5, 4, 4, 0, 0, 1, 125],
        value: &[
            0x01, 0x02, 0x03, 0x00, 0x04, 0x11, 0x05, 0x12, 0x21, 0x31, 0x41, 0x06, 0x13, 0x51,
            0x61, 0x07, 0x22, 0x71, 0x14, 0x32, 0x81, 0x91, 0xa1, 0x08, 0x23, 0x42, 0xb1, 0xc1,
            0x15, 0x52, 0xd1, 0xf0, 0x24, 0x33, 0x62, 0x72, 0x82, 0x09, 0x0a, 0x16, 0x17, 0x18,
            0x19, 0x1a, 0x25, 0x26, 0x27, 0x28, 0x29, 0x2a, 0x34, 0x35, 0x36, 0x37, 0x38, 0x39,
            0x3a, 0x43, 0x44, 0x45, 0x46, 0x47, 0x48, 0x49, 0x4a, 0x53, 0x54, 0x55, 0x56, 0x57,
            0x58, 0x59, 0x5a, 0x63, 0x64, 0x65, 0x66, 0x67, 0x68, 0x69, 0x6a, 0x73, 0x74, 0x75,
            0x76, 0x77, 0x78, 0x79, 0x7a, 0x83, 0x84, 0x85, 0x86, 0x87, 0x88, 0x89, 0x8a, 0x92,
            0x93, 0x94, 0x95, 0x96, 0x97, 0x98, 0x99, 0x9a, 0xa2, 0xa3, 0xa4, 0xa5, 0xa6, 0xa7,
            0xa8, 0xa9, 0xaa, 0xb2, 0xb3, 0xb4, 0xb5, 0xb6, 0xb7, 0xb8, 0xb9, 0xba, 0xc2, 0xc3,
            0xc4, 0xc5, 0xc6, 0xc7, 0xc8, 0xc9, 0xca, 0xd2, 0xd3, 0xd4, 0xd5, 0xd6, 0xd7, 0xd8,
            0xd9, 0xda, 0xe1, 0xe2, 0xe3, 0xe4, 0xe5, 0xe6, 0xe7, 0xe8, 0xe9, 0xea, 0xf1, 0xf2,
            0xf3, 0xf4, 0xf5, 0xf6, 0xf7, 0xf8, 0xf9, 0xfa,
        ],
    },
    Spec {
        count: [0, 3, 1, 1, 1, 1, 1, 1, 1, 1, 1, 0, 0, 0, 0, 0],
        value: &[0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11],
    },
    Spec {
        count: [0, 2, 1, 2, 4, 4, 3, 4, 7, 5, 4, 4, 0, 1, 2, 119],
        value: &[
            0x00, 0x01, 0x02, 0x03, 0x11, 0x04, 0x05, 0x21, 0x31, 0x06, 0x12, 0x41, 0x51, 0x07,
            0x61, 0x71, 0x13, 0x22, 0x32, 0x81, 0x08, 0x14, 0x42, 0x91, 0xa1, 0xb1, 0xc1, 0x09,
            0x23, 0x33, 0x52, 0xf0, 0x15, 0x62, 0x72, 0xd1, 0x0a, 0x16, 0x24, 0x34, 0xe1, 0x25,
            0xf1, 0x17, 0x18, 0x19, 0x1a, 0x26, 0x27, 0x28, 0x29, 0x2a, 0x35, 0x36, 0x37, 0x38,
            0x39, 0x3a, 0x43, 0x44, 0x45, 0x46, 0x47, 0x48, 0x49, 0x4a, 0x53, 0x54, 0x55, 0x56,
            0x57, 0x58, 0x59, 0x5a, 0x63, 0x64, 0x65, 0x66, 0x67, 0x68, 0x69, 0x6a, 0x73, 0x74,
            0x75, 0x76, 0x77, 0x78, 0x79, 0x7a, 0x82, 0x83, 0x84, 0x85, 0x86, 0x87, 0x88, 0x89,
            0x8a, 0x92, 0x93, 0x94, 0x95, 0x96, 0x97, 0x98, 0x99, 0x9a, 0xa2, 0xa3, 0xa4, 0xa5,
            0xa6, 0xa7, 0xa8, 0xa9, 0xaa, 0xb2, 0xb3, 0xb4, 0xb5, 0xb6, 0xb7, 0xb8, 0xb9, 0xba,
            0xc2, 0xc3, 0xc4, 0xc5, 0xc6, 0xc7, 0xc8, 0xc9, 0xca, 0xd2, 0xd3, 0xd4, 0xd5, 0xd6,
            0xd7, 0xd8, 0xd9, 0xda, 0xe2, 0xe3, 0xe4, 0xe5, 0xe6, 0xe7, 0xe8, 0xe9, 0xea, 0xf2,
            0xf3, 0xf4, 0xf5, 0xf6, 0xf7, 0xf8, 0xf9, 0xfa,
        ],
    },
];

/// Natural order of the zig-zag positions.
const UNZIG: [usize; 64] = [
    0, 1, 8, 16, 9, 2, 3, 10, 17, 24, 32, 25, 18, 11, 4, 5, 12, 19, 26, 33, 40, 48, 41, 34, 27, 20,
    13, 6, 7, 14, 21, 28, 35, 42, 49, 56, 57, 50, 43, 36, 29, 22, 15, 23, 30, 37, 44, 51, 58, 59,
    52, 45, 38, 31, 39, 46, 53, 60, 61, 54, 47, 55, 62, 63,
];

/// The SOS marker for three components.
const SOS_YCBCR: [u8; 14] = [
    0xff, 0xda, 0x00, 0x0c, 0x03, 0x01, 0x00, 0x02, 0x11, 0x03, 0x11, 0x00, 0x3f, 0x00,
];

/// Each table's codes by value: the code's length in the top 8 bits, the
/// code in the low 24.
fn lut(s: &Spec) -> Vec<u32> {
    let max = s.value.iter().copied().max().unwrap_or(0);
    let mut h = vec![0; usize::from(max) + 1];
    let (mut code, mut k) = (0_u32, 0);
    for (i, &n) in s.count.iter().enumerate() {
        let bits = ((i as u32) + 1) << 24;
        for _ in 0..n {
            if let Some(&v) = s.value.get(k) {
                h[usize::from(v)] = bits | code;
            }
            code += 1;
            k += 1;
        }
        code <<= 1;
    }
    h
}

struct Encoder {
    out: Vec<u8>,
    bits: u32,
    n_bits: u32,
    quant: [[u8; 64]; 2],
    luts: [Vec<u32>; 4],
}

impl Encoder {
    /// The low n bits of `bits` onto the stream, a 0 after each 0xff.
    fn emit(&mut self, bits: u32, n: u32) {
        let mut n = n + self.n_bits;
        let mut bits = bits.checked_shl(32 - n).unwrap_or(0) | self.bits;
        while n >= 8 {
            let b = (bits >> 24) as u8;
            self.out.push(b);
            if b == 0xff {
                self.out.push(0);
            }
            bits <<= 8;
            n -= 8;
        }
        self.bits = bits;
        self.n_bits = n;
    }

    fn emit_huff(&mut self, h: usize, value: i32) {
        let x = self.luts[h]
            .get(usize::try_from(value).unwrap_or(0))
            .copied()
            .unwrap_or(0);
        self.emit(x & ((1 << 24) - 1), x >> 24);
    }

    /// A run of zeros and then `value`, with table h.
    fn emit_huff_rle(&mut self, h: usize, run: i32, value: i32) {
        let (a, b) = if value < 0 {
            (-value, value - 1)
        } else {
            (value, value)
        };
        let n = 32 - (a as u32).leading_zeros();
        self.emit_huff(h, (run << 4) | n as i32);
        if n > 0 {
            self.emit((b as u32) & ((1 << n) - 1), n);
        }
    }

    fn marker(&mut self, marker: u8, len: usize) {
        self.out
            .extend_from_slice(&[0xff, marker, (len >> 8) as u8, (len & 0xff) as u8]);
    }

    /// One block, quantized with table q; its DC value, for the next.
    fn write_block(&mut self, b: &mut Block, q: usize, prev_dc: i32) -> i32 {
        fdct(b);
        let dc = div(b[0], 8 * i32::from(self.quant[q][0]));
        self.emit_huff_rle(2 * q, 0, dc - prev_dc);
        let h = 2 * q + 1;
        let mut run = 0;
        for zig in 1..64 {
            let ac = div(b[UNZIG[zig]], 8 * i32::from(self.quant[q][zig]));
            if ac == 0 {
                run += 1;
            } else {
                while run > 15 {
                    self.emit_huff(h, 0xf0);
                    run -= 16;
                }
                self.emit_huff_rle(h, run, ac);
                run = 0;
            }
        }
        if run > 0 {
            self.emit_huff(h, 0x00);
        }
        dc
    }
}

/// a/b rounded to the nearest whole number.
fn div(a: i32, b: i32) -> i32 {
    if a >= 0 {
        (a + (b >> 1)) / b
    } else {
        -((-a + (b >> 1)) / b)
    }
}

/// Go's `color.RGBToYCbCr`.
fn rgb_to_ycbcr(r: u8, g: u8, b: u8) -> (i32, i32, i32) {
    let (r, g, b) = (i32::from(r), i32::from(g), i32::from(b));
    let yy = (19595 * r + 38470 * g + 7471 * b + (1 << 15)) >> 16;
    let clamp = |v: i32| {
        if (v as u32) & 0xff00_0000 == 0 {
            v >> 16
        } else {
            !(v >> 31)
        }
    };
    let cb = clamp(-11056 * r - 21712 * g + 32768 * b + (257 << 15));
    let cr = clamp(32768 * r - 27440 * g - 5328 * b + (257 << 15));
    (yy & 0xff, cb & 0xff, cr & 0xff)
}

/// The 8x8 region from (px, py) as Y, Cb and Cr, the edge repeated past
/// the picture (Go's `rgbaToYCbCr`).
fn to_ycbcr(m: &Rgba, px: usize, py: usize, y: &mut Block, cb: &mut Block, cr: &mut Block) {
    let xmax = m.width.saturating_sub(1);
    let ymax = m.height.saturating_sub(1);
    for j in 0..8 {
        let sy = (py + j).min(ymax);
        for i in 0..8 {
            let sx = (px + i).min(xmax);
            let [r, g, b] = m.at(sx, sy);
            let (yy, u, v) = rgb_to_ycbcr(r, g, b);
            y[8 * j + i] = yy;
            cb[8 * j + i] = u;
            cr[8 * j + i] = v;
        }
    }
}

/// The 16x16 region of four blocks down to one 8x8 block.
fn scale(dst: &mut Block, src: &[Block; 4]) {
    for (i, s) in src.iter().enumerate() {
        let off = ((i & 2) << 4) | ((i & 1) << 2);
        for y in 0..4 {
            for x in 0..4 {
                let j = 16 * y + 2 * x;
                let sum = s[j] + s[j + 1] + s[j + 8] + s[j + 9];
                dst[8 * y + x + off] = (sum + 2) >> 2;
            }
        }
    }
}

/// Go's `jpeg.Encode` of an RGBA picture with the given quality.
pub fn encode(m: &Rgba, quality: i32) -> Vec<u8> {
    let quality = quality.clamp(1, 100);
    let scale_by = if quality < 50 {
        5000 / quality
    } else {
        200 - quality * 2
    };
    let mut quant = [[0_u8; 64]; 2];
    for (q, u) in quant.iter_mut().zip(&UNSCALED_QUANT) {
        for (x, &v) in q.iter_mut().zip(u) {
            *x = ((i32::from(v) * scale_by + 50) / 100).clamp(1, 255) as u8;
        }
    }
    let mut e = Encoder {
        out: Vec::with_capacity(4096),
        bits: 0,
        n_bits: 0,
        quant,
        luts: [
            lut(&SPECS[0]),
            lut(&SPECS[1]),
            lut(&SPECS[2]),
            lut(&SPECS[3]),
        ],
    };
    e.out.extend_from_slice(&[0xff, 0xd8]);
    // Quantization tables.
    e.marker(0xdb, 2 + 2 * 65);
    for i in 0..2 {
        e.out.push(i as u8);
        let q = e.quant[i];
        e.out.extend_from_slice(&q);
    }
    // The frame: 8-bit, three components, 4:2:0.
    e.marker(0xc0, 8 + 3 * 3);
    let (w, h) = (m.width, m.height);
    e.out.extend_from_slice(&[
        8,
        (h >> 8) as u8,
        (h & 0xff) as u8,
        (w >> 8) as u8,
        (w & 0xff) as u8,
        3,
        1,
        0x22,
        0x00,
        2,
        0x11,
        0x01,
        3,
        0x11,
        0x01,
    ]);
    // Huffman tables.
    let len = 2 + SPECS.iter().map(|s| 17 + s.value.len()).sum::<usize>();
    e.marker(0xc4, len);
    for (i, s) in SPECS.iter().enumerate() {
        e.out.push([0x00, 0x10, 0x01, 0x11][i]);
        e.out.extend_from_slice(&s.count);
        e.out.extend_from_slice(s.value);
    }
    // The scan.
    e.out.extend_from_slice(&SOS_YCBCR);
    let mut b: Block = [0; 64];
    let mut cb: [Block; 4] = [[0; 64]; 4];
    let mut cr: [Block; 4] = [[0; 64]; 4];
    let (mut dc_y, mut dc_cb, mut dc_cr) = (0, 0, 0);
    for y in (0..h).step_by(16) {
        for x in (0..w).step_by(16) {
            for i in 0..4 {
                let px = x + (i & 1) * 8;
                let py = y + (i & 2) * 4;
                to_ycbcr(m, px, py, &mut b, &mut cb[i], &mut cr[i]);
                dc_y = e.write_block(&mut b, 0, dc_y);
            }
            scale(&mut b, &cb);
            dc_cb = e.write_block(&mut b, 1, dc_cb);
            scale(&mut b, &cr);
            dc_cr = e.write_block(&mut b, 1, dc_cr);
        }
    }
    // Pad the last byte with ones.
    e.emit(0x7f, 7);
    e.out.extend_from_slice(&[0xff, 0xd9]);
    e.out
}

// The DCT's fixed-point constants: 60-bit, rounded to b bits.
const COS1: u64 = 1_130_768_441_178_740_757;
const SIN1: u64 = 224_923_827_593_068_887;
const COS3: u64 = 958_619_196_450_722_178;
const SIN3: u64 = 640_528_868_967_736_374;
const SQRT2: u64 = 1_630_477_228_166_597_777;
const SQRT2_COS6: u64 = 623_956_622_067_911_264;
const SQRT2_SIN6: u64 = 1_506_364_539_328_854_985;

const fn c(x: u64, bits: u32) -> i32 {
    ((x + (1 << (59 - bits))) >> (60 - bits)) as i32
}

fn dct_box(x0: i32, x1: i32, kcos: i32, ksin: i32) -> (i32, i32) {
    let ksum = kcos * (x0 + x1);
    (ksum + (ksin - kcos) * x1, ksum - (kcos + ksin) * x0)
}

/// Go's forward DCT: the columns, then the rows.
fn fdct(b: &mut Block) {
    for i in 0..8 {
        let (mut x0, mut x1, mut x2, mut x3) = (b[i], b[8 + i], b[16 + i], b[24 + i]);
        let (mut x4, mut x5, mut x6, mut x7) = (b[32 + i], b[40 + i], b[48 + i], b[56 + i]);
        (x0, x7) = (x0 + x7, x0 - x7);
        (x1, x6) = (x1 + x6, x1 - x6);
        (x2, x5) = (x2 + x5, x2 - x5);
        (x3, x4) = (x3 + x4, x3 - x4);
        (x4, x7) = dct_box(x4, x7, c(COS3, 18), c(SIN3, 18));
        (x5, x6) = dct_box(x5, x6, c(COS1, 18), c(SIN1, 18));
        (x0, x3) = (x0 + x3, x0 - x3);
        (x1, x2) = (x1 + x2, x1 - x2);
        (x2, x3) = dct_box(x2, x3, c(SQRT2_COS6, 18), c(SQRT2_SIN6, 18));
        (x0, x1) = (x0 + x1, x0 - x1);
        b[i] = (x0 - 128 * 8) << 18;
        b[32 + i] = x1 << 18;
        b[16 + i] = x2;
        b[48 + i] = x3;
        (x4, x6) = (x4 + x6, x4 - x6);
        (x7, x5) = (x7 + x5, x7 - x5);
        x5 = (x5 >> 12) * c(SQRT2, 12);
        x6 = (x6 >> 12) * c(SQRT2, 12);
        (x7, x4) = (x7 + x4, x7 - x4);
        b[8 + i] = x7;
        b[24 + i] = x5;
        b[40 + i] = x6;
        b[56 + i] = x4;
    }
    for row in b.as_chunks_mut::<8>().0 {
        let (mut x0, mut x1, mut x2, mut x3) = (row[0], row[1], row[2], row[3]);
        let (mut x4, mut x5, mut x6, mut x7) = (row[4], row[5], row[6], row[7]);
        (x0, x7) = (x0 + x7, x0 - x7);
        (x1, x6) = (x1 + x6, x1 - x6);
        (x2, x5) = (x2 + x5, x2 - x5);
        (x3, x4) = (x3 + x4, x3 - x4);
        (x4, x7) = dct_box(x4 >> 14, x7 >> 14, c(COS3, 14), c(SIN3, 14));
        (x5, x6) = dct_box(x5 >> 14, x6 >> 14, c(COS1, 14), c(SIN1, 14));
        (x0, x3) = (x0 + x3, x0 - x3);
        (x1, x2) = (x1 + x2, x1 - x2);
        (x2, x3) = dct_box(x2 >> 14, x3 >> 14, c(SQRT2_COS6, 14), c(SQRT2_SIN6, 14));
        (x0, x1) = (x0 + x1, x0 - x1);
        (x4, x6) = (x4 + x6, x4 - x6);
        (x7, x5) = (x7 + x5, x7 - x5);
        x5 = (x5 >> 14) * c(SQRT2, 14);
        x6 = (x6 >> 14) * c(SQRT2, 14);
        (x7, x4) = (x7 + x4, x7 - x4);
        let cut = |v: i32| (v + (1 << 17)) >> 18;
        row.copy_from_slice(&[
            cut(x0),
            cut(x7),
            cut(x2),
            cut(x5),
            cut(x1),
            cut(x6),
            cut(x3),
            cut(x4),
        ]);
    }
}
