// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! Lossless images, VP8L (RFC 9649, section 3).

use fearless_simd::{Level, Simd, dispatch, i16x8, prelude::*, u8x16, u16x8};

use super::damaged;
use crate::Error;

/// Red, green, blue and alpha.
type Pixel = [u8; 4];

/// The most entries that the prefix codes of an image may take. Real images
/// need a small part; a hostile one could ask for hundreds of megabytes.
const MAX_ENTRIES: usize = 8 << 20;

/// The size of the image, from its first five bytes.
pub fn dimensions(data: &[u8]) -> Result<(u32, u32), Error> {
    let Some(&[0x2f, a, b, c, d]) = data.first_chunk::<5>() else {
        return Err(damaged("the WebP image has no valid header"));
    };
    let bits = u32::from_le_bytes([a, b, c, d]);
    if bits >> 29 != 0 {
        return Err(damaged("the WebP image has an unknown version"));
    }
    Ok(((bits & 0x3fff) + 1, ((bits >> 14) & 0x3fff) + 1))
}

/// Decodes an image to RGBA.
pub fn decode(data: &[u8]) -> Result<Vec<Pixel>, Error> {
    let (width, height) = dimensions(data)?;
    decode_stream(&data[5..], width as usize, height as usize)
}

/// Decodes an image without header, as the transparency of a lossy one.
pub fn decode_stream(data: &[u8], width: usize, height: usize) -> Result<Vec<Pixel>, Error> {
    // Uses the best vector instructions that this processor has.
    dispatch!(Level::new(), simd => decode_with(simd, data, width, height))
}

fn decode_with<S: Simd>(
    simd: S,
    data: &[u8],
    width: usize,
    height: usize,
) -> Result<Vec<Pixel>, Error> {
    let mut bits = BitReader::new(data);
    let mut transforms = Vec::new();
    let mut packed_width = width;
    while bits.flag() {
        let transform = Transform::read(simd, &mut bits, &mut packed_width, height)?;
        let kind = std::mem::discriminant(&transform);
        if transforms.iter().any(|t| std::mem::discriminant(t) == kind) {
            return Err(damaged("a WebP transform is repeated"));
        }
        transforms.push(transform);
    }
    // Room for the whole image, even if its pixels come packed.
    let mut image = vec![[0; 4]; width * height];
    read_pixels(
        simd,
        &mut bits,
        packed_width,
        height,
        true,
        &mut image[..packed_width * height],
    )?;
    for transform in transforms.iter().rev() {
        if matches!(transform, Transform::Palette { .. }) {
            packed_width = width;
        }
        simd.vectorize(
            #[inline(always)]
            || transform.undo(simd, &mut image, packed_width, height),
        );
    }
    Ok(image)
}

/// Reads numbers from the lowest bit of each byte to the highest.
#[derive(Clone, Copy)]
struct BitReader<'a> {
    data: &'a [u8],
    value: u64,
    /// How many bits of `value` are ready.
    ready: u32,
    /// Zeros supplied after the end of the data, in bits.
    missing: u32,
}

impl<'a> BitReader<'a> {
    fn new(data: &'a [u8]) -> Self {
        Self {
            data,
            value: 0,
            ready: 0,
            missing: 0,
        }
    }

    /// Whether some of the bits used were not in the data.
    fn is_exhausted(&self) -> bool {
        self.missing > self.ready
    }

    /// Makes 56 bits or more ready.
    #[inline(always)]
    fn refill(&mut self) {
        if let Some(bytes) = self.data.first_chunk::<8>() {
            self.value |= u64::from_le_bytes(*bytes) << self.ready;
            let used = (63 - self.ready) / 8;
            self.data = &self.data[used as usize..];
            self.ready += used * 8;
        } else {
            *self = self.refilled_slowly();
        }
    }

    /// The same byte by byte. It works by value to keep the state in registers.
    #[cold]
    #[inline(never)]
    fn refilled_slowly(mut self) -> Self {
        while self.ready < 56 {
            if let Some((byte, rest)) = self.data.split_first() {
                self.value |= u64::from(*byte) << self.ready;
                self.data = rest;
            } else {
                // Enough to notice it; the bits are zero already.
                self.missing = self.missing.saturating_add(8);
            }
            self.ready += 8;
        }
        self
    }

    #[inline(always)]
    fn skip(&mut self, count: u32) {
        self.value >>= count;
        self.ready -= count;
    }

    /// Reads a number of up to 24 bits.
    #[inline(always)]
    fn number(&mut self, count: u32) -> u32 {
        if self.ready < count {
            self.refill();
        }
        let number = self.value as u32 & ((1 << count) - 1);
        self.skip(count);
        number
    }

