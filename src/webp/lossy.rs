// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! Lossy images: one key frame of VP8 video (RFC 6386).
//!
//! The image is decoded one row of macroblocks at a time. A block is predicted
//! from neighbors that have not been filtered, so their edges are kept apart
//! and the filter runs when the whole row is ready.

use std::{iter::Enumerate, slice::ChunksExactMut, sync::mpsc, thread};

use fearless_simd::{Level, Simd, dispatch, i16x8, prelude::*, u8x16};

use super::{
    bits::BoolDecoder,
    color::Converter,
    damaged,
    filter::{self, Strength},
    predict::{self, Area, Mode, STRIDE, small},
    tables::{
        AC_STEPS, BANDS, DC_STEPS, DEFAULT_PROBABILITIES, MODE_PROBABILITIES, TokenProbabilities,
        UPDATE_PROBABILITIES, ZIGZAG,
    },
};
use crate::Error;

/// From this many pixels on, two threads are faster than one.
/// The tests have pictures at both sides of theirs.
const LARGE: usize = if cfg!(test) { 10_000 } else { 500_000 };
/// Rows that can wait for the second thread.
const BANDS_WAITING: usize = 8;

/// The size of the image, from its first ten bytes.
pub fn dimensions(data: &[u8]) -> Result<(u32, u32), Error> {
    let Some(&[tag, _, _, 0x9d, 0x01, 0x2a, w0, w1, h0, h1]) = data.first_chunk::<10>() else {
        return Err(damaged("the WebP image has no valid header"));
    };
    let is_key_frame = tag & 1 == 0;
    let profile = (tag >> 1) & 7;
    let is_shown = tag & 0x10 != 0;
    // The two highest bits are a hint for scaling that images do not use.
    let width = u32::from(u16::from_le_bytes([w0, w1]) & 0x3fff);
    let height = u32::from(u16::from_le_bytes([h0, h1]) & 0x3fff);
    if !is_key_frame || profile > 3 || !is_shown || width == 0 || height == 0 {
        return Err(damaged("the WebP image has no valid header"));
    }
    Ok((width, height))
}

/// Decodes an image to opaque RGBA.
pub fn decode(data: &[u8]) -> Result<Vec<[u8; 4]>, Error> {
    let (width, height) = dimensions(data)?;
    let (width, height) = (width as usize, height as usize);
    let first_size = u32::from_le_bytes([data[0], data[1], data[2], 0]) >> 5;
    let (first, rest) = data[10..]
        .split_at_checked(first_size as usize)
        .ok_or_else(|| damaged("the WebP image is cut"))?;
    let mut modes = BoolDecoder::new(first);
    let (header, partitions) = Header::read(&mut modes, rest)?;
    let mut output = vec![[0; 4]; width * height];
    let decoder = Decoder::new(header, modes, partitions, width, height);
    decoder.run_best(&mut output)?;
    Ok(output)
}

/// What changes between the segments of the image.
#[derive(Clone, Copy, Default)]
struct Segment {
    luma: Steps,
    /// For the block that holds the first coefficients of the luma blocks.
    walsh: Steps,
    chroma: Steps,
    /// The filter for macroblocks predicted whole and in small blocks.
    filter: [Option<Strength>; 2],
}

impl Steps {
    #[inline(always)]
    fn all<S: Simd>(self, simd: S) -> [i16x8<S>; 2] {
        let rest = [self.rest as i16; 8];
        let mut first = rest;
        first[0] = self.first as i16;
        [
            i16x8::load_array(simd, first),
            i16x8::load_array(simd, rest),
        ]
    }
}

/// Quantizer steps for the first coefficient and for the others.
#[derive(Clone, Copy, Default)]
struct Steps {
    first: i32,
    rest: i32,
}

struct Header {
    segments: [Segment; 4],
    /// Probabilities to read the segment of each macroblock, if they have one.
    segment_map: Option<[u8; 3]>,
    simple_filter: bool,
    tokens: TokenProbabilities,
    /// Probability that a macroblock has coefficients, if some have none.
    skip: Option<u8>,
}

