// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! Prediction of blocks from their neighbors and the transforms that add the
//! difference (RFC 6386, sections 12 and 14).

use fearless_simd::{Simd, i16x8, prelude::*, u8x16, u16x8};

/// Pixels in a row of [`Area`].
pub const STRIDE: usize = 32;

/// A macroblock of one plane with the row above it (row 0) and the column to
/// its left (column 0).
pub type Area = [u8; STRIDE * 17];

/// How a whole block is predicted.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Mode {
    Average,
    Vertical,
    Horizontal,
    Gradient,
}

/// How a 4x4 luma block is predicted, numbered as in the format.
pub mod small {
    pub const AVERAGE: u8 = 0;
    pub const GRADIENT: u8 = 1;
    pub const VERTICAL: u8 = 2;
    pub const HORIZONTAL: u8 = 3;
    pub const LEFT_DOWN: u8 = 4;
    pub const RIGHT_DOWN: u8 = 5;
    pub const VERTICAL_RIGHT: u8 = 6;
    pub const VERTICAL_LEFT: u8 = 7;
    pub const HORIZONTAL_DOWN: u8 = 8;
    pub const HORIZONTAL_UP: u8 = 9;
}

/// Predicts a block of `N`x`N`. `above` and `left` tell if there are neighbors
/// there; only the average depends on it.
#[inline(always)]
pub fn predict<const N: usize>(area: &mut Area, mode: Mode, above: bool, left: bool) {
    let mut top = [0; N];
    top.copy_from_slice(&area[1..=N]);
    match mode {
        Mode::Average => {
            let mut sum = 0;
            if above {
                sum += top.iter().map(|&pixel| u32::from(pixel)).sum::<u32>();
            }
            if left {
                sum += (1..=N).map(|y| u32::from(area[y * STRIDE])).sum::<u32>();
            }
            let count = (u32::from(above) + u32::from(left)) * N as u32;
            let average = (sum + count / 2).checked_div(count).unwrap_or(128);
            for row in rows::<N>(area) {
                row[1..=N].fill(average as u8);
            }
        }
        Mode::Vertical => {
            for row in rows::<N>(area) {
                row[1..=N].copy_from_slice(&top);
            }
        }
        Mode::Horizontal => {
            for row in rows::<N>(area) {
                let left = row[0];
                row[1..=N].fill(left);
            }
        }
        Mode::Gradient => {
            let corner = i16::from(area[0]);
            for row in rows::<N>(area) {
                let step = i16::from(row[0]) - corner;
                let mut line = [0; N];
                for (pixel, &top) in line.iter_mut().zip(&top) {
                    *pixel = (i16::from(top) + step).clamp(0, 255) as u8;
                }
                row[1..=N].copy_from_slice(&line);
            }
        }
    }
}

#[inline(always)]
fn rows<const N: usize>(area: &mut Area) -> impl Iterator<Item = &mut [u8; STRIDE]> {
    area.as_chunks_mut().0.iter_mut().skip(1).take(N)
}