    fn flag(&mut self) -> bool {
        self.number(1) != 0
    }

    /// Reads a symbol. There must be 15 bits ready.
    #[inline(always)]
    fn symbol(&mut self, code: Code) -> u16 {
        let entry = code.entries[self.value as usize & code.mask];
        let entry = if entry.more == 0 {
            entry
        } else {
            let index = (self.value >> ROOT_BITS) as usize & ((1 << entry.more) - 1);
            code.entries[usize::from(entry.symbol) + index]
        };
        self.skip(u32::from(entry.length));
        entry.symbol
    }
}

/// Bits that the first table of a prefix code solves at once.
const ROOT_BITS: u32 = 8;

#[derive(Clone, Copy, Default)]
struct Entry {
    /// The symbol, or where the second table starts.
    symbol: u16,
    /// Bits of the whole code.
    length: u8,
    /// Bits for the second table, or zero if this is a symbol.
    more: u8,
}

/// The tables of a prefix code, ready to use.
#[derive(Clone, Copy)]
struct Code<'a> {
    entries: &'a [Entry],
    mask: usize,
}

/// Where the tables of a prefix code are in the list of all of them.
#[derive(Clone, Copy, Default)]
struct Place {
    start: usize,
    end: usize,
    root_bits: u32,
}

impl Place {
    #[inline(always)]
    fn code(self, entries: &[Entry]) -> Code<'_> {
        Code {
            entries: &entries[self.start..self.end],
            mask: (1 << self.root_bits) - 1,
        }
    }
}

/// Adds the tables for the code that has these lengths, one for each symbol.
fn build_code(lengths: &[u8], entries: &mut Vec<Entry>) -> Result<Place, Error> {
    let start = entries.len();
    if start > MAX_ENTRIES {
        return Err(Error::TooLarge);
    }
    let mut counts = [0_usize; 16];
    for &length in lengths {
        counts[usize::from(length)] += 1;
    }
    let used = lengths.len() - counts[0];
    counts[0] = 0;
    if used <= 1 {
        // A single symbol takes no bits.
        let symbol = lengths.iter().position(|&length| length != 0);
        let symbol = symbol.ok_or_else(|| damaged("a WebP prefix code is empty"))?;
        entries.push(Entry {
            symbol: symbol as u16,
            ..Entry::default()
        });
        return Ok(Place {
            start,
            end: start + 1,
            root_bits: 0,
        });
    }
    let total: usize = (1..16).map(|length| counts[length] << (15 - length)).sum();
    if total != 1 << 15 {
        return Err(damaged("a WebP prefix code is not complete"));
    }

    // The symbols by length, and then by number.
    let mut next = [0; 16];
    for length in 1..16 {
        next[length] = next[length - 1] + counts[length - 1];
    }
    let mut sorted = vec![0_u16; used];
    for (symbol, &length) in lengths.iter().enumerate() {
        if length != 0 {
            sorted[next[usize::from(length)]] = symbol as u16;
            next[usize::from(length)] += 1;
        }
    }

    let longest = (1..16)
        .rev()
        .find(|&length| counts[length] > 0)
        .unwrap_or(1) as u32;
    let root_bits = longest.min(ROOT_BITS);
    entries.resize(start + (1 << root_bits), Entry::default());
    let mut sorted = sorted.into_iter();
    let mut code = 0_u32;
    // The second table in use: its start, its bits and the first bits of the
    // codes in it.
    let mut second = (0, 0, u32::MAX);
    for length in 1..=longest {
        for left in (1..=counts[length as usize]).rev() {
            let Some(symbol) = sorted.next() else { break };
            let reversed = (code.reverse_bits() >> (32 - length)) as usize;
            let entry = Entry {
                symbol,
                length: length as u8,
                more: 0,
            };
            if length <= root_bits {
                let table = &mut entries[start..start + (1 << root_bits)];
                for slot in table[reversed..].iter_mut().step_by(1 << length) {
                    *slot = entry;
                }
            } else {
                let prefix = code >> (length - root_bits);
                if prefix != second.2 {
                    let bits = second_table_bits(&counts, length, left);
                    let place = entries.len();
                    entries.resize(place + (1 << bits), Entry::default());
                    entries[start + (reversed & ((1 << root_bits) - 1))] = Entry {
                        symbol: (place - start) as u16,
                        length: 0,
                        more: bits as u8,
                    };
                    second = (place, bits, prefix);
                }
                let (place, bits, _) = second;
                let table = &mut entries[place..place + (1 << bits)];
                let step = 1 << (length - root_bits);
                for slot in table[reversed >> root_bits..].iter_mut().step_by(step) {
                    *slot = entry;
                }
            }
            code += 1;
        }
        code <<= 1;
    }
    Ok(Place {
        start,
        end: entries.len(),
        root_bits,
    })
}

