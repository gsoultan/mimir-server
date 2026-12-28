// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! Go's math/rand/v2 with its PCG source: the same seed gives the same
//! numbers, so the made-up examples come out as the Go server makes them.
//! The ziggurat tables are Go's own (math/rand/v2/normal.go), and its
//! logarithm is Go's (`gomath::log`).

use super::gomath::log;

/// Go's `rand.PCG`: a 128-bit PCG with the DXSM output.
#[derive(Clone, Debug)]
pub struct Pcg {
    hi: u64,
    lo: u64,
}

impl Pcg {
    /// Go's `rand.NewPCG`.
    pub fn new(seed1: u64, seed2: u64) -> Pcg {
        Pcg {
            hi: seed1,
            lo: seed2,
        }
    }

    fn next(&mut self) -> (u64, u64) {
        const MUL: u128 = (2549297995355413924_u128 << 64) | 4865540595714422341;
        const INC: u128 = (6364136223846793005_u128 << 64) | 1442695040888963407;
        let state = ((u128::from(self.hi) << 64) | u128::from(self.lo))
            .wrapping_mul(MUL)
            .wrapping_add(INC);
        self.hi = (state >> 64) as u64;
        self.lo = state as u64;
        (self.hi, self.lo)
    }

    /// Go's `PCG.Uint64`.
    pub fn uint64(&mut self) -> u64 {
        const CHEAP_MUL: u64 = 0xda942042e4dd58b5;
        let (mut hi, lo) = self.next();
        hi ^= hi >> 32;
        hi = hi.wrapping_mul(CHEAP_MUL);
        hi ^= hi >> 48;
        hi.wrapping_mul(lo | 1)
    }
}

/// Go's `rand.Rand` over a [`Pcg`].
#[derive(Clone, Debug)]
pub struct Rand {
    src: Pcg,
}

impl Rand {
    pub fn new(src: Pcg) -> Rand {
        Rand { src }
    }

    pub fn uint64(&mut self) -> u64 {
        self.src.uint64()
    }

    /// Go's `uint64n` (on a 64-bit machine): Lemire's multiply, unbiased.
    fn uint64n(&mut self, n: u64) -> u64 {
        if n & n.wrapping_sub(1) == 0 {
            return self.uint64() & n.wrapping_sub(1);
        }
        let mul = |x: u64| {
            let p = u128::from(x) * u128::from(n);
            ((p >> 64) as u64, p as u64)
        };
        let (mut hi, mut lo) = mul(self.uint64());
        if lo < n {
            let thresh = n.wrapping_neg() % n;
            while lo < thresh {
                (hi, lo) = mul(self.uint64());
            }
        }
        hi
    }

    /// Go's `IntN`; `n` is at least 1 (Go panics on less, here it is 0).
    pub fn int_n(&mut self, n: usize) -> usize {
        if n == 0 {
            return 0;
        }
        usize::try_from(self.uint64n(n as u64)).unwrap_or(0)
    }

    /// Go's `Float64`: [0, 1) in steps of 2^-53.
    pub fn float64(&mut self) -> f64 {
        ((self.uint64() << 11) >> 11) as f64 / (1_u64 << 53) as f64
    }

    /// Go's `Shuffle`: Fisher-Yates from the end.
    pub fn shuffle<T>(&mut self, xs: &mut [T]) {
        let mut i = xs.len();
        while i > 1 {
            i -= 1;
            let j = self.int_n(i + 1);
            xs.swap(i, j);
        }
    }

    /// Go's `NormFloat64`: the ziggurat method, Go's tables.
    pub fn norm_float64(&mut self) -> f64 {
        const RN: f64 = 3.442619855899;
        loop {
            let u = self.uint64();
            let j = u as i32; // possibly negative
            let i = ((u >> 32) & 0x7f) as usize;
            let (Some(&w), Some(&k), Some(&f)) = (WN.get(i), KN.get(i), FN.get(i)) else {
                continue;
            };
            let x = f64::from(j) * f64::from(w);
            if j.unsigned_abs() < k {
                return x;
            }
            if i == 0 {
                let mut x;
                loop {
                    x = -log(self.float64()) * (1.0 / RN);
                    let y = -log(self.float64());
                    if y + y >= x * x {
                        break;
                    }
                }
                return if j > 0 { RN + x } else { -RN - x };
            }
            let before = FN.get(i - 1).copied().unwrap_or(f);
            if f + (self.float64() as f32) * (before - f) < ((-0.5 * x * x).exp() as f32) {
                return x;
            }
        }
    }
}

