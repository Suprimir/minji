// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! Conversion of luma and half-size chroma to RGBA, with the same smoothing
//! and rounding as libwebp.

use fearless_simd::{Simd, prelude::*, u8x16, u16x8};

/// The chroma of one row at half width: `(nearest, second nearest)` rows.
pub type ChromaRows<'a> = (&'a [u8], &'a [u8]);

/// Buffers that are used again for every row.
#[derive(Default)]
pub struct Converter {
    blue: Vec<u8>,
    red: Vec<u8>,
    sums: Vec<u16>,
}

impl Converter {
    /// Converts one row of `luma`. The output is opaque.
    #[inline(always)]
    pub fn convert<S: Simd>(
        &mut self,
        simd: S,
        luma: &[u8],
        blue: ChromaRows,
        red: ChromaRows,
        output: &mut [[u8; 4]],
    ) {
        let width = output.len();
        self.blue.resize(width + 2, 0);
        self.red.resize(width + 2, 0);
        widen(simd, blue, &mut self.sums, &mut self.blue[..width]);
        widen(simd, red, &mut self.sums, &mut self.red[..width]);
        to_rgba(simd, luma, &self.blue[..width], &self.red[..width], output);
    }
}

/// Doubles the width of a row of chroma. Each pixel takes 9/16 of the nearest
/// sample, 3/16 of the next in its row and column, and 1/16 of the farthest.
#[inline(always)]
fn widen<S: Simd>(simd: S, (near, far): ChromaRows, sums: &mut Vec<u16>, output: &mut [u8]) {
    let half = output.len().div_ceil(2);
    let (near, far) = (&near[..half], &far[..half]);
    sums.clear();
    sums.extend(
        near.iter()
            .zip(far)
            .map(|(&near, &far)| 3 * u16::from(near) + u16::from(far)),
    );
    let [first, .., last] = sums[..] else {
        // One or two pixels wide: there is nothing beside the sample.
        output.fill(((sums[0] + 2) >> 2) as u8);
        return;
    };
    output[0] = ((first + 2) >> 2) as u8;
    let (pairs, rest) = output[1..].as_chunks_mut::<2>();
    let (groups, last_pairs) = pairs.as_chunks_mut::<8>();
    for (i, group) in groups.iter_mut().enumerate() {
        let left = u16x8::from_slice(simd, &sums[8 * i..][..8]);
        let right = u16x8::from_slice(simd, &sums[8 * i + 1..][..8]);
        let both = left + right + 8;
        let left = (both + left + left) >> 4;
        let right = (both + right + right) >> 4;
        // Both fit in a byte: the second goes in the high half.
        let bytes = (left | (right << 8)).to_array();
        for (pair, bytes) in group.iter_mut().zip(bytes) {
            *pair = bytes.to_le_bytes();
        }
    }
    let done = groups.len() * 8;
    for (pair, sums) in last_pairs.iter_mut().zip(sums[done..].windows(2)) {
        let (left, right) = (sums[0], sums[1]);
        *pair = [
            ((3 * left + right + 8) >> 4) as u8,
            ((left + 3 * right + 8) >> 4) as u8,
        ];
    }
    if let [pixel] = rest {
        *pixel = ((last + 2) >> 2) as u8;
    }
}

#[inline(always)]
fn to_rgba<S: Simd>(simd: S, luma: &[u8], blue: &[u8], red: &[u8], output: &mut [[u8; 4]]) {
    let width = output.len();
    let (luma, blue, red) = (&luma[..width], &blue[..width], &red[..width]);
    let (groups, _) = output.as_chunks_mut::<16>();
    for (i, group) in groups.iter_mut().enumerate() {
        let load = |line: &[u8]| u8x16::from_slice(simd, &line[16 * i..][..16]);
        let pixels = pixels(load(luma), load(blue), load(red));
        let mut bytes = [0; 64];
        simd.store_four_interleaved_u8x16(pixels, &mut bytes);
        group.as_flattened_mut().copy_from_slice(&bytes);
    }
    for i in groups.len() * 16..width {
        output[i] = pixel(luma[i], blue[i], red[i]);
    }
}

/// Sixteen times [`pixel`], one vector for each channel.
#[inline(always)]
fn pixels<S: Simd>(y: u8x16<S>, u: u8x16<S>, v: u8x16<S>) -> [u8x16<S>; 4] {
    let simd = y.simd;
    let zero = u8x16::splat(simd, 0);
    // Mixed after a zero, each byte is multiplied by 256.
    let low = channels(zero.zip_low(y), zero.zip_low(u), zero.zip_low(v));
    let high = channels(zero.zip_high(y), zero.zip_high(u), zero.zip_high(v));
    [
        simd.saturating_narrow_u16x8(low[0], high[0]),
        simd.saturating_narrow_u16x8(low[1], high[1]),
        simd.saturating_narrow_u16x8(low[2], high[2]),
        u8x16::splat(simd, 255),
    ]
}

/// Red, green and blue of eight pixels, not limited to 255 yet.
#[inline(always)]
fn channels<S: Simd>(y: u8x16<S>, u: u8x16<S>, v: u8x16<S>) -> [u16x8<S>; 3] {
    let y = multiply_high(y, 19077);
    let red = y + multiply_high(v, 26149);
    let green = multiply_high(u, 6419) + multiply_high(v, 13320);
    let blue = y + multiply_high(u, 33050);
    [
        red.saturating_sub(u16x8::splat(y.simd, 14234)) >> 6,
        (y + 8708).saturating_sub(green) >> 6,
        blue.saturating_sub(u16x8::splat(y.simd, 17685)) >> 6,
    ]
}

/// `value * factor / 65536`, with `value` as numbers of 16 bits.
#[inline(always)]
fn multiply_high<S: Simd>(value: u8x16<S>, factor: u16) -> u16x8<S> {
    let numbers = value.bitcast::<u16x8<S>>().to_array();
    let mut high = [0; 8];
    // The compiler has a single instruction for this.
    for (high, number) in high.iter_mut().zip(numbers) {
        *high = ((u32::from(number) * u32::from(factor)) >> 16) as u16;
    }
    u16x8::load_array(value.simd, high)
}

/// Fixed-point BT.601 with limited range. All the steps fit in 16 bits without
/// sign: a subtraction that stops at zero does the same as the final limit.
#[inline(always)]
fn pixel(y: u8, u: u8, v: u8) -> [u8; 4] {
    #[inline(always)]
    fn scale(value: u8, factor: u16) -> u16 {
        (((u32::from(value) << 8) * u32::from(factor)) >> 16) as u16
    }
    let y = scale(y, 19077);
    let red = (y + scale(v, 26149)).saturating_sub(14234);
    let green = (y + 8708).saturating_sub(scale(u, 6419) + scale(v, 13320));
    let blue = (y + scale(u, 33050)).saturating_sub(17685);
    [
        (red >> 6).min(255) as u8,
        (green >> 6).min(255) as u8,
        (blue >> 6).min(255) as u8,
        255,
    ]
}