/// The bits of a second table that starts with a code of `length` bits, when
/// there are `left` codes of that length and `counts` of the longer ones.
fn second_table_bits(counts: &[usize; 16], length: u32, left: usize) -> u32 {
    let mut bits = length - ROOT_BITS;
    let mut free = (1 << bits) - left as i64;
    while free > 0 && bits + ROOT_BITS < 15 {
        bits += 1;
        free = free * 2 - counts[(bits + ROOT_BITS) as usize] as i64;
    }
    bits
}

/// Symbols of the first code: values of green and lengths of copies.
const GREEN_SYMBOLS: usize = 256 + 24;

fn read_code(
    bits: &mut BitReader,
    symbols: usize,
    lengths: &mut Vec<u8>,
    entries: &mut Vec<Entry>,
) -> Result<Place, Error> {
    lengths.clear();
    lengths.resize(symbols, 0);
    if bits.flag() {
        let has_two = bits.flag();
        let size = if bits.flag() { 8 } else { 1 };
        let first = bits.number(size);
        let second = if has_two { bits.number(8) } else { first };
        for symbol in [first, second] {
            // As in libwebp: a symbol that this code cannot have is ignored.
            if let Some(length) = lengths.get_mut(symbol as usize) {
                *length = 1;
            }
        }
    } else {
        read_code_lengths(bits, lengths)?;
    }
    if bits.is_exhausted() {
        return Err(damaged("the WebP image is cut"));
    }
    build_code(lengths, entries)
}

/// Reads the lengths of a code, which use another code themselves.
fn read_code_lengths(bits: &mut BitReader, lengths: &mut [u8]) -> Result<(), Error> {
    const ORDER: [usize; 19] = [
        17, 18, 0, 1, 2, 3, 4, 5, 16, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15,
    ];
    let mut code_lengths = [0; 19];
    let count = 4 + bits.number(4) as usize;
    for &symbol in &ORDER[..count] {
        code_lengths[symbol] = bits.number(3) as u8;
    }
    let mut left = lengths.len();
    if bits.flag() {
        let size = 2 + 2 * bits.number(3);
        left = 2 + bits.number(size) as usize;
        if left > lengths.len() {
            return Err(damaged("a WebP prefix code is too long"));
        }
    }
    let mut entries = Vec::with_capacity(1 << 7);
    let code = build_code(&code_lengths, &mut entries)?;
    let code = code.code(&entries);
    let mut at = 0;
    let mut previous = 8;
    while at < lengths.len() && left > 0 {
        left -= 1;
        bits.refill();
        let symbol = bits.symbol(code) as u8;
        let (length, repeat) = match symbol {
            16 => (previous, 3 + bits.number(2)),
            17 => (0, 3 + bits.number(3)),
            18 => (0, 11 + bits.number(7)),
            length => {
                if length != 0 {
                    previous = length;
                }
                (length, 1)
            }
        };
        lengths
            .get_mut(at..at + repeat as usize)
            .ok_or_else(|| damaged("a WebP prefix code is too long"))?
            .fill(length);
        at += repeat as usize;
    }
    Ok(())
}

/// The five codes for a part of the image.
struct Group {
    green: Place,
    red: Place,
    blue: Place,
    alpha: Place,
    distance: Place,
}

/// Reads the pixels of an image. Only the main one can use different codes in
/// each part.
fn read_pixels<S: Simd>(
    simd: S,
    bits: &mut BitReader,
    width: usize,
    height: usize,
    is_main: bool,
    image: &mut [Pixel],
) -> Result<(), Error> {
    let cache_bits = if bits.flag() { bits.number(4) } else { 0 };
    if cache_bits > 11 {
        return Err(damaged("the WebP color cache is too large"));
    }
    let mut cache = vec![[0; 4]; if cache_bits > 0 { 1 << cache_bits } else { 0 }];

    let mut parts = None;
    let mut group_count = 1;
    if is_main && bits.flag() {
        let map = BlockMap::read(simd, bits, width, height)?;
        let group = |pixel: &Pixel| usize::from(u16::from_be_bytes([pixel[0], pixel[1]]));
        group_count = 1 + map.blocks.iter().map(group).max().unwrap_or(0);
        parts = Some(map);
    }

    let mut entries = Vec::new();
    let mut lengths = Vec::new();
    let mut groups = Vec::new();
    for _ in 0..group_count {
        let mut read = |symbols| read_code(bits, symbols, &mut lengths, &mut entries);
        groups.push(Group {
            green: read(GREEN_SYMBOLS + cache.len())?,
            red: read(256)?,
            blue: read(256)?,
            alpha: read(256)?,
            distance: read(40)?,
        });
    }

    let codes = Codes {
        entries: &entries,
        groups: &groups,
        parts: parts.as_ref(),
    };
    simd.vectorize(
        #[inline(always)]
        || {
            // A local copy can live in registers.
            let mut local = *bits;
            let result = codes.read_all(&mut local, width, cache_bits, &mut cache, image);
            *bits = local;
            result
        },
    )
}