impl Header {
    fn read<'a>(
        bits: &mut BoolDecoder,
        data: &'a [u8],
    ) -> Result<(Self, Vec<BoolDecoder<'a>>), Error> {
        // The color space, and whether limiting pixels can be omitted.
        bits.number(2);

        let mut segment_map = None;
        // As in libwebp: segments without their own values use zeros.
        let mut are_absolute = true;
        let mut quantizers = [0; 4];
        let mut levels = [0; 4];
        let has_segments = bits.flag();
        if has_segments {
            let has_map = bits.flag();
            if bits.flag() {
                are_absolute = bits.flag();
                quantizers = [(); 4].map(|()| bits.optional_signed(7).unwrap_or(0));
                levels = [(); 4].map(|()| bits.optional_signed(6).unwrap_or(0));
            }
            if has_map {
                segment_map =
                    Some([(); 3].map(|()| if bits.flag() { bits.number(8) } else { 255 }));
            }
        }

        let simple_filter = bits.flag();
        let level = i32::from(bits.number(6));
        let sharpness = bits.number(3);
        // Adjustments for key frames and for macroblocks in small blocks. The
        // others in the list are for video.
        let (mut frame_change, mut small_change) = (0, 0);
        if bits.flag() && bits.flag() {
            let changes = [(); 8].map(|()| bits.optional_signed(6).unwrap_or(0));
            (frame_change, small_change) = (changes[0], changes[4]);
        }

        let partitions = split_partitions(data, 1 << bits.number(2))?;

        let quantizer = i32::from(bits.number(7));
        let changes = [(); 5].map(|()| bits.optional_signed(4).unwrap_or(0));
        let segments = std::array::from_fn(|i| {
            let (mut quantizer, mut level_here) = (quantizer, level);
            if has_segments {
                quantizer = quantizers[i] + if are_absolute { 0 } else { quantizer };
                level_here = levels[i] + if are_absolute { 0 } else { level };
            }
            let step = |table: &[u16; 128], change: i32, last: i32| {
                i32::from(table[(quantizer + change).clamp(0, last) as usize])
            };
            Segment {
                luma: Steps {
                    first: step(&DC_STEPS, changes[0], 127),
                    rest: step(&AC_STEPS, 0, 127),
                },
                walsh: Steps {
                    first: step(&DC_STEPS, changes[1], 127) * 2,
                    rest: (step(&AC_STEPS, changes[2], 127) * 155 / 100).max(8),
                },
                chroma: Steps {
                    first: step(&DC_STEPS, changes[3], 117),
                    rest: step(&AC_STEPS, changes[4], 127),
                },
                filter: [0, small_change].map(|change| {
                    let level_here = (level_here + frame_change + change).clamp(0, 63);
                    (level != 0 && level_here != 0)
                        .then(|| Strength::new(level_here as u8, sharpness))
                }),
            }
        });

        // Whether to keep the probabilities for the next frame.
        bits.flag();
        let mut tokens = DEFAULT_PROBABILITIES;
        let current = tokens
            .as_flattened_mut()
            .as_flattened_mut()
            .as_flattened_mut();
        let update = UPDATE_PROBABILITIES
            .as_flattened()
            .as_flattened()
            .as_flattened();
        for (probability, &update) in current.iter_mut().zip(update) {
            if bits.read(update) {
                *probability = bits.number(8);
            }
        }
        let skip = bits.flag().then(|| bits.number(8));

        let header = Self {
            segments,
            segment_map,
            simple_filter,
            tokens,
            skip,
        };
        Ok((header, partitions))
    }
}

/// Coefficients come in up to eight parts; each takes one row of every `count`.
fn split_partitions(data: &[u8], count: usize) -> Result<Vec<BoolDecoder<'_>>, Error> {
    let (sizes, mut data) = data
        .split_at_checked(3 * (count - 1))
        .ok_or_else(|| damaged("the WebP image is cut"))?;
    let mut partitions = Vec::with_capacity(count);
    for size in sizes.as_chunks::<3>().0 {
        let size = u32::from_le_bytes([size[0], size[1], size[2], 0]) as usize;
        let (partition, rest) = data
            .split_at_checked(size)
            .ok_or_else(|| damaged("the WebP image is cut"))?;
        partitions.push(BoolDecoder::new(partition));
        data = rest;
    }
    partitions.push(BoolDecoder::new(data));
    Ok(partitions)
}

/// What the macroblock below needs to know about a column.
#[derive(Clone, Copy)]
struct Above {
    luma: [u8; 16],
    blue: [u8; 8],
    red: [u8; 8],
    modes: [u8; 4],
    filled: Filled,
}

/// Which blocks on an edge have coefficients, as ones.
#[derive(Clone, Copy, Default)]
struct Filled {
    luma: [u8; 4],
    /// Two of the first chroma plane and two of the second.
    chroma: [u8; 4],
    walsh: u8,
}

/// How the luma of a macroblock is predicted.
enum Luma {
    Whole(Mode),
    Small([u8; 16]),
}

/// Coefficients of the 16 luma and 8 chroma blocks of a macroblock.
struct Residual {
    /// The numbers of the file, to multiply by the steps.
    values: [[i16; 16]; 24],
    luma: Steps,
    chroma: Steps,
    kinds: [Kind; 24],
}

/// Which coefficients of a block are not zero.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Kind {
    Empty,
    First,
    Several,
}

struct Decoder<'a> {
    header: Header,
    modes: BoolDecoder<'a>,
    partitions: Vec<BoolDecoder<'a>>,
    width: usize,
    height: usize,
    columns: usize,
    above: Vec<Above>,
    residual: Residual,
}

impl<'a> Decoder<'a> {
    fn new(
        header: Header,
        modes: BoolDecoder<'a>,
        partitions: Vec<BoolDecoder<'a>>,
        width: usize,
        height: usize,
    ) -> Self {
        let columns = width.div_ceil(16);
        Self {
            header,
            modes,
            partitions,
            width,
            height,
            columns,
            above: vec![
                Above {
                    luma: [127; 16],
                    blue: [127; 8],
                    red: [127; 8],
                    modes: [small::AVERAGE; 4],
                    filled: Filled::default(),
                };
                columns
            ],
            residual: Residual {
                values: [[0; 16]; 24],
                luma: Steps::default(),
                chroma: Steps::default(),
                kinds: [Kind::Empty; 24],
            },
        }
    }

