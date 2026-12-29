// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! The two directions a table's rows vary in most: its first two principal
//! components, each column evened out first.

use ferrostat::linalg::{dot, norm2, Matrix, SymmetricEigen};
use mimir_data::gorand::{Pcg, Rand};

use super::super::fitted::Scaler;
use crate::error::Result;

/// The most columns ferrostat's own solver, which finds every direction,
/// is quick enough for.
const FEW: usize = 96;
/// How many directions are followed at once, so that two as strong as each
/// other are both found, the most kept while following them, and how often
/// to start over from the best so far.
const BLOCK: usize = 4;
const BASIS: usize = 64;
const RESTARTS: usize = 40;
/// How far off a direction may be, as a share of the strongest.
const NEAR: f64 = 1e-9;

/// The two directions, the one rows vary in most first.
pub struct Directions {
    /// How much each column weighs in each, both of length 1.
    pub weights: [Vec<f64>; 2],
    /// The share of how the rows differ that lies along each.
    pub shares: [f64; 2],
}

/// Finds the directions the rows of x, evened out by s, vary in most.
pub fn directions(x: &[f32], s: &Scaler) -> Result<Directions> {
    let c = covariance(x, s)?;
    let all = c.trace();
    let ([(a, first), (b, second)], share) = (strongest(&c)?, |v: f64| {
        if all > 0.0 {
            v.max(0.0) / all
        } else {
            0.0
        }
    });
    Ok(Directions {
        weights: [first, second],
        shares: [share(a), share(b)],
    })
}

/// How the columns of x, evened out by s, vary together.
///
/// Most cells of a category or a text are 0, and leaving them out of the
/// sums makes a wide table quick. Their columns' means are then taken off
/// at the end. A column mostly filled has its mean taken off each cell
/// first, or the digits that tell its cells apart would be lost.
fn covariance(x: &[f32], s: &Scaler) -> Result<Matrix> {
    let f = s.mean.len().max(1);
    let n = (x.len() / f).max(1) as f64;
    let mut filled = vec![0usize; f];
    for row in x.chunks_exact(f) {
        for (n, v) in filled.iter_mut().zip(row) {
            *n += usize::from(*v != 0.0);
        }
    }
    // What to take off each cell, and what then to multiply it by.
    let even: Vec<(f64, f64)> = filled
        .iter()
        .zip(s.mean.iter().zip(&s.std))
        .map(|(filled, (mean, std))| {
            let mean = if *filled as f64 > n / 2.0 { *mean } else { 0.0 };
            let scale = if *std > 0.0 {
                1.0 / f64::from(*std)
            } else {
                0.0
            };
            (f64::from(mean), scale)
        })
        .collect();
    let mut sums = Matrix::try_zeros(f, f)?;
    let mut sum = vec![0.0; f];
    let mut some: Vec<(usize, f64)> = Vec::with_capacity(f);
    for row in x.chunks_exact(f) {
        some.clear();
        let cells = row.iter().zip(&s.mean).zip(&even).enumerate();
        some.extend(cells.filter_map(|(j, ((v, mean), (off, scale)))| {
            // A missing cell reads as its column's mean.
            let v = if v.is_nan() { mean } else { v };
            let z = (f64::from(*v) - off) * scale;
            (z != 0.0).then_some((j, z))
        }));
        for (h, &(a, v)) in some.iter().enumerate() {
            let line = sums.row_mut(a);
            for (b, u) in some.iter().take(h + 1) {
                if let Some(s) = line.get_mut(*b) {
                    *s += v * u;
                }
            }
            if let Some(s) = sum.get_mut(a) {
                *s += v;
            }
        }
    }
    let mean: Vec<f64> = sum.iter().map(|s| s / n).collect();
    let mut c = Matrix::try_zeros(f, f)?;
    for (a, ma) in mean.iter().enumerate() {
        for (b, mb) in mean.iter().enumerate().take(a + 1) {
            let v = sums.get(a, b).unwrap_or(0.0) / n - ma * mb;
            for (i, j) in [(a, b), (b, a)] {
                if let Some(to) = c.row_mut(i).get_mut(j) {
                    *to = v;
                }
            }
        }
    }
    Ok(c)
}

/// The two strongest directions of c with their strengths.
fn strongest(c: &Matrix) -> Result<[(f64, Vec<f64>); 2]> {
    if c.rows() > FEW {
        return follow(c);
    }
    let e = SymmetricEigen::new(c)?;
    Ok([0, 1].map(|k| {
        let strength = e.eigenvalues.get(k).copied().unwrap_or(0.0);
        (strength, e.eigenvectors.col(k))
    }))
}