/// The codes of an image and where each group of them is used.
struct Codes<'a> {
    entries: &'a [Entry],
    groups: &'a [Group],
    parts: Option<&'a BlockMap>,
}

impl Codes<'_> {
    #[inline(always)]
    fn read_all(
        &self,
        bits: &mut BitReader,
        width: usize,
        cache_bits: u32,
        cache: &mut [Pixel],
        image: &mut [Pixel],
    ) -> Result<(), Error> {
        let mut at = 0;
        // The pixels before this one are in the color cache.
        let mut cached = 0;
        while at < image.len() {
            let (x, y) = (at % width, at / width);
            let (group, end) = match self.parts {
                Some(map) => {
                    let [high, low, ..] = map.at(x, y);
                    let end = at - x + map.end(x).min(width);
                    (usize::from(u16::from_be_bytes([high, low])), end)
                }
                None => (0, image.len()),
            };
            let group = &self.groups[group];
            let places = [
                group.green,
                group.red,
                group.blue,
                group.alpha,
                group.distance,
            ];
            let mut codes = [places[0].code(self.entries); 5];
            for (code, place) in codes.iter_mut().zip(places) {
                *code = place.code(self.entries);
            }
            let [green, red, blue, alpha, distance] = codes;
            // Opaque images have a single alpha, which takes no bits.
            let only_alpha = (group.alpha.root_bits == 0).then(|| alpha.entries[0].symbol as u8);
            while at < end {
                bits.refill();
                let symbol = usize::from(bits.symbol(green));
                if symbol < 256 {
                    let red = bits.symbol(red) as u8;
                    let blue = bits.symbol(blue) as u8;
                    let alpha = only_alpha.unwrap_or_else(|| {
                        bits.refill();
                        bits.symbol(alpha) as u8
                    });
                    image[at] = [red, symbol as u8, blue, alpha];
                    at += 1;
                } else if symbol < GREEN_SYMBOLS {
                    let length = read_value(bits, (symbol - 256) as u32);
                    bits.refill();
                    let prefix = u32::from(bits.symbol(distance));
                    let code = read_value(bits, prefix);
                    let distance = to_distance(code, width);
                    if distance > at || length > image.len() - at {
                        return Err(damaged("the WebP image copies pixels from outside"));
                    }
                    copy(image, at, distance, length);
                    at += length;
                } else {
                    for &pixel in &image[cached..at] {
                        cache[cache_slot(pixel, cache_bits)] = pixel;
                    }
                    cached = at;
                    let pixel = cache.get(symbol - GREEN_SYMBOLS);
                    image[at] = *pixel.ok_or_else(|| damaged("the WebP image is not valid"))?;
                    at += 1;
                }
            }
            if bits.is_exhausted() {
                return Err(damaged("the WebP image is cut"));
            }
        }
        Ok(())
    }
}

fn cache_slot([red, green, blue, alpha]: Pixel, bits: u32) -> usize {
    let color = u32::from_be_bytes([alpha, red, green, blue]);
    (color.wrapping_mul(0x1e35_a7bd) >> (32 - bits)) as usize
}

/// Reads the rest of a length or a distance, after its prefix.
#[inline(always)]
fn read_value(bits: &mut BitReader, prefix: u32) -> usize {
    if prefix < 4 {
        return prefix as usize + 1;
    }
    let extra = (prefix - 2) >> 1;
    let offset = (2 + (prefix & 1)) << extra;
    (offset + bits.number(extra) + 1) as usize
}

/// The first codes stand for pixels that are near in two dimensions.
fn to_distance(code: usize, width: usize) -> usize {
    match NEAR.get(code - 1) {
        Some(&(x, y)) => (y as usize * width)
            .saturating_add_signed(isize::from(x))
            .max(1),
        None => code - NEAR.len(),
    }
}