const KN: [u32; 128] = [
    0x76ad2212_u32,
    0,
    0x600f1b53_u32,
    0x6ce447a6_u32,
    0x725b46a2_u32,
    0x7560051d_u32,
    0x774921eb_u32,
    0x789a25bd_u32,
    0x799045c3_u32,
    0x7a4bce5d_u32,
    0x7adf629f_u32,
    0x7b5682a6_u32,
    0x7bb8a8c6_u32,
    0x7c0ae722_u32,
    0x7c50cce7_u32,
    0x7c8cec5b_u32,
    0x7cc12cd6_u32,
    0x7ceefed2_u32,
    0x7d177e0b_u32,
    0x7d3b8883_u32,
    0x7d5bce6c_u32,
    0x7d78dd64_u32,
    0x7d932886_u32,
    0x7dab0e57_u32,
    0x7dc0dd30_u32,
    0x7dd4d688_u32,
    0x7de73185_u32,
    0x7df81cea_u32,
    0x7e07c0a3_u32,
    0x7e163efa_u32,
    0x7e23b587_u32,
    0x7e303dfd_u32,
    0x7e3beec2_u32,
    0x7e46db77_u32,
    0x7e51155d_u32,
    0x7e5aabb3_u32,
    0x7e63abf7_u32,
    0x7e6c222c_u32,
    0x7e741906_u32,
    0x7e7b9a18_u32,
    0x7e82adfa_u32,
    0x7e895c63_u32,
    0x7e8fac4b_u32,
    0x7e95a3fb_u32,
    0x7e9b4924_u32,
    0x7ea0a0ef_u32,
    0x7ea5b00d_u32,
    0x7eaa7ac3_u32,
    0x7eaf04f3_u32,
    0x7eb3522a_u32,
    0x7eb765a5_u32,
    0x7ebb4259_u32,
    0x7ebeeafd_u32,
    0x7ec2620a_u32,
    0x7ec5a9c4_u32,
    0x7ec8c441_u32,
    0x7ecbb365_u32,
    0x7ece78ed_u32,
    0x7ed11671_u32,
    0x7ed38d62_u32,
    0x7ed5df12_u32,
    0x7ed80cb4_u32,
    0x7eda175c_u32,
    0x7edc0005_u32,
    0x7eddc78e_u32,
    0x7edf6ebf_u32,
    0x7ee0f647_u32,
    0x7ee25ebe_u32,
    0x7ee3a8a9_u32,
    0x7ee4d473_u32,
    0x7ee5e276_u32,
    0x7ee6d2f5_u32,
    0x7ee7a620_u32,
    0x7ee85c10_u32,
    0x7ee8f4cd_u32,
    0x7ee97047_u32,
    0x7ee9ce59_u32,
    0x7eea0eca_u32,
    0x7eea3147_u32,
    0x7eea3568_u32,
    0x7eea1aab_u32,
    0x7ee9e071_u32,
    0x7ee98602_u32,
    0x7ee90a88_u32,
    0x7ee86d08_u32,
    0x7ee7ac6a_u32,
    0x7ee6c769_u32,
    0x7ee5bc9c_u32,
    0x7ee48a67_u32,
    0x7ee32efc_u32,
    0x7ee1a857_u32,
    0x7edff42f_u32,
    0x7ede0ffa_u32,
    0x7edbf8d9_u32,
    0x7ed9ab94_u32,
    0x7ed7248d_u32,
    0x7ed45fae_u32,
    0x7ed1585c_u32,
    0x7ece095f_u32,
    0x7eca6ccb_u32,
    0x7ec67be2_u32,
    0x7ec22eee_u32,
    0x7ebd7d1a_u32,
    0x7eb85c35_u32,
    0x7eb2c075_u32,
    0x7eac9c20_u32,
    0x7ea5df27_u32,
    0x7e9e769f_u32,
    0x7e964c16_u32,
    0x7e8d44ba_u32,
    0x7e834033_u32,
    0x7e781728_u32,
    0x7e6b9933_u32,
    0x7e5d8a1a_u32,
    0x7e4d9ded_u32,
    0x7e3b737a_u32,
    0x7e268c2f_u32,
    0x7e0e3ff5_u32,
    0x7df1aa5d_u32,
    0x7dcf8c72_u32,
    0x7da61a1e_u32,
    0x7d72a0fb_u32,
    0x7d30e097_u32,
    0x7cd9b4ab_u32,
    0x7c600f1a_u32,
    0x7ba90bdc_u32,
    0x7a722176_u32,
    0x77d664e5_u32,
];

