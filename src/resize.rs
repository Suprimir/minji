// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! Changes the size of a picture. Every pixel of the original counts, as the dots that
//! make the grays of a manga would otherwise draw stripes that are not there.

use std::{
    ops::Range,
    sync::Mutex,
    thread::{self, available_parallelism},
};

use fearless_simd::{Level, dispatch};

/// Rows that go together, so that the processor works on all of them at once.
const ROWS: usize = 8;

/// Threads besides the one that asks. With more, the memory is what takes the time.
const MAX_HELPERS: usize = 3;
/// Starting threads for less than this takes longer than the work.
const SMALL: usize = 2_000_000;

type Column = [f32; ROWS];

/// The pixels of the original that make one of the result.
struct Mix {
    start: usize,
    /// They add up to one.
    weights: Vec<f32>,
}

/// The part `area` of a line of `from` pixels made to have `to`.
fn mixes(from: usize, to: usize, area: Range<usize>) -> Vec<Mix> {
    let scale = from as f64 / to as f64;
    // Making it larger only looks at the closest ones.
    let wide = scale.max(1.0);
    let mix = |at: usize| {
        let center = (at as f64 + 0.5) * scale;
        let start = (center - 2.0 * wide).floor().max(0.0) as usize;
        let start = start.min(from - 1);
        let end = ((center + 2.0 * wide).ceil() as usize).clamp(start + 1, from);
        let weight = |pixel: usize| curve((pixel as f64 + 0.5 - center) / wide);
        let sum: f64 = (start..end).map(weight).sum();
        Mix {
            start,
            weights: (start..end)
                .map(|pixel| (weight(pixel) / sum) as f32)
                .collect(),
        }
    };
    area.map(mix).collect()
}

/// Catmull-Rom: it keeps the lines sharp, with almost no halo around them.
fn curve(at: f64) -> f64 {
    let at = at.abs();
    if at < 1.0 {
        (1.5 * at - 2.5) * at * at + 1.0
    } else if at < 2.0 {
        ((-0.5 * at + 2.5) * at - 4.0) * at + 2.0
    } else {
        0.0
    }
}

/// Makes a picture of `size` have the size `to`, and gives only a part of the result. Each
/// pixel has `N` bytes.
pub(crate) fn resize<const N: usize>(
    pixels: &[u8],
    size: (usize, usize),
    to: (usize, usize),
    (columns, rows): (Range<usize>, Range<usize>),
) -> Vec<u8> {
    let across = mixes(size.0, to.0, columns);
    let down = mixes(size.1, to.1, rows);
    let mut output = vec![0; across.len() * down.len() * N];
    let (Some(first), Some(last)) = (across.first(), across.last()) else {
        return output;
    };
    if down.is_empty() {
        return output;
    }
    // Only what the part needs.
    let used = first.start..last.start + last.weights.len();
    let stride = used.len() * N;
    let lines = down.chunks(ROWS * 4);
    let work = Mutex::new(lines.zip(output.chunks_mut(across.len() * N * ROWS * 4)));
    let run = |space: &mut Space| {
        loop {
            // Released before the work starts.
            let next = work.lock().map_or(None, |mut work| work.next());
            let Some((down, output)) = next else { break };
            dispatch!(Level::new(), _simd => {
                draw::<N>(pixels, size.0, used.clone(), &across, down, output, space)
            });
        }
    };
    let taps: usize = down.iter().map(|mix| mix.weights.len()).sum();
    let helpers = if taps.saturating_mul(stride) < SMALL {
        0
    } else {
        available_parallelism().map_or(0, |cores| (cores.get() - 1).min(MAX_HELPERS))
    };
    // Taking the memory here keeps the system from reserving more for each thread.
    let mut spaces: Vec<_> = (0..=helpers).map(|_| Space::new(stride)).collect();
    thread::scope(|scope| {
        let run = &run;
        let mut spaces = spaces.iter_mut();
        let own = spaces.next();
        for space in spaces {
            // Without a thread, the others do its part.
            let _ = thread::Builder::new()
                .stack_size(256 << 10)
                .spawn_scoped(scope, move || run(space));
        }
        if let Some(space) = own {
            run(space);
        }
    });
    output
}

/// Where each thread works.
struct Space {
    lines: Vec<f32>,
    turned: Vec<Column>,
}

impl Space {
    fn new(stride: usize) -> Self {
        Self {
            lines: vec![0.0; stride * ROWS],
            turned: vec![[0.0; ROWS]; stride],
        }
    }
}