fn copy(image: &mut [Pixel], at: usize, distance: usize, length: usize) {
    if distance >= length {
        image.copy_within(at - distance..at - distance + length, at);
    } else if distance == 1 {
        let pixel = image[at - 1];
        image[at..at + length].fill(pixel);
    } else {
        // The copy uses pixels that it has just written.
        for i in at..at + length {
            image[i] = image[i - distance];
        }
    }
}

/// A small image with one pixel for each square block of the large one.
struct BlockMap {
    size_bits: u32,
    columns: usize,
    blocks: Vec<Pixel>,
}

impl BlockMap {
    fn read<S: Simd>(
        simd: S,
        bits: &mut BitReader,
        width: usize,
        height: usize,
    ) -> Result<Self, Error> {
        let size_bits = bits.number(3) + 2;
        let columns = width.div_ceil(1 << size_bits);
        let rows = height.div_ceil(1 << size_bits);
        let mut blocks = vec![[0; 4]; columns * rows];
        read_pixels(simd, bits, columns, rows, false, &mut blocks)?;
        Ok(Self {
            size_bits,
            columns,
            blocks,
        })
    }

    fn at(&self, x: usize, y: usize) -> Pixel {
        self.blocks[(y >> self.size_bits) * self.columns + (x >> self.size_bits)]
    }

    /// The first column after the block that has the column `x`.
    fn end(&self, x: usize) -> usize {
        ((x >> self.size_bits) + 1) << self.size_bits
    }

    /// The blocks that the row `y` of the large image goes through.
    fn row(&self, y: usize) -> &[Pixel] {
        &self.blocks[(y >> self.size_bits) * self.columns..][..self.columns]
    }
}

/// A change that made the image smaller to store.
enum Transform {
    Predictor(BlockMap),
    Color(BlockMap),
    Green,
    Palette {
        colors: Box<[Pixel; 256]>,
        /// Each stored pixel has `1 << packing` indexes.
        packing: u32,
    },
}

impl Transform {
    fn read<S: Simd>(
        simd: S,
        bits: &mut BitReader,
        width: &mut usize,
        height: usize,
    ) -> Result<Self, Error> {
        Ok(match bits.number(2) {
            0 => Self::Predictor(BlockMap::read(simd, bits, *width, height)?),
            1 => Self::Color(BlockMap::read(simd, bits, *width, height)?),
            2 => Self::Green,
            _ => {
                let count = bits.number(8) as usize + 1;
                let mut colors = Box::new([[0; 4]; 256]);
                read_pixels(simd, bits, count, 1, false, &mut colors[..count])?;
                for i in 1..count {
                    colors[i] = add(colors[i], colors[i - 1]);
                }
                let packing = match count {
                    1..=2 => 3,
                    3..=4 => 2,
                    5..=16 => 1,
                    _ => 0,
                };
                *width = width.div_ceil(1 << packing);
                Self::Palette { colors, packing }
            }
        })
    }

    /// `width` is the width after undoing it.
    #[inline(always)]
    fn undo<S: Simd>(&self, simd: S, image: &mut [Pixel], width: usize, height: usize) {
        match self {
            Self::Predictor(map) => undo_predictor(simd, map, image, width, height),
            Self::Color(map) => {
                let rows = image.chunks_exact_mut(width).take(height);
                for (y, row) in rows.enumerate() {
                    for (pixels, block) in row.chunks_mut(1 << map.size_bits).zip(map.row(y)) {
                        undo_color(simd, pixels, *block);
                    }
                }
            }
            Self::Green => {
                for pixel in &mut image[..width * height] {
                    let [red, green, blue, alpha] = *pixel;
                    *pixel = [
                        red.wrapping_add(green),
                        green,
                        blue.wrapping_add(green),
                        alpha,
                    ];
                }
            }
            Self::Palette { colors, packing } => {
                undo_palette(colors, *packing, image, width, height);
            }
        }
    }
}

#[inline(always)]
fn add(a: Pixel, b: Pixel) -> Pixel {
    std::array::from_fn(|i| a[i].wrapping_add(b[i]))
}

/// Replaces indexes with colors. The packed rows are together at the start, so
/// it goes from the last to the first to not overwrite them.
fn undo_palette(
    colors: &[Pixel; 256],
    packing: u32,
    image: &mut [Pixel],
    width: usize,
    height: usize,
) {
    if packing == 0 {
        for pixel in &mut image[..width * height] {
            *pixel = colors[usize::from(pixel[1])];
        }
        return;
    }
    let packed_width = width.div_ceil(1 << packing);
    let bits = 8 >> packing;
    let mut packed = vec![0; packed_width];
    for y in (0..height).rev() {
        for (index, pixel) in packed.iter_mut().zip(&image[y * packed_width..]) {
            *index = pixel[1];
        }
        let row = &mut image[y * width..][..width];
        for (pixels, &indexes) in row.chunks_mut(1 << packing).zip(&packed) {
            for (i, pixel) in pixels.iter_mut().enumerate() {
                let index = (indexes >> (i as u32 * bits)) & ((1 << bits) - 1);
                *pixel = colors[usize::from(index)];
            }
        }
    }
}