    fn run_best(mut self, output: &mut [[u8; 4]]) -> Result<(), Error> {
        let mut finisher = Finisher::new(&self, output);
        if self.width * self.height >= LARGE && self.run_with_helper(&mut finisher)? {
            return Ok(());
        }
        let mut band = Band::new(self.columns);
        for row in 0..self.height.div_ceil(16) {
            self.decode_best(row, &mut band)?;
            finisher.finish_best(&band);
        }
        Ok(())
    }

    /// Decodes the rows here while another thread finishes them. Returns false, with
    /// nothing done, if the system does not give one.
    fn run_with_helper(&mut self, finisher: &mut Finisher) -> Result<bool, Error> {
        let (send, ready) = mpsc::sync_channel::<Band>(BANDS_WAITING);
        let (give_back, free) = mpsc::channel();
        for _ in 0..=BANDS_WAITING {
            // The other end is still here.
            let _ = give_back.send(Band::new(self.columns));
        }
        // Moved, as the other thread ends when there is no one to send it more.
        thread::scope(move |scope| {
            let send = send;
            let finish = move || {
                for band in ready {
                    finisher.finish_best(&band);
                    let _ = give_back.send(band);
                }
            };
            let helper = thread::Builder::new().stack_size(256 << 10);
            if helper.spawn_scoped(scope, finish).is_err() {
                return Ok(false);
            }
            for row in 0..self.height.div_ceil(16) {
                // They only fail if the other thread has failed, and then so does this.
                let Ok(mut band) = free.recv() else { break };
                self.decode_best(row, &mut band)?;
                if send.send(band).is_err() {
                    break;
                }
            }
            Ok(true)
        })
    }

    /// Uses the best vector instructions that this processor has.
    fn decode_best(&mut self, row: usize, band: &mut Band) -> Result<(), Error> {
        dispatch!(Level::new(), simd => self.decode_row(simd, row, band));
        let partition = &self.partitions[row % self.partitions.len()];
        if self.modes.is_exhausted() || partition.is_exhausted() {
            return Err(damaged("the WebP image is cut"));
        }
        Ok(())
    }

    #[inline(always)]
    fn decode_row<S: Simd>(&mut self, simd: S, row: usize, band: &mut Band) {
        band.row = row;
        let count = self.partitions.len();
        let mut tokens = self.partitions[row % count];
        let mut modes = self.modes;
        let mut left_modes = [small::AVERAGE; 4];
        let mut left_filled = Filled::default();
        let mut areas = Areas::new(row);
        for column in 0..self.columns {
            let above = &mut self.above[column];
            let segment = match self.header.segment_map {
                Some([first, low, high]) => {
                    if modes.read(first) {
                        2 + usize::from(modes.read(high))
                    } else {
                        usize::from(modes.read(low))
                    }
                }
                None => 0,
            };
            let segment = &self.header.segments[segment];
            let is_skipped = self.header.skip.is_some_and(|skip| modes.read(skip));
            let luma = read_luma_mode(simd, &mut modes, &mut above.modes, &mut left_modes);
            let chroma = read_chroma_mode(&mut modes);
            let is_small = matches!(luma, Luma::Small(_));

            let mut has_residual = false;
            if is_skipped {
                // The block of first coefficients keeps its state when this
                // macroblock does not have one.
                for filled in [&mut above.filled, &mut left_filled] {
                    filled.luma = [0; 4];
                    filled.chroma = [0; 4];
                    if !is_small {
                        filled.walsh = 0;
                    }
                }
            } else {
                has_residual = self.residual.read(
                    simd,
                    &mut tokens,
                    &self.header.tokens,
                    segment,
                    is_small,
                    [&mut above.filled, &mut left_filled],
                );
            }
            band.filters[column] = segment.filter[usize::from(is_small)]
                .map(|strength| (strength, is_small || has_residual));

            let residual = has_residual.then_some(&mut self.residual);
            areas.draw(
                simd,
                &mut self.above,
                column,
                row,
                (&luma, chroma),
                residual,
            );
            band.store(&areas, column);
        }
        self.partitions[row % count] = tokens;
        self.modes = modes;
    }
}

fn read_luma_mode<S: Simd>(
    simd: S,
    bits: &mut BoolDecoder,
    above: &mut [u8; 4],
    left: &mut [u8; 4],
) -> Luma {
    simd.vectorize(
        #[inline(always)]
        || {
            let mut local = *bits;
            let mode = read_luma_mode_in(&mut local, above, left);
            *bits = local;
            mode
        },
    )
}

#[inline(always)]
fn read_luma_mode_in(bits: &mut BoolDecoder, above: &mut [u8; 4], left: &mut [u8; 4]) -> Luma {
    if bits.read(145) {
        let (mode, small) = if bits.read(156) {
            if bits.read(128) {
                (Mode::Gradient, small::GRADIENT)
            } else {
                (Mode::Horizontal, small::HORIZONTAL)
            }
        } else if bits.read(163) {
            (Mode::Vertical, small::VERTICAL)
        } else {
            (Mode::Average, small::AVERAGE)
        };
        *above = [small; 4];
        *left = [small; 4];
        return Luma::Whole(mode);
    }
    let mut modes = [0; 16];
    for (row, left) in modes.as_chunks_mut::<4>().0.iter_mut().zip(left) {
        for (mode, above) in row.iter_mut().zip(above.iter_mut()) {
            *mode = read_small_mode(
                bits,
                &MODE_PROBABILITIES[usize::from(*above)][usize::from(*left)],
            );
            *above = *mode;
            *left = *mode;
        }
    }
    Luma::Small(modes)
}