#[inline(always)]
fn draw<const N: usize>(
    pixels: &[u8],
    width: usize,
    used: Range<usize>,
    across: &[Mix],
    down: &[Mix],
    output: &mut [u8],
    Space { lines, turned }: &mut Space,
) {
    let stride = used.len() * N;
    let line = across.len() * N;
    for (down, output) in down.chunks(ROWS).zip(output.chunks_mut(line * ROWS)) {
        for (mix, line) in down.iter().zip(lines.chunks_exact_mut(stride)) {
            line.fill(0.0);
            let row = |number: usize| {
                let start = ((mix.start + number) * width + used.start) * N;
                &pixels[start..start + stride]
            };
            // Four at once go to the memory of the sums a quarter of the times.
            let (fours, rest) = mix.weights.as_chunks::<4>();
            for (number, weights) in fours.iter().enumerate() {
                let rows = [0, 1, 2, 3].map(|at| row(number * 4 + at));
                add_four(line, rows, *weights);
            }
            for (number, &weight) in rest.iter().enumerate() {
                for (sum, &pixel) in line.iter_mut().zip(row(fours.len() * 4 + number)) {
                    *sum += f32::from(pixel) * weight;
                }
            }
        }
        turn(lines, turned);
        for (x, mix) in across.iter().enumerate() {
            let start = (mix.start - used.start) * N;
            let from = &turned[start..start + mix.weights.len() * N];
            let mut sums = [[0.0; ROWS]; N];
            for (pixel, &weight) in from.as_chunks::<N>().0.iter().zip(&mix.weights) {
                for (sum, column) in sums.iter_mut().zip(pixel) {
                    for (sum, value) in sum.iter_mut().zip(column) {
                        *sum += value * weight;
                    }
                }
            }
            for (row, output) in output.chunks_exact_mut(line).enumerate() {
                let pixel = &mut output[x * N..(x + 1) * N];
                for (place, sum) in pixel.iter_mut().zip(&sums) {
                    // Out of range it is the closest one.
                    *place = (sum[row] + 0.5) as u8;
                }
            }
        }
    }
}

#[inline(always)]
fn add_four(line: &mut [f32], [a, b, c, d]: [&[u8]; 4], weights: [f32; 4]) {
    let rows = a.iter().zip(b).zip(c).zip(d);
    for (sum, (((&a, &b), &c), &d)) in line.iter_mut().zip(rows) {
        *sum += f32::from(a) * weights[0]
            + f32::from(b) * weights[1]
            + f32::from(c) * weights[2]
            + f32::from(d) * weights[3];
    }
}

/// Puts together what is at the same place of each line.
#[inline(always)]
fn turn(lines: &[f32], turned: &mut [Column]) {
    let stride = turned.len();
    for (row, line) in lines.chunks_exact(stride).enumerate() {
        for (column, &value) in turned.iter_mut().zip(line) {
            column[row] = value;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn all(width: usize, height: usize) -> (Range<usize>, Range<usize>) {
        (0..width, 0..height)
    }

    #[test]
    fn keeps_a_flat_color() {
        let pixels = [10, 200, 255].repeat(37 * 23);
        for to in [(37, 23), (5, 3), (1, 1), (90, 61), (100, 2)] {
            let result = resize::<3>(&pixels, (37, 23), to, all(to.0, to.1));
            assert_eq!(result, [10, 200, 255].repeat(to.0 * to.1), "{to:?}");
        }
    }

    #[test]
    fn the_same_size_changes_nothing() {
        let pixels: Vec<u8> = (0..30 * 20).map(|at| (at * 7 % 256) as u8).collect();
        let result = resize::<1>(&pixels, (30, 20), (30, 20), all(30, 20));
        assert_eq!(result, pixels);
    }

    #[test]
    fn a_part_is_the_same_as_in_the_whole() {
        let pixels: Vec<u8> = (0..61 * 47).map(|at| (at * at % 251) as u8).collect();
        for to in [(25, 19), (130, 99)] {
            let whole = resize::<1>(&pixels, (61, 47), to, all(to.0, to.1));
            let part = resize::<1>(&pixels, (61, 47), to, (3..20, 5..18));
            for (row, line) in part.chunks(17).enumerate() {
                let start = (row + 5) * to.0 + 3;
                assert_eq!(line, &whole[start..start + 17]);
            }
        }
    }

    #[test]
    fn fine_dots_become_an_even_gray() {
        let dots: Vec<u8> = (0..300 * 300)
            .map(|at| {
                if (at % 300 + at / 300) % 2 == 0 {
                    255
                } else {
                    0
                }
            })
            .collect();
        let result = resize::<1>(&dots, (300, 300), (110, 110), (5..105, 5..105));
        assert!(result.iter().all(|gray| gray.abs_diff(128) <= 2));
    }
}