#[inline(always)]
fn undo_color<S: Simd>(simd: S, pixels: &mut [Pixel], factors: Pixel) {
    let [red_to_blue, green_to_blue, green_to_red, _] = factors;
    let pair = |low: u8, high: u8| {
        let (low, high) = (i16::from(low as i8), i16::from(high as i8));
        i16x8::load_array(simd, [low, high, low, high, low, high, low, high])
    };
    let from_green = pair(green_to_red, green_to_blue);
    let from_red = pair(0, red_to_blue);
    let (groups, rest) = pixels.as_chunks_mut::<4>();
    for group in groups {
        *group = undo_color_of_4(*group, from_green, from_red);
    }
    if !rest.is_empty() {
        let mut group = [[0; 4]; 4];
        group[..rest.len()].copy_from_slice(rest);
        rest.copy_from_slice(&undo_color_of_4(group, from_green, from_red)[..rest.len()]);
    }
}

/// The factors are, by turns, for red and for blue.
#[inline(always)]
fn undo_color_of_4<S: Simd>(
    pixels: [Pixel; 4],
    from_green: i16x8<S>,
    from_red: i16x8<S>,
) -> [Pixel; 4] {
    let pixels = u8x16::load_array(from_green.simd, load_4(&pixels)).bitcast::<u16x8<S>>();
    // Each pixel has red in the low byte of a number and green in the high one,
    // and then the same with blue and alpha.
    let (red_blue, green_alpha) = (pixels & 0xff, pixels & 0xff00);
    let green = twice_signed(green_alpha);
    let red_blue = red_blue + ((green * from_green) >> 5).cast_unsigned();
    let red = twice_signed(red_blue << 8);
    let red_blue = red_blue + ((red * from_red) >> 5).cast_unsigned();
    let pixels = (red_blue & 0xff) | green_alpha;
    store_4(pixels.bitcast::<u8x16<S>>().to_array())
}

/// The high byte of the numbers in even places, with sign and repeated.
#[inline(always)]
fn twice_signed<S: Simd>(numbers: u16x8<S>) -> i16x8<S> {
    let numbers = numbers.cast_signed() >> 8;
    let even = numbers.unzip_low(numbers);
    even.zip_low(even)
}

#[inline(always)]
fn load_4(pixels: &[Pixel; 4]) -> [u8; 16] {
    let mut bytes = [0; 16];
    bytes.copy_from_slice(pixels.as_flattened());
    bytes
}

#[inline(always)]
fn store_4(bytes: [u8; 16]) -> [Pixel; 4] {
    let mut pixels = [[0; 4]; 4];
    pixels.as_flattened_mut().copy_from_slice(&bytes);
    pixels
}

#[inline(always)]
fn undo_predictor<S: Simd>(
    simd: S,
    map: &BlockMap,
    image: &mut [Pixel],
    width: usize,
    height: usize,
) {
    let mut left = [0, 0, 0, 255];
    for pixel in &mut image[..width] {
        *pixel = add(*pixel, left);
        left = *pixel;
    }
    // The row above, plus the first pixel of this one: it takes the place of
    // the pixel above on the right for the last column.
    let mut above = Vec::with_capacity(width + 1);
    above.extend_from_slice(&image[..width]);
    for (y, row) in image
        .chunks_exact_mut(width)
        .take(height)
        .enumerate()
        .skip(1)
    {
        row[0] = add(row[0], above[0]);
        above.push(row[0]);
        let mut x = 1;
        for block in map.row(y) {
            let end = map.end(x).min(width);
            if x < end {
                // One more on the left, and above also on the right.
                predict_block(
                    simd,
                    block[1] & 15,
                    &mut row[x - 1..end],
                    &above[x - 1..=end],
                );
            }
            x = end;
        }
        above.clear();
        above.extend_from_slice(row);
    }
}