#[inline(always)]
fn read_small_mode(bits: &mut BoolDecoder, p: &[u8; 9]) -> u8 {
    // At most seven answers.
    bits.refill();
    if !bits.read_ready(p[0]) {
        small::AVERAGE
    } else if !bits.read_ready(p[1]) {
        small::GRADIENT
    } else if !bits.read_ready(p[2]) {
        small::VERTICAL
    } else if !bits.read_ready(p[3]) {
        if !bits.read_ready(p[4]) {
            small::HORIZONTAL
        } else if !bits.read_ready(p[5]) {
            small::RIGHT_DOWN
        } else {
            small::VERTICAL_RIGHT
        }
    } else if !bits.read_ready(p[6]) {
        small::LEFT_DOWN
    } else if !bits.read_ready(p[7]) {
        small::VERTICAL_LEFT
    } else if !bits.read_ready(p[8]) {
        small::HORIZONTAL_DOWN
    } else {
        small::HORIZONTAL_UP
    }
}

#[inline(always)]
fn read_chroma_mode(bits: &mut BoolDecoder) -> Mode {
    if !bits.read(142) {
        Mode::Average
    } else if !bits.read(114) {
        Mode::Vertical
    } else if !bits.read(183) {
        Mode::Horizontal
    } else {
        Mode::Gradient
    }
}

impl Residual {
    /// Reads the coefficients of a macroblock and returns if any is not zero.
    /// The values must be zero before.
    fn read<S: Simd>(
        &mut self,
        simd: S,
        bits: &mut BoolDecoder,
        probabilities: &TokenProbabilities,
        segment: &Segment,
        is_small: bool,
        [above, left]: [&mut Filled; 2],
    ) -> bool {
        simd.vectorize(
            #[inline(always)]
            || {
                // A local copy can live in registers.
                let mut local = *bits;
                let any =
                    self.read_blocks(&mut local, probabilities, segment, is_small, [above, left]);
                *bits = local;
                any
            },
        )
    }

    #[inline(always)]
    fn read_blocks(
        &mut self,
        bits: &mut BoolDecoder,
        probabilities: &TokenProbabilities,
        segment: &Segment,
        is_small: bool,
        [above, left]: [&mut Filled; 2],
    ) -> bool {
        self.luma = segment.luma;
        self.chroma = segment.chroma;
        let (first, luma) = if is_small {
            (0, &probabilities[3])
        } else {
            let mut block = [0; 16];
            let context = above.walsh + left.walsh;
            let walsh = &probabilities[1];
            let end = read_tokens(bits, walsh, context, 0, &mut block);
            above.walsh = u8::from(end > 0);
            left.walsh = above.walsh;
            if end > 0 {
                let steps = segment.walsh;
                block[0] = block[0].wrapping_mul(steps.first as i16);
                for value in &mut block[1..] {
                    *value = value.wrapping_mul(steps.rest as i16);
                }
                let firsts = predict::inverse_walsh(&block);
                for (block, first) in self.values.iter_mut().zip(firsts) {
                    block[0] = first;
                }
            }
            // The transform already gives the final first coefficients.
            self.luma.first = 1;
            (1, &probabilities[0])
        };
        let mut any = false;
        let (luma_blocks, chroma_blocks) = self.values.split_at_mut(16);
        let (luma_kinds, chroma_kinds) = self.kinds.split_at_mut(16);
        for (i, (block, kind)) in luma_blocks.iter_mut().zip(luma_kinds).enumerate() {
            let (above, left) = (&mut above.luma[i % 4], &mut left.luma[i / 4]);
            let end = read_tokens(bits, luma, *above + *left, first, block);
            *above = u8::from(end > first);
            *left = *above;
            *kind = Kind::new(end, block[0].wrapping_mul(self.luma.first as i16));
            any |= *kind != Kind::Empty;
        }
        for (i, (block, kind)) in chroma_blocks.iter_mut().zip(chroma_kinds).enumerate() {
            let plane = i / 4 * 2;
            let above = &mut above.chroma[plane + i % 2];
            let left = &mut left.chroma[plane + i / 2 % 2];
            let context = *above + *left;
            let end = read_tokens(bits, &probabilities[2], context, 0, block);
            *above = u8::from(end > 0);
            *left = *above;
            *kind = Kind::new(end, block[0].wrapping_mul(self.chroma.first as i16));
            any |= *kind != Kind::Empty;
        }
        any
    }
}

impl Kind {
    /// `end` is the position after the last coefficient.
    fn new(end: usize, first: i16) -> Self {
        if end > 1 {
            Self::Several
        } else if first != 0 {
            Self::First
        } else {
            Self::Empty
        }
    }
}