/// The same for many columns, by following a few directions through c time
/// and again (block Krylov iteration): the strongest win out.
fn follow(c: &Matrix) -> Result<[(f64, Vec<f64>); 2]> {
    let mut r = Rand::new(Pcg::new(101, 107));
    let mut from: Vec<Vec<f64>> = (0..BLOCK)
        .map(|_| (0..c.rows()).map(|_| r.norm_float64()).collect())
        .collect();
    let mut found = [(0.0, Vec::new()), (0.0, Vec::new())];
    for _ in 0..RESTARTS {
        let (basis, image) = followed(c, from)?;
        // The best directions within those followed.
        let within: Vec<f64> = basis
            .iter()
            .flat_map(|a| image.iter().map(move |b| dot(a, b)))
            .collect();
        let m = Matrix::from_vec(basis.len(), basis.len(), within)?;
        let e = SymmetricEigen::new(&m.try_add(&m.transpose())?.scale(0.5))?;
        let best: Vec<(f64, Vec<f64>, Vec<f64>)> = (0..BLOCK.min(basis.len()))
            .map(|k| {
                let strength = e.eigenvalues.get(k).copied().unwrap_or(0.0);
                let of = e.eigenvectors.col(k);
                (strength, mix(&basis, &of), mix(&image, &of))
            })
            .collect();
        let top = best.first().map_or(0.0, |b| b.0);
        // How far each still turns when c is applied to it.
        let turns = |(strength, v, cv): &(f64, Vec<f64>, Vec<f64>)| {
            let d: Vec<f64> = cv.iter().zip(v).map(|(a, b)| a - strength * b).collect();
            norm2(&d)
        };
        let done = best.iter().take(2).all(|b| turns(b) <= NEAR * top);
        for (found, (strength, v, _)) in found.iter_mut().zip(&best) {
            *found = (*strength, v.clone());
        }
        if done {
            break;
        }
        from = best.into_iter().map(|(_, v, _)| v).collect();
    }
    Ok(found)
}

/// Directions, one row each.
type Rows = Vec<Vec<f64>>;

/// The directions c takes those of from to, step after step, each at right
/// angles to all others and of length 1, and what c makes of each.
fn followed(c: &Matrix, from: Rows) -> Result<(Rows, Rows)> {
    let (mut basis, mut image) = (Rows::new(), Rows::new());
    let mut next = from;
    while basis.len() < BASIS && !next.is_empty() {
        for mut v in next.drain(..) {
            if straighten(&mut v, &basis) {
                basis.push(v);
            }
        }
        for v in basis.iter().skip(image.len()) {
            next.push(c.matvec(v)?);
        }
        image.extend(next.iter().cloned());
    }
    Ok((basis, image))
}

/// Turns v to right angles with all of basis, with length 1; false when
/// nothing of it is left.
fn straighten(v: &mut [f64], basis: &[Vec<f64>]) -> bool {
    let before = norm2(v);
    // Twice, for what rounding leaves the first time.
    for _ in 0..2 {
        for b in basis {
            let along = dot(v, b);
            v.iter_mut().zip(b).for_each(|(v, b)| *v -= along * b);
        }
    }
    let left = norm2(v);
    if left <= 1e-10 * before {
        return false;
    }
    v.iter_mut().for_each(|v| *v /= left);
    true
}

/// The directions of rows added up, each as much as of says.
fn mix(rows: &[Vec<f64>], of: &[f64]) -> Vec<f64> {
    let mut out = vec![0.0; rows.first().map_or(0, Vec::len)];
    for (row, w) in rows.iter().zip(of) {
        out.iter_mut().zip(row).for_each(|(o, v)| *o += w * v);
    }
    out
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    /// Rows of f numbers, most of them 0, that lean two ways.
    fn wide(n: usize, f: usize) -> Vec<f32> {
        let mut r = Rand::new(Pcg::new(1, 2));
        let mut x = Vec::with_capacity(n * f);
        for _ in 0..n {
            let (a, b) = (r.norm_float64(), r.norm_float64());
            for j in 0..f {
                let v = match j % 3 {
                    0 => 1000.0 + 3.0 * a + r.norm_float64(),
                    1 => 2.0 * b + r.norm_float64(),
                    _ if r.float64() < 0.1 => 1.0,
                    _ => 0.0,
                };
                x.push(v as f32);
            }
        }
        x
    }

    #[test]
    fn the_covariance_of_evened_out_columns() {
        let x = wide(200, 9);
        let s = Scaler::fit(&x, 9);
        let c = covariance(&x, &s).unwrap();
        let z = s.transform(&x);
        for a in 0..9 {
            for b in 0..9 {
                let want: f64 = z
                    .chunks(9)
                    .map(|r| f64::from(r[a]) * f64::from(r[b]))
                    .sum::<f64>()
                    / 200.0;
                assert!((c[(a, b)] - want).abs() < 1e-4, "{a}, {b}");
            }
        }
    }

    #[test]
    fn follows_to_the_same_directions() {
        let x = wide(400, 150);
        let c = covariance(&x, &Scaler::fit(&x, 150)).unwrap();
        let e = SymmetricEigen::new(&c).unwrap();
        for (k, (strength, v)) in follow(&c).unwrap().iter().enumerate() {
            assert!((strength - e.eigenvalues[k]).abs() < 1e-8 * e.eigenvalues[0]);
            assert!(dot(v, &e.eigenvectors.col(k)).abs() > 1.0 - 1e-9);
        }
    }

    #[test]
    fn finds_two_as_strong_as_each_other() {
        let mut c = Matrix::identity(120);
        c.row_mut(7)[7] = 5.0;
        c.row_mut(80)[80] = 5.0;
        let [(a, u), (b, v)] = follow(&c).unwrap();
        assert!((a - 5.0).abs() < 1e-9 && (b - 5.0).abs() < 1e-9);
        assert!((u[7].hypot(u[80]) - 1.0).abs() < 1e-9 && dot(&u, &v).abs() < 1e-9);
        // Rows all the same vary in no direction, and that is no error.
        let still = Matrix::zeros(120, 120);
        assert_eq!(follow(&still).unwrap()[0].0, 0.0);
    }
}