/// Predicts the 4x4 block whose first pixel is at `at`, as four rows.
#[inline(always)]
pub fn predict_small<S: Simd>(simd: S, area: &Area, at: usize, mode: u8) -> [u32; 4] {
    // The neighbors in one line, from the lowest on the left to the last on the
    // right above. The first is at 1 and the corner at 5; both ends are
    // repeated, as the smoothing needs.
    let left = |y: usize| u128::from(area[at - 1 + y * STRIDE]);
    let above = |x: usize| u128::from(u32::from_le_bytes(load(area, at - STRIDE + x)));
    let corner = u128::from(area[at - STRIDE - 1]);
    let left = left(3) | (left(2) << 8) | (left(1) << 16) | (left(0) << 24);
    let right = above(4);
    let line = (left & 0xff)
        | (left << 8)
        | (corner << 40)
        | (above(0) << 48)
        | (right << 80)
        | ((right >> 24) << 112);
    let neighbors = u8x16::load_array(simd, line.to_le_bytes());
    // From a line, the four pixels that start at one of the neighbors.
    let four = |line: u128, first: usize| (line >> (8 * first)) as u32;
    let number = |line: u8x16<S>| u128::from_le_bytes(line.to_array());
    let average = |a: u8x16<S>, b: u8x16<S>| (a | b) - (((a ^ b) >> 1) & 0x7f);

    match mode {
        small::AVERAGE => {
            let sum: u32 = (left as u32)
                .to_le_bytes()
                .iter()
                .chain(&four(line, 6).to_le_bytes())
                .map(|&pixel| u32::from(pixel))
                .sum();
            return [((sum + 4) >> 3) * 0x0101_0101; 4];
        }
        small::GRADIENT => {
            let pixels = neighbors.to_array();
            let corner = i16::from(pixels[5]);
            return std::array::from_fn(|y| {
                let step = i16::from(pixels[4 - y]) - corner;
                u32::from_le_bytes(std::array::from_fn(|x| {
                    (i16::from(pixels[6 + x]) + step).clamp(0, 255) as u8
                }))
            });
        }
        _ => {}
    }

    // The average of each neighbor with the next, and with both beside it:
    // (a + 2 * b + c + 2) / 4. The ends of the line are not used.
    let before = u8x16::load_array(simd, (line << 8).to_le_bytes());
    let after = u8x16::load_array(simd, (line >> 8).to_le_bytes());
    let two = number(average(neighbors, after));
    let sides = average(before, after) - ((before ^ after) & 1);
    let three = number(average(sides, neighbors));
    let push = |row: u32, line: u128, at: usize| (row << 8) | four(line, at) & 0xff;
    match mode {
        small::VERTICAL => [four(three, 6); 4],
        small::HORIZONTAL => std::array::from_fn(|y| (four(three, 4 - y) & 0xff) * 0x0101_0101),
        small::LEFT_DOWN => std::array::from_fn(|y| four(three, 7 + y)),
        small::RIGHT_DOWN => std::array::from_fn(|y| four(three, 5 - y)),
        small::VERTICAL_RIGHT => {
            let (first, second) = (four(two, 5), four(three, 5));
            [first, second, push(first, three, 4), push(second, three, 3)]
        }
        small::VERTICAL_LEFT => {
            let last = |row: u32, at: usize| (row & 0xff_ffff) | (four(three, at) << 24);
            [
                four(two, 6),
                four(three, 7),
                last(four(two, 7), 11),
                last(four(three, 8), 12),
            ]
        }
        small::HORIZONTAL_DOWN => {
            let first = push(four(three, 5), two, 4);
            let second = push(push(first, three, 4), two, 3);
            let third = push(push(second, three, 3), two, 2);
            [first, second, third, push(push(third, three, 2), two, 1)]
        }
        // HORIZONTAL_UP
        _ => {
            let pair = |at: usize| (four(two, at) & 0xff) | ((four(three, at) & 0xff) << 8);
            let end = (line as u32 & 0xff) * 0x0101;
            let (first, second, third) = (pair(3), pair(2), pair(1));
            [
                first | (second << 16),
                second | (third << 16),
                third | (end << 16),
                end * 0x1_0001,
            ]
        }
    }
}

#[inline(always)]
fn load<const N: usize>(area: &Area, at: usize) -> [u8; N] {
    area[at..].first_chunk().copied().unwrap_or([0; N])
}

/// `value * factor / 65536`.
#[inline(always)]
fn multiply_high<S: Simd>(value: i16x8<S>, factor: i32) -> i16x8<S> {
    let simd = value.simd;
    let value = value.to_array();
    // The compiler has a single instruction for this.
    let high = std::array::from_fn(|i| ((i32::from(value[i]) * factor) >> 16) as i16);
    i16x8::load_array(simd, high)
}