/// Reads the coefficients of a block from the position `at` and returns the
/// position after the last one.
#[inline(always)]
fn read_tokens(
    bits: &mut BoolDecoder,
    probabilities: &[[[u8; 11]; 3]; 8],
    context: u8,
    mut at: usize,
    block: &mut [i16; 16],
) -> usize {
    let mut p = &probabilities[usize::from(BANDS[at] & 7)][usize::from(context.min(2))];
    while at < 16 {
        bits.refill();
        if !bits.read_ready(p[0]) {
            return at;
        }
        while !bits.read_ready(p[1]) {
            at += 1;
            if at == 16 {
                return 16;
            }
            p = &probabilities[usize::from(BANDS[at] & 7)][0];
            bits.refill();
        }
        let next = &probabilities[usize::from(BANDS[at + 1] & 7)];
        let value = if !bits.read_ready(p[2]) {
            p = &next[1];
            1
        } else {
            let value = read_large(bits, p);
            p = &next[2];
            value
        };
        let value = bits.sign_ready(value);
        block[usize::from(ZIGZAG[at] & 15)] = value as i16;
        at += 1;
    }
    16
}

/// Reads a coefficient of two or more.
#[inline(always)]
fn read_large(bits: &mut BoolDecoder, p: &[u8; 11]) -> i32 {
    let (base, extra): (i32, &[u8]) = if !bits.read_ready(p[3]) {
        if !bits.read_ready(p[4]) {
            return 2;
        }
        return 3 + i32::from(bits.read_ready(p[5]));
    } else if !bits.read_ready(p[6]) {
        if !bits.read_ready(p[7]) {
            (5, &[159])
        } else {
            (7, &[165, 145])
        }
    } else if !bits.read_ready(p[8]) {
        if !bits.read_ready(p[9]) {
            (11, &[173, 148, 140])
        } else {
            (19, &[176, 155, 140, 135])
        }
    } else if !bits.read_ready(p[10]) {
        (35, &[180, 157, 141, 134, 130])
    } else {
        (67, &[254, 254, 243, 230, 196, 177, 153, 140, 133, 130, 129])
    };
    // Up to eleven answers and the sign, but with these probabilities they use
    // 39 bits at most.
    bits.refill();
    base + extra
        .iter()
        .fold(0, |value, &p| 2 * value + i32::from(bits.read_ready(p)))
}

/// The macroblock being drawn, not filtered yet, one area for each plane.
struct Areas {
    luma: Area,
    blue: Area,
    red: Area,
}

impl Areas {
    /// Ready for the first macroblock of a row. What is outside of the image
    /// counts as 127 above and 129 on the left.
    fn new(row: usize) -> Self {
        let mut area = [129; STRIDE * 17];
        if row == 0 {
            area[..STRIDE].fill(127);
        }
        Self {
            luma: area,
            blue: area,
            red: area,
        }
    }

    #[inline(always)]
    fn draw<S: Simd>(
        &mut self,
        simd: S,
        above: &mut [Above],
        column: usize,
        row: usize,
        (luma, chroma): (&Luma, Mode),
        residual: Option<&mut Residual>,
    ) {
        let (has_above, has_left) = (row > 0, column > 0);
        if has_left {
            shift_left_edge::<16>(&mut self.luma);
            shift_left_edge::<8>(&mut self.blue);
            shift_left_edge::<8>(&mut self.red);
        }
        // The small blocks also use four pixels above on the right.
        let right = match above.get(column + 1) {
            Some(next) => next.luma[..4].try_into().unwrap_or([127; 4]),
            None if has_above => [above[column].luma[15]; 4],
            None => [127; 4],
        };
        let above = &mut above[column];
        self.luma[1..17].copy_from_slice(&above.luma);
        self.blue[1..9].copy_from_slice(&above.blue);
        self.red[1..9].copy_from_slice(&above.red);

        let mut empty = None;
        let residual = match residual {
            Some(residual) => residual,
            None => empty.insert(Residual {
                values: [[0; 16]; 24],
                luma: Steps::default(),
                chroma: Steps::default(),
                kinds: [Kind::Empty; 24],
            }),
        };
        let luma_steps = residual.luma.all(simd);
        let chroma_steps = residual.chroma.all(simd);
        let blocks = residual.values.iter_mut().zip(&residual.kinds);
        let mut blocks = blocks.map(|(values, &kind)| (values, kind));

        match luma {
            Luma::Whole(mode) => {
                predict::predict::<16>(&mut self.luma, *mode, has_above, has_left);
                for (i, (values, kind)) in blocks.by_ref().take(16).enumerate() {
                    add_block(
                        luma_steps,
                        &mut self.luma,
                        block_at(i % 4, i / 4),
                        values,
                        kind,
                    );
                }
            }
            Luma::Small(modes) => {
                for y in [0, 4, 8, 12] {
                    self.luma[y * STRIDE + 17..][..4].copy_from_slice(&right);
                }
                for (i, (values, kind)) in blocks.by_ref().take(16).enumerate() {
                    let at = block_at(i % 4, i / 4);
                    let block = predict::predict_small(simd, &self.luma, at, modes[i]);
                    for (y, line) in block.iter().enumerate() {
                        self.luma[at + y * STRIDE..][..4].copy_from_slice(&line.to_le_bytes());
                    }
                    add_block(luma_steps, &mut self.luma, at, values, kind);
                }
            }
        }
        for area in [&mut self.blue, &mut self.red] {
            predict::predict::<8>(area, chroma, has_above, has_left);
            for (i, (values, kind)) in blocks.by_ref().take(4).enumerate() {
                add_block(chroma_steps, area, block_at(i % 2, i / 2), values, kind);
            }
        }

        above
            .luma
            .copy_from_slice(&self.luma[16 * STRIDE + 1..][..16]);
        above
            .blue
            .copy_from_slice(&self.blue[8 * STRIDE + 1..][..8]);
        above.red.copy_from_slice(&self.red[8 * STRIDE + 1..][..8]);
    }
}