/// Undoes the prediction of a part of a row, with the mode of its block. The
/// first pixel is already done.
#[inline(always)]
fn predict_block<S: Simd>(simd: S, mode: u8, row: &mut [Pixel], above: &[Pixel]) {
    match mode {
        1 => run(
            simd,
            row,
            above,
            #[inline(always)]
            |l, _, _, _| l,
        ),
        2 => run_by_4(
            simd,
            row,
            above,
            #[inline(always)]
            |t, _, _| t,
        ),
        3 => run_by_4(
            simd,
            row,
            above,
            #[inline(always)]
            |_, tr, _| tr,
        ),
        4 => run_by_4(
            simd,
            row,
            above,
            #[inline(always)]
            |_, _, tl| tl,
        ),
        5 => run(
            simd,
            row,
            above,
            #[inline(always)]
            |l, t, tr, _| average(average(l, tr), t),
        ),
        6 => run(
            simd,
            row,
            above,
            #[inline(always)]
            |l, _, _, tl| average(l, tl),
        ),
        7 => run(
            simd,
            row,
            above,
            #[inline(always)]
            |l, t, _, _| average(l, t),
        ),
        8 => run_by_4(
            simd,
            row,
            above,
            #[inline(always)]
            |t, _, tl| average(tl, t),
        ),
        9 => run_by_4(
            simd,
            row,
            above,
            #[inline(always)]
            |t, tr, _| average(t, tr),
        ),
        10 => run(
            simd,
            row,
            above,
            #[inline(always)]
            |l, t, tr, tl| average(average(l, tl), average(t, tr)),
        ),
        11 => run(
            simd,
            row,
            above,
            #[inline(always)]
            |l, t, _, tl| select(l, t, tl),
        ),
        12 => run(
            simd,
            row,
            above,
            #[inline(always)]
            |l, t, _, tl| {
                let simd = l.simd;
                let [l, t, tl] = [widen(l), widen(t), widen(tl)];
                limit(simd, l + t - tl)
            },
        ),
        13 => run(
            simd,
            row,
            above,
            #[inline(always)]
            |l, t, _, tl| {
                let simd = l.simd;
                let (middle, corner) = (widen(average(l, t)), widen(tl));
                let change = middle - corner;
                // Half of it, rounded to zero.
                let sign = (change.cast_unsigned() >> 15).cast_signed();
                limit(simd, middle + ((change + sign) >> 1))
            },
        ),
        // Modes 14 and 15 are not used and count as the first one.
        _ => {
            let opaque = one(simd, [0, 0, 0, 255]);
            run(
                simd,
                row,
                above,
                #[inline(always)]
                |_, _, _, _| opaque,
            );
        }
    }
}

/// `predict` takes the pixels on the left, above, above on the right and above
/// on the left. Only the first pixel of the vectors matters.
#[inline(always)]
fn run<S: Simd>(
    simd: S,
    row: &mut [Pixel],
    above: &[Pixel],
    predict: impl Fn(u8x16<S>, u8x16<S>, u8x16<S>, u8x16<S>) -> u8x16<S>,
) {
    let Some((first, row)) = row.split_first_mut() else {
        return;
    };
    let mut left = one(simd, *first);
    let (mut above_left, mut here) = (one(simd, above[0]), one(simd, above[1]));
    for (pixel, &above_right) in row.iter_mut().zip(&above[2..]) {
        let above_right = one(simd, above_right);
        left = one(simd, *pixel) + predict(left, here, above_right, above_left);
        *pixel = first_pixel(left);
        (above_left, here) = (here, above_right);
    }
}

/// The same for the modes that do not use the pixel on the left, which can do
/// four pixels at once.
#[inline(always)]
fn run_by_4<S: Simd>(
    simd: S,
    row: &mut [Pixel],
    above: &[Pixel],
    predict: impl Fn(u8x16<S>, u8x16<S>, u8x16<S>) -> u8x16<S>,
) {
    let row = &mut row[1..];
    let count = row.len();
    let (left, here, right) = (&above[..count], &above[1..=count], &above[2..]);
    let mut at = 0;
    while at < count {
        // The last ones, if they are not four, go with zeros.
        let end = (at + 4).min(count);
        let load = |pixels: &[Pixel]| {
            let group = pixels[at..].first_chunk::<4>().copied();
            let group = group.unwrap_or_else(|| {
                let mut group = [[0; 4]; 4];
                group[..end - at].copy_from_slice(&pixels[at..end]);
                group
            });
            u8x16::load_array(simd, load_4(&group))
        };
        let pixels = load(row) + predict(load(here), load(right), load(left));
        let pixels = store_4(pixels.to_array());
        match row[at..].first_chunk_mut::<4>() {
            Some(row) => *row = pixels,
            None => row[at..].copy_from_slice(&pixels[..end - at]),
        }
        at = end;
    }
}

/// A vector that starts with a pixel.
#[inline(always)]
fn one<S: Simd>(simd: S, pixel: Pixel) -> u8x16<S> {
    let pixel = u128::from(u32::from_le_bytes(pixel));
    u8x16::load_array(simd, pixel.to_le_bytes())
}

