// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! The filter that smooths the edges of blocks (RFC 6386, section 15).
//!
//! Every step works on 16 pixels of an edge at a time.

use fearless_simd::{Simd, i8x16, prelude::*, u8x16};

/// Sixteen pixels along an edge.
type Line<S> = u8x16<S>;

/// Limits that decide where and how much to filter.
#[derive(Clone, Copy, Default)]
pub struct Strength {
    /// Largest difference across the edge between macroblocks.
    pub outer: u8,
    /// Largest difference across the other edges.
    pub inner: u8,
    /// Largest difference between neighbors on the same side.
    pub interior: u8,
    /// Differences above this one are detail to keep.
    pub detail: u8,
}

impl Strength {
    /// `level` goes from 1 to 63.
    pub fn new(level: u8, sharpness: u8) -> Self {
        let mut interior = level;
        if sharpness > 0 {
            interior >>= if sharpness > 4 { 2 } else { 1 };
            interior = interior.min(9 - sharpness);
        }
        let interior = interior.max(1);
        Self {
            outer: (level + 2) * 2 + interior,
            inner: level * 2 + interior,
            interior,
            detail: match level {
                40.. => 2,
                15.. => 1,
                _ => 0,
            },
        }
    }
}

/// Sixteen pixels as numbers from -128 to 127.
#[inline(always)]
fn signed<S: Simd>(line: Line<S>) -> i8x16<S> {
    (line ^ 0x80).cast_signed()
}

#[inline(always)]
fn signed_all<S: Simd, const N: usize>(lines: [Line<S>; N]) -> [i8x16<S>; N] {
    let mut out = [i8x16::splat(lines[0].simd, 0); N];
    for (out, line) in out.iter_mut().zip(lines) {
        *out = signed(line);
    }
    out
}

#[inline(always)]
fn unsigned<S: Simd>(line: i8x16<S>) -> Line<S> {
    line.cast_unsigned() ^ 0x80
}

#[inline(always)]
fn difference<S: Simd>(a: Line<S>, b: Line<S>) -> Line<S> {
    a.saturating_sub(b) | b.saturating_sub(a)
}

/// All ones where `a` is not over the limit.
#[inline(always)]
fn within<S: Simd>(a: Line<S>, limit: u8) -> i8x16<S> {
    let simd = a.simd;
    a.simd_le(Line::splat(simd, limit))
        .select(i8x16::splat(simd, -1), i8x16::splat(simd, 0))
}

#[inline(always)]
fn crosses_little<S: Simd>([l1, l0, r0, r1]: [Line<S>; 4], limit: u8) -> i8x16<S> {
    let near = difference(l0, r0);
    let far = (difference(l1, r1) >> 1) & 0x7f;
    within(near.saturating_add(near).saturating_add(far), limit)
}

/// `outer + 3 * (r0 - l0)`, without leaving the range of a byte.
#[inline(always)]
fn adjustment<S: Simd>(outer: i8x16<S>, l0: i8x16<S>, r0: i8x16<S>) -> i8x16<S> {
    let step = r0.saturating_sub(l0);
    outer
        .saturating_add(step)
        .saturating_add(step)
        .saturating_add(step)
}

/// How much to change the nearest pixel on the left and on the right.
#[inline(always)]
fn nearest<S: Simd>(adjustment: i8x16<S>) -> (i8x16<S>, i8x16<S>) {
    let simd = adjustment.simd;
    (
        adjustment.saturating_add(i8x16::splat(simd, 3)) >> 3,
        adjustment.saturating_add(i8x16::splat(simd, 4)) >> 3,
    )
}

/// The simple filter. The edge is between the second and the third line.
#[inline(always)]
pub fn simple<S: Simd>(lines: &mut [Line<S>; 4], limit: u8) {
    let on = crosses_little(*lines, limit);
    let [l1, l0, r0, r1] = signed_all(*lines);
    let (left, right) = nearest(adjustment(l1.saturating_sub(r1), l0, r0) & on);
    lines[1] = unsigned(l0.saturating_add(left));
    lines[2] = unsigned(r0.saturating_sub(right));
}

/// Where to filter, and where there is detail to keep.
#[inline(always)]
fn decide<S: Simd>(lines: &[Line<S>; 8], limit: u8, strength: Strength) -> [i8x16<S>; 2] {
    let [l3, l2, l1, l0, r0, r1, r2, r3] = *lines;
    let step = difference(l1, l0).max(difference(r1, r0));
    let rest = difference(l3, l2)
        .max(difference(l2, l1))
        .max(difference(r3, r2))
        .max(difference(r2, r1));
    [
        crosses_little([l1, l0, r0, r1], limit) & within(step.max(rest), strength.interior),
        !within(step, strength.detail),
    ]
}

/// The normal filter for the edges inside a macroblock. The edge is in the
/// middle of the lines.
#[inline(always)]
pub fn inner<S: Simd>(lines: &mut [Line<S>; 8], strength: Strength) {
    let [on, detail] = decide(lines, strength.inner, strength);
    let [_, _, l1, l0, r0, r1, _, _] = signed_all(*lines);
    let (left, right) = nearest(adjustment(l1.saturating_sub(r1) & detail, l0, r0) & on);
    let far = ((right + 1) >> 1) & !detail;
    lines[2] = unsigned(l1.saturating_add(far));
    lines[3] = unsigned(l0.saturating_add(left));
    lines[4] = unsigned(r0.saturating_sub(right));
    lines[5] = unsigned(r1.saturating_sub(far));
}

/// The normal filter for the edges between macroblocks.
#[inline(always)]
pub fn outer<S: Simd>(lines: &mut [Line<S>; 8], strength: Strength) {
    let [on, detail] = decide(lines, strength.outer, strength);
    let [_, l2, l1, l0, r0, r1, r2, _] = signed_all(*lines);
    let a = adjustment(l1.saturating_sub(r1), l0, r0) & on;
    // With detail only the two nearest pixels change, as in the simple filter.
    // Without it, the change fades over three pixels.
    let (left, right) = nearest(a & detail);
    let simd = a.simd;
    let (low, high) = simd.widen_i8x16(a & !detail);
    let part = |factor: i16| simd.narrow_i16x8((low * factor + 63) >> 7, (high * factor + 63) >> 7);
    let (first, second, third) = (part(27), part(18), part(9));
    lines[1] = unsigned(l2.saturating_add(third));
    lines[2] = unsigned(l1.saturating_add(second));
    lines[3] = unsigned(l0.saturating_add(left + first));
    lines[4] = unsigned(r0.saturating_sub(right + first));
    lines[5] = unsigned(r1.saturating_sub(second));
    lines[6] = unsigned(r2.saturating_sub(third));
}

/// Mixes the first half of the vectors with the second, pixel by pixel. In a
/// table of `N` vectors, each time moves one bit of the number of the vector to
/// the position in it, so that a few times turn rows into columns.
#[inline(always)]
pub fn shuffle<S: Simd, const N: usize>(lines: [Line<S>; N]) -> [Line<S>; N] {
    let mut out = lines;
    for i in 0..N / 2 {
        out[2 * i] = lines[i].zip_low(lines[i + N / 2]);
        out[2 * i + 1] = lines[i].zip_high(lines[i + N / 2]);
    }
    out
}