/// The first pixel of a 4x4 block in an area.
#[inline(always)]
fn block_at(x: usize, y: usize) -> usize {
    (1 + y * 4) * STRIDE + 1 + x * 4
}

/// Turns the right edge of a macroblock into the left edge of the next one.
#[inline(always)]
fn shift_left_edge<const N: usize>(area: &mut Area) {
    for row in area.as_chunks_mut::<STRIDE>().0 {
        row[0] = row[N];
    }
}

/// Multiplies the coefficients by the steps, adds them to the prediction and
/// clears them.
#[inline(always)]
fn add_block<S: Simd>(
    steps: [i16x8<S>; 2],
    area: &mut Area,
    at: usize,
    values: &mut [i16; 16],
    kind: Kind,
) {
    match kind {
        Kind::Empty => return,
        Kind::First => predict::add_flat(steps, area, at, values[0]),
        Kind::Several => predict::add(area, at, predict::inverse_transform(steps, values)),
    }
    *values = [0; 16];
}

/// A row of macroblocks of each plane, not filtered yet.
struct Band {
    row: usize,
    luma: Vec<u8>,
    blue: Vec<u8>,
    red: Vec<u8>,
    stride: usize,
    /// The filter for each macroblock, and whether it includes the edges inside.
    filters: Vec<Option<(Strength, bool)>>,
}

impl Band {
    fn new(columns: usize) -> Self {
        let stride = columns * 16;
        Self {
            row: 0,
            luma: vec![0; stride * 16],
            blue: vec![0; stride * 4],
            red: vec![0; stride * 4],
            stride,
            filters: vec![None; columns],
        }
    }

    #[inline(always)]
    fn store(&mut self, areas: &Areas, column: usize) {
        copy_area::<16>(&areas.luma, &mut self.luma, self.stride, column);
        copy_area::<8>(&areas.blue, &mut self.blue, self.stride / 2, column);
        copy_area::<8>(&areas.red, &mut self.red, self.stride / 2, column);
    }
}

/// Filters the rows and converts them to the colors of the output, in order.
struct Finisher<'a> {
    window: Window,
    converter: Converter,
    lines: Enumerate<ChunksExactMut<'a, [u8; 4]>>,
    height: usize,
    is_simple: bool,
}

impl<'a> Finisher<'a> {
    fn new(decoder: &Decoder, output: &'a mut [[u8; 4]]) -> Self {
        Self {
            window: Window::new(decoder.columns),
            converter: Converter::default(),
            lines: output.chunks_exact_mut(decoder.width).enumerate(),
            height: decoder.height,
            is_simple: decoder.header.simple_filter,
        }
    }

    fn finish_best(&mut self, band: &Band) {
        dispatch!(Level::new(), simd => self.finish(simd, band));
    }

    #[inline(always)]
    fn finish<S: Simd>(&mut self, simd: S, band: &Band) {
        let row = band.row;
        self.window.advance(band);
        self.window.filter(simd, &band.filters, self.is_simple, row);
        // The next row can still change the last 8 lines of luma and 4 of
        // chroma, which the smoothing of the chroma needs too.
        let ready = if row + 1 == self.height.div_ceil(16) {
            self.height
        } else {
            row * 16 + 7
        };
        while self.lines.len() > self.height - ready {
            let Some((y, line)) = self.lines.next() else {
                break;
            };
            let converter = &mut self.converter;
            self.window
                .convert(simd, converter, y, row, self.height, line);
        }
    }
}

/// The last two rows of macroblocks of each plane, to filter and convert them.
struct Window {
    luma: Vec<u8>,
    blue: Vec<u8>,
    red: Vec<u8>,
    stride: usize,
}

impl Window {
    fn new(columns: usize) -> Self {
        let stride = columns * 16;
        Self {
            luma: vec![0; stride * 32],
            blue: vec![0; stride * 8],
            red: vec![0; stride * 8],
            stride,
        }
    }

    /// Moves the second row to the first, and puts another there.
    fn advance(&mut self, band: &Band) {
        for (plane, new) in [
            (&mut self.luma, &band.luma),
            (&mut self.blue, &band.blue),
            (&mut self.red, &band.red),
        ] {
            let half = plane.len() / 2;
            plane.copy_within(half.., 0);
            plane[half..].copy_from_slice(new);
        }
    }

    /// Converts the line `y` of the image, when `row` is the second row.
    #[inline(always)]
    fn convert<S: Simd>(
        &self,
        simd: S,
        converter: &mut Converter,
        y: usize,
        row: usize,
        height: usize,
        output: &mut [[u8; 4]],
    ) {
        // The window starts at the row before, even if there is none.
        let luma = &self.luma[(y + 16 - row * 16) * self.stride..][..self.stride];
        let near = y / 2;
        let far = if y.is_multiple_of(2) {
            near.saturating_sub(1)
        } else {
            (near + 1).min(height.div_ceil(2) - 1)
        };
        let half = self.stride / 2;
        let line = |y: usize| (y + 8 - row * 8) * half..;
        let (near, far) = (line(near), line(far));
        converter.convert(
            simd,
            luma,
            (&self.blue[near.clone()], &self.blue[far.clone()]),
            (&self.red[near], &self.red[far]),
            output,
        );
    }