#[inline(always)]
fn first_pixel<S: Simd>(pixels: u8x16<S>) -> Pixel {
    (u128::from_le_bytes(pixels.to_array()) as u32).to_le_bytes()
}

/// The first pixels as numbers of 16 bits.
#[inline(always)]
fn widen<S: Simd>(pixels: u8x16<S>) -> i16x8<S> {
    let zero = u8x16::splat(pixels.simd, 0);
    pixels.zip_low(zero).bitcast::<i16x8<S>>()
}

/// The opposite, after limiting them from 0 to 255.
#[inline(always)]
fn limit<S: Simd>(simd: S, numbers: i16x8<S>) -> u8x16<S> {
    let numbers = numbers
        .max(i16x8::splat(simd, 0))
        .min(i16x8::splat(simd, 255))
        .cast_unsigned();
    simd.narrow_u16x8(numbers, numbers)
}

#[inline(always)]
fn average<S: Simd>(a: u8x16<S>, b: u8x16<S>) -> u8x16<S> {
    // The common bits plus half of the different ones.
    (a & b) + (((a ^ b) >> 1) & 0x7f)
}

/// The left pixel or the one above, the closest to `left + above - corner`.
#[inline(always)]
fn select<S: Simd>(left: u8x16<S>, above: u8x16<S>, corner: u8x16<S>) -> u8x16<S> {
    let distance = |pixel: u8x16<S>| {
        let difference = pixel.saturating_sub(corner) | corner.saturating_sub(pixel);
        let bytes = u32::from_le_bytes(first_pixel(difference));
        let pairs = (bytes & 0xff_00ff) + ((bytes >> 8) & 0xff_00ff);
        (pairs + (pairs >> 16)) & 0xffff
    };
    if distance(above) < distance(left) {
        left
    } else {
        above
    }
}

/// Pixels that the first distance codes stand for: columns to the left and
/// rows above.
const NEAR: [(i8, i8); 120] = [
    (0, 1),
    (1, 0),
    (1, 1),
    (-1, 1),
    (0, 2),
    (2, 0),
    (1, 2),
    (-1, 2),
    (2, 1),
    (-2, 1),
    (2, 2),
    (-2, 2),
    (0, 3),
    (3, 0),
    (1, 3),
    (-1, 3),
    (3, 1),
    (-3, 1),
    (2, 3),
    (-2, 3),
    (3, 2),
    (-3, 2),
    (0, 4),
    (4, 0),
    (1, 4),
    (-1, 4),
    (4, 1),
    (-4, 1),
    (3, 3),
    (-3, 3),
    (2, 4),
    (-2, 4),
    (4, 2),
    (-4, 2),
    (0, 5),
    (3, 4),
    (-3, 4),
    (4, 3),
    (-4, 3),
    (5, 0),
    (1, 5),
    (-1, 5),
    (5, 1),
    (-5, 1),
    (2, 5),
    (-2, 5),
    (5, 2),
    (-5, 2),
    (4, 4),
    (-4, 4),
    (3, 5),
    (-3, 5),
    (5, 3),
    (-5, 3),
    (0, 6),
    (6, 0),
    (1, 6),
    (-1, 6),
    (6, 1),
    (-6, 1),
    (2, 6),
    (-2, 6),
    (6, 2),
    (-6, 2),
    (4, 5),
    (-4, 5),
    (5, 4),
    (-5, 4),
    (3, 6),
    (-3, 6),
    (6, 3),
    (-6, 3),
    (0, 7),
    (7, 0),
    (1, 7),
    (-1, 7),
    (5, 5),
    (-5, 5),
    (7, 1),
    (-7, 1),
    (4, 6),
    (-4, 6),
    (6, 4),
    (-6, 4),
    (2, 7),
    (-2, 7),
    (7, 2),
    (-7, 2),
    (3, 7),
    (-3, 7),
    (7, 3),
    (-7, 3),
    (5, 6),
    (-5, 6),
    (6, 5),
    (-6, 5),
    (8, 0),
    (4, 7),
    (-4, 7),
    (7, 4),
    (-7, 4),
    (8, 1),
    (8, 2),
    (6, 6),
    (-6, 6),
    (8, 3),
    (5, 7),
    (-5, 7),
    (7, 5),
    (-7, 5),
    (8, 4),
    (6, 7),
    (-6, 7),
    (7, 6),
    (-7, 6),
    (8, 5),
    (7, 7),
    (-7, 7),
    (8, 6),
    (8, 7),
];