const WN: [f32; 128] = [
    1.7290405e-09_f32,
    1.2680929e-10_f32,
    1.6897518e-10_f32,
    1.9862688e-10_f32,
    2.2232431e-10_f32,
    2.4244937e-10_f32,
    2.601613e-10_f32,
    2.7611988e-10_f32,
    2.9073963e-10_f32,
    3.042997e-10_f32,
    3.1699796e-10_f32,
    3.289802e-10_f32,
    3.4035738e-10_f32,
    3.5121603e-10_f32,
    3.616251e-10_f32,
    3.7164058e-10_f32,
    3.8130857e-10_f32,
    3.9066758e-10_f32,
    3.9975012e-10_f32,
    4.08584e-10_f32,
    4.1719309e-10_f32,
    4.2559822e-10_f32,
    4.338176e-10_f32,
    4.418672e-10_f32,
    4.497613e-10_f32,
    4.5751258e-10_f32,
    4.651324e-10_f32,
    4.7263105e-10_f32,
    4.8001775e-10_f32,
    4.87301e-10_f32,
    4.944885e-10_f32,
    5.015873e-10_f32,
    5.0860405e-10_f32,
    5.155446e-10_f32,
    5.2241467e-10_f32,
    5.2921934e-10_f32,
    5.359635e-10_f32,
    5.426517e-10_f32,
    5.4928817e-10_f32,
    5.5587696e-10_f32,
    5.624219e-10_f32,
    5.6892646e-10_f32,
    5.753941e-10_f32,
    5.818282e-10_f32,
    5.882317e-10_f32,
    5.946077e-10_f32,
    6.00959e-10_f32,
    6.072884e-10_f32,
    6.135985e-10_f32,
    6.19892e-10_f32,
    6.2617134e-10_f32,
    6.3243905e-10_f32,
    6.386974e-10_f32,
    6.449488e-10_f32,
    6.511956e-10_f32,
    6.5744005e-10_f32,
    6.6368433e-10_f32,
    6.699307e-10_f32,
    6.7618144e-10_f32,
    6.824387e-10_f32,
    6.8870465e-10_f32,
    6.949815e-10_f32,
    7.012715e-10_f32,
    7.075768e-10_f32,
    7.1389966e-10_f32,
    7.202424e-10_f32,
    7.266073e-10_f32,
    7.329966e-10_f32,
    7.394128e-10_f32,
    7.4585826e-10_f32,
    7.5233547e-10_f32,
    7.58847e-10_f32,
    7.653954e-10_f32,
    7.719835e-10_f32,
    7.7861395e-10_f32,
    7.852897e-10_f32,
    7.920138e-10_f32,
    7.987892e-10_f32,
    8.0561924e-10_f32,
    8.125073e-10_f32,
    8.194569e-10_f32,
    8.2647167e-10_f32,
    8.3355556e-10_f32,
    8.407127e-10_f32,
    8.479473e-10_f32,
    8.55264e-10_f32,
    8.6266755e-10_f32,
    8.7016316e-10_f32,
    8.777562e-10_f32,
    8.8545243e-10_f32,
    8.932582e-10_f32,
    9.0117996e-10_f32,
    9.09225e-10_f32,
    9.174008e-10_f32,
    9.2571584e-10_f32,
    9.341788e-10_f32,
    9.427997e-10_f32,
    9.515889e-10_f32,
    9.605579e-10_f32,
    9.697193e-10_f32,
    9.790869e-10_f32,
    9.88676e-10_f32,
    9.985036e-10_f32,
    1.0085882e-09_f32,
    1.0189509e-09_f32,
    1.0296151e-09_f32,
    1.0406069e-09_f32,
    1.0519566e-09_f32,
    1.063698e-09_f32,
    1.0758702e-09_f32,
    1.0885183e-09_f32,
    1.1016947e-09_f32,
    1.1154611e-09_f32,
    1.1298902e-09_f32,
    1.1450696e-09_f32,
    1.1611052e-09_f32,
    1.1781276e-09_f32,
    1.1962995e-09_f32,
    1.2158287e-09_f32,
    1.2369856e-09_f32,
    1.2601323e-09_f32,
    1.2857697e-09_f32,
    1.3146202e-09_f32,
    1.347784e-09_f32,
    1.3870636e-09_f32,
    1.4357403e-09_f32,
    1.5008659e-09_f32,
    1.6030948e-09_f32,
];