    /// Filters the second row, which also changes the end of the first.
    #[inline(always)]
    fn filter<S: Simd>(
        &mut self,
        simd: S,
        filters: &[Option<(Strength, bool)>],
        is_simple: bool,
        row: usize,
    ) {
        for (column, filter) in filters.iter().enumerate() {
            let Some((strength, inside)) = *filter else {
                continue;
            };
            let at = 16 * self.stride + column * 16;
            if is_simple {
                self.filter_simple(simd, at, strength, inside, column > 0, row > 0);
            } else {
                self.filter_luma(simd, at, strength, inside, column > 0, row > 0);
                let at = 4 * self.stride + column * 8;
                self.filter_chroma(simd, at, strength, inside, column > 0, row > 0);
            }
        }
    }

    #[inline(always)]
    fn filter_simple<S: Simd>(
        &mut self,
        simd: S,
        at: usize,
        strength: Strength,
        inside: bool,
        left: bool,
        above: bool,
    ) {
        let stride = self.stride;
        for x in [0, 4, 8, 12] {
            if if x == 0 { left } else { inside } {
                let limit = if x == 0 {
                    strength.outer
                } else {
                    strength.inner
                };
                let start = at + x - 2;
                let mut lines = load_4_columns(simd, &self.luma, start, stride);
                filter::simple(&mut lines, limit);
                store_4_columns(lines, &mut self.luma, start, stride);
            }
        }
        for y in [0, 4, 8, 12] {
            if if y == 0 { above } else { inside } {
                let limit = if y == 0 {
                    strength.outer
                } else {
                    strength.inner
                };
                let start = at + y * stride - 2 * stride;
                let mut lines = [u8x16::splat(simd, 0); 4];
                load_rows(&mut lines, &self.luma, start, stride);
                filter::simple(&mut lines, limit);
                store_rows(&lines[1..3], &mut self.luma, start + stride, stride);
            }
        }
    }

    #[inline(always)]
    fn filter_luma<S: Simd>(
        &mut self,
        simd: S,
        at: usize,
        strength: Strength,
        inside: bool,
        left: bool,
        above: bool,
    ) {
        let stride = self.stride;
        let zero = u8x16::splat(simd, 0);
        if !inside {
            if left {
                let rows = |i: usize| load(&self.luma, at - 4 + i * stride);
                let mut lines = from_rows(simd, rows);
                filter::outer(&mut lines, strength);
                for (i, row) in into_rows(lines).iter().enumerate() {
                    store(&mut self.luma, at - 4 + i * stride, row);
                }
            }
            if above {
                let start = at - 4 * stride;
                let mut lines = [zero; 8];
                load_rows(&mut lines, &self.luma, start, stride);
                filter::outer(&mut lines, strength);
                store_rows(&lines[1..7], &mut self.luma, start + stride, stride);
            }
            return;
        }

        // The whole macroblock as columns, after four of the one before.
        let mut lines = [zero; 20];
        load_rows(&mut lines[4..], &self.luma, at, stride);
        turn_16_lines(&mut lines);
        if left {
            let before = load_4_columns(simd, &self.luma, at - 4, stride);
            lines[..4].copy_from_slice(&before);
        }
        filter_20_lines(&mut lines, strength, left);
        if left {
            let [a, b, c, d, ..] = lines;
            store_4_columns([a, b, c, d], &mut self.luma, at - 4, stride);
        }
        // And now as rows, after four of the one above.
        turn_16_lines(&mut lines);
        if above {
            load_rows(&mut lines[..4], &self.luma, at - 4 * stride, stride);
        }
        filter_20_lines(&mut lines, strength, above);
        if above {
            store_rows(&lines[1..4], &mut self.luma, at - 3 * stride, stride);
        }
        store_rows(&lines[4..], &mut self.luma, at, stride);
    }

    /// Filters both planes of chroma at once, eight pixels of each.
    #[inline(always)]
    fn filter_chroma<S: Simd>(
        &mut self,
        simd: S,
        at: usize,
        strength: Strength,
        inside: bool,
        left: bool,
        above: bool,
    ) {
        let stride = self.stride / 2;
        for x in [0, 4] {
            if if x == 0 { left } else { inside } {
                let start = at + x - 4;
                let mut lines = from_rows(simd, |i| {
                    let plane = if i < 8 { &self.blue } else { &self.red };
                    load(plane, start + i % 8 * stride)
                });
                if x == 0 {
                    filter::outer(&mut lines, strength);
                } else {
                    filter::inner(&mut lines, strength);
                }
                let rows = into_rows(lines);
                for y in 0..8 {
                    store(&mut self.blue, start + y * stride, &rows[y]);
                    store(&mut self.red, start + y * stride, &rows[y + 8]);
                }
            }
        }
        for y in [0, 4] {
            if if y == 0 { above } else { inside } {
                let start = at + y * stride - 4 * stride;
                let mut lines = [u8x16::splat(simd, 0); 8];
                for (i, line) in lines.iter_mut().enumerate() {
                    let at = start + i * stride;
                    *line = join(simd, load(&self.blue, at), load(&self.red, at));
                }
                if y == 0 {
                    filter::outer(&mut lines, strength);
                } else {
                    filter::inner(&mut lines, strength);
                }
                for (i, line) in lines.iter().enumerate().take(7).skip(1) {
                    let [blue, red] = split(*line);
                    store(&mut self.blue, start + i * stride, &blue);
                    store(&mut self.red, start + i * stride, &red);
                }
            }
        }
    }
}