/// Undoes the transform of a 4x4 block, after multiplying it by `steps`. Each vector of the result has two rows.
#[inline(always)]
pub fn inverse_transform<S: Simd>(steps: [i16x8<S>; 2], input: &[i16; 16]) -> [i16x8<S>; 2] {
    // Half of the transform, for four columns at once, which leaves the rows
    // and columns swapped. Only the first half of the four vectors matters.
    #[inline(always)]
    fn pass<S: Simd>([top, bottom]: [i16x8<S>; 2], rounding: i16) -> [i16x8<S>; 2] {
        // sqrt(2) * cos(pi / 8) and sqrt(2) * sin(pi / 8), both less one so
        // that they fit in 16 bits with 16 bits of fraction.
        let cosine = |x: i16x8<S>| x + multiply_high(x, 20091);
        let sine = |x: i16x8<S>| x + multiply_high(x, 35468 - 65536);
        // The second and fourth rows together.
        let odd = top.zip_high(bottom);
        let swapped = bottom.zip_high(top);
        let (cosine, sine) = (cosine(odd), sine(swapped));
        // Pairs: cosine(1) + sine(3), and cosine(3) - sine(1).
        let c = cosine - sine;
        let d = cosine + sine;
        let first = top + rounding;
        let (a, b) = (first + bottom, first - bottom);
        let (d, c) = (d.unzip_low(d), c.unzip_high(c));
        let (row0, row1, row2, row3) = (a + d, b - c, b + c, a - d);
        let (even, odd) = (row0.zip_low(row2), row1.zip_low(row3));
        [even.zip_low(odd), even.zip_high(odd)]
    }
    let (top, bottom) = input.split_at(8);
    let rows = [
        i16x8::from_slice(steps[0].simd, top) * steps[0],
        i16x8::from_slice(steps[1].simd, bottom) * steps[1],
    ];
    {
        let [top, bottom] = pass(pass(rows, 0), 4);
        [top >> 3, bottom >> 3]
    }
}

/// Undoes the transform of the first coefficients of the 16 luma blocks.
#[inline(always)]
pub fn inverse_walsh(input: &[i16; 16]) -> [i16; 16] {
    let mut middle = [0_i32; 16];
    for i in 0..4 {
        let [p, q, r, s] = [0, 4, 8, 12].map(|row| i32::from(input[row + i]));
        middle[i] = p + s + q + r;
        middle[4 + i] = q - r + p - s;
        middle[8 + i] = p + s - q - r;
        middle[12 + i] = p - s - q + r;
    }
    let mut output = [0; 16];
    for (row, out) in middle
        .as_chunks::<4>()
        .0
        .iter()
        .zip(output.as_chunks_mut::<4>().0)
    {
        let [p, q, r, s] = *row;
        let p = p + 3;
        *out = [p + s + q + r, q - r + p - s, p + s - q - r, p - s - q + r]
            .map(|value| (value >> 3) as i16);
    }
    output
}

/// Adds a difference to the 4x4 block at `at`.
#[inline(always)]
pub fn add<S: Simd>(area: &mut Area, at: usize, [top, bottom]: [i16x8<S>; 2]) {
    let simd = top.simd;
    let Some(area) = area[at..].first_chunk_mut::<{ STRIDE * 3 + 4 }>() else {
        return;
    };
    let mut pixels = [0; 16];
    for (y, row) in pixels.as_chunks_mut::<4>().0.iter_mut().enumerate() {
        row.copy_from_slice(&area[y * STRIDE..][..4]);
    }
    let (high, low) = simd.widen_u8x16(u8x16::load_array(simd, pixels));
    let sum = |pixels: u16x8<S>, difference: i16x8<S>| {
        // The difference is far from the limits of 16 bits.
        (pixels.cast_signed() + difference)
            .max(i16x8::splat(simd, 0))
            .min(i16x8::splat(simd, 255))
            .cast_unsigned()
    };
    let pixels = simd
        .narrow_u16x8(sum(high, top), sum(low, bottom))
        .to_array();
    for (y, row) in pixels.as_chunks::<4>().0.iter().enumerate() {
        area[y * STRIDE..][..4].copy_from_slice(row);
    }
}

/// Adds the same difference to every pixel of the 4x4 block at `at`.
#[inline(always)]
pub fn add_flat<S: Simd>(steps: [i16x8<S>; 2], area: &mut Area, at: usize, first: i16) {
    let simd = steps[0].simd;
    let first = first.wrapping_mul(steps[0].to_array()[0]);
    let value = ((i32::from(first) + 4) >> 3) as i16;
    add(area, at, [i16x8::splat(simd, value); 2]);
}