const FN: [f32; 128] = [
    1.0_f32,
    0.9635997_f32,
    0.9362827_f32,
    0.9130436_f32,
    0.89228165_f32,
    0.87324303_f32,
    0.8555006_f32,
    0.8387836_f32,
    0.8229072_f32,
    0.8077383_f32,
    0.793177_f32,
    0.7791461_f32,
    0.7655842_f32,
    0.7524416_f32,
    0.73967725_f32,
    0.7272569_f32,
    0.7151515_f32,
    0.7033361_f32,
    0.69178915_f32,
    0.68049186_f32,
    0.6694277_f32,
    0.658582_f32,
    0.6479418_f32,
    0.63749546_f32,
    0.6272325_f32,
    0.6171434_f32,
    0.6072195_f32,
    0.5974532_f32,
    0.58783704_f32,
    0.5783647_f32,
    0.56903_f32,
    0.5598274_f32,
    0.5507518_f32,
    0.54179835_f32,
    0.5329627_f32,
    0.52424055_f32,
    0.5156282_f32,
    0.50712204_f32,
    0.49871865_f32,
    0.49041483_f32,
    0.48220766_f32,
    0.4740943_f32,
    0.46607214_f32,
    0.4581387_f32,
    0.45029163_f32,
    0.44252872_f32,
    0.43484783_f32,
    0.427247_f32,
    0.41972435_f32,
    0.41227803_f32,
    0.40490642_f32,
    0.39760786_f32,
    0.3903808_f32,
    0.3832238_f32,
    0.37613547_f32,
    0.36911446_f32,
    0.3621595_f32,
    0.35526937_f32,
    0.34844297_f32,
    0.34167916_f32,
    0.33497685_f32,
    0.3283351_f32,
    0.3217529_f32,
    0.3152294_f32,
    0.30876362_f32,
    0.30235484_f32,
    0.29600215_f32,
    0.28970486_f32,
    0.2834622_f32,
    0.2772735_f32,
    0.27113807_f32,
    0.2650553_f32,
    0.25902456_f32,
    0.2530453_f32,
    0.24711695_f32,
    0.241239_f32,
    0.23541094_f32,
    0.22963232_f32,
    0.2239027_f32,
    0.21822165_f32,
    0.21258877_f32,
    0.20700371_f32,
    0.20146611_f32,
    0.19597565_f32,
    0.19053204_f32,
    0.18513499_f32,
    0.17978427_f32,
    0.17447963_f32,
    0.1692209_f32,
    0.16400786_f32,
    0.15884037_f32,
    0.15371831_f32,
    0.14864157_f32,
    0.14361008_f32,
    0.13862377_f32,
    0.13368265_f32,
    0.12878671_f32,
    0.12393598_f32,
    0.119130544_f32,
    0.11437051_f32,
    0.10965602_f32,
    0.104987256_f32,
    0.10036444_f32,
    0.095787846_f32,
    0.0912578_f32,
    0.08677467_f32,
    0.0823389_f32,
    0.077950984_f32,
    0.073611505_f32,
    0.06932112_f32,
    0.06508058_f32,
    0.06089077_f32,
    0.056752663_f32,
    0.0526674_f32,
    0.048636295_f32,
    0.044660863_f32,
    0.040742867_f32,
    0.03688439_f32,
    0.033087887_f32,
    0.029356318_f32,
    0.025693292_f32,
    0.022103304_f32,
    0.018592102_f32,
    0.015167298_f32,
    0.011839478_f32,
    0.008624485_f32,
    0.005548995_f32,
    0.0026696292_f32,
];