/// Filters the edge after the first four lines, if `first`, and the three
/// inside the macroblock that the other 16 lines make.
#[inline(always)]
fn filter_20_lines<S: Simd>(lines: &mut [u8x16<S>; 20], strength: Strength, first: bool) {
    for start in [0, 4, 8, 12] {
        let Some(lines) = lines[start..].first_chunk_mut::<8>() else {
            return;
        };
        if start > 0 {
            filter::inner(lines, strength);
        } else if first {
            filter::outer(lines, strength);
        }
    }
}

/// Swaps rows and columns of the last 16 lines.
#[inline(always)]
fn turn_16_lines<S: Simd>(lines: &mut [u8x16<S>; 20]) {
    if let Some(lines) = lines.last_chunk_mut::<16>() {
        for _ in 0..4 {
            *lines = filter::shuffle(*lines);
        }
    }
}

/// Makes lines from the columns of 16 rows of 8 pixels.
#[inline(always)]
fn from_rows<S: Simd>(simd: S, row: impl Fn(usize) -> [u8; 8]) -> [u8x16<S>; 8] {
    let mut lines = [u8x16::splat(simd, 0); 8];
    for (i, line) in lines.iter_mut().enumerate() {
        *line = join(simd, row(2 * i), row(2 * i + 1));
    }
    for _ in 0..4 {
        lines = filter::shuffle(lines);
    }
    lines
}

/// The opposite of [`from_rows`].
#[inline(always)]
fn into_rows<S: Simd>(mut lines: [u8x16<S>; 8]) -> [[u8; 8]; 16] {
    for _ in 0..3 {
        lines = filter::shuffle(lines);
    }
    let mut rows = [[0; 8]; 16];
    for (rows, line) in rows.as_chunks_mut::<2>().0.iter_mut().zip(lines) {
        *rows = split(line);
    }
    rows
}

/// Makes lines from four columns of a plane.
#[inline(always)]
fn load_4_columns<S: Simd>(simd: S, plane: &[u8], at: usize, stride: usize) -> [u8x16<S>; 4] {
    let mut lines = [u8x16::splat(simd, 0); 4];
    for (i, line) in lines.iter_mut().enumerate() {
        let row = |y: usize| u32::from_le_bytes(load(plane, at + (4 * i + y) * stride));
        let half = |y: usize| u64::from(row(y)) | (u64::from(row(y + 1)) << 32);
        *line = join(simd, half(0).to_le_bytes(), half(2).to_le_bytes());
    }
    for _ in 0..4 {
        lines = filter::shuffle(lines);
    }
    lines
}

#[inline(always)]
fn store_4_columns<S: Simd>(mut lines: [u8x16<S>; 4], plane: &mut [u8], at: usize, stride: usize) {
    for _ in 0..2 {
        lines = filter::shuffle(lines);
    }
    for (i, line) in lines.into_iter().enumerate() {
        let rows = line.to_array();
        for (y, row) in rows.as_chunks::<4>().0.iter().enumerate() {
            store(plane, at + (4 * i + y) * stride, row);
        }
    }
}

#[inline(always)]
fn load_rows<S: Simd>(lines: &mut [u8x16<S>], plane: &[u8], at: usize, stride: usize) {
    for (i, line) in lines.iter_mut().enumerate() {
        *line = u8x16::load_array(line.simd, load(plane, at + i * stride));
    }
}

#[inline(always)]
fn store_rows<S: Simd>(lines: &[u8x16<S>], plane: &mut [u8], at: usize, stride: usize) {
    for (i, line) in lines.iter().enumerate() {
        store(plane, at + i * stride, &line.to_array());
    }
}

#[inline(always)]
fn join<S: Simd>(simd: S, low: [u8; 8], high: [u8; 8]) -> u8x16<S> {
    let mut line = [0; 16];
    line[..8].copy_from_slice(&low);
    line[8..].copy_from_slice(&high);
    u8x16::load_array(simd, line)
}

#[inline(always)]
fn split<S: Simd>(line: u8x16<S>) -> [[u8; 8]; 2] {
    let line = line.to_array();
    [load(&line, 0), load(&line, 8)]
}

#[inline(always)]
fn copy_area<const N: usize>(area: &Area, plane: &mut [u8], stride: usize, column: usize) {
    let rows = area.as_chunks::<STRIDE>().0.iter().skip(1).take(N);
    for (from, to) in rows.zip(plane[column * N..].chunks_mut(stride)) {
        to[..N].copy_from_slice(&from[1..=N]);
    }
}

#[inline(always)]
fn load<const N: usize>(plane: &[u8], at: usize) -> [u8; N] {
    let mut line = [0; N];
    line.copy_from_slice(&plane[at..][..N]);
    line
}

#[inline(always)]
fn store<const N: usize>(plane: &mut [u8], at: usize, line: &[u8; N]) {
    plane[at..][..N].copy_from_slice(line);
}
