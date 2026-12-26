// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! The arithmetic decoder of VP8 (RFC 6386, section 7).

/// Reads yes/no answers, each with its own probability.
#[derive(Clone, Copy)]
pub struct BoolDecoder<'a> {
    data: &'a [u8],
    /// The bits in use, from the highest.
    value: u64,
    /// The current range less one, from 127 to 254.
    range: u32,
    /// How many bits of `value` are left after the eight in use.
    ready: i32,
    /// Zeros supplied after the end of the data.
    missing: i32,
}

impl<'a> BoolDecoder<'a> {
    pub fn new(data: &'a [u8]) -> Self {
        Self {
            data,
            value: 0,
            range: 254,
            ready: -8,
            missing: 0,
        }
    }

    /// Whether it had to use more data than a valid file needs.
    pub fn is_exhausted(&self) -> bool {
        self.missing * 8 > self.ready + 8 + 56
    }

    /// Takes as many whole bytes as there is room for, which leaves enough for
    /// seven answers. Doing it always is faster than asking if it is needed.
    #[inline(always)]
    pub fn refill(&mut self) {
        if let Some(bytes) = self.data.first_chunk::<8>() {
            let used = (self.ready + 8) as u32 & 63;
            let count = (63 - used) / 8;
            // The part of a byte that enters at the end does not count, and the
            // next time it gets the same bits again.
            self.value |= u64::from_be_bytes(*bytes) >> used;
            self.data = &self.data[count as usize..];
            self.ready += count as i32 * 8;
        } else {
            *self = self.refilled_slowly();
        }
    }

    /// The same byte by byte, with zeros after the end. It works by value to
    /// keep the state in registers.
    #[cold]
    #[inline(never)]
    fn refilled_slowly(mut self) -> Self {
        while self.ready < 48 {
            let byte = if let Some((byte, rest)) = self.data.split_first() {
                self.data = rest;
                *byte
            } else {
                self.missing = self.missing.saturating_add(1);
                0
            };
            self.value |= u64::from(byte) << (48 - self.ready);
            self.ready += 8;
        }
        self
    }

    /// Reads an answer that is `false` with a probability of
    /// `probability / 256`.
    #[inline(always)]
    pub fn read(&mut self, probability: u8) -> bool {
        if self.ready < 0 {
            self.refill();
        }
        self.read_ready(probability)
    }

    /// Like [`Self::read`], as one of the seven answers after a refill.
    #[inline(always)]
    pub fn read_ready(&mut self, probability: u8) -> bool {
        let split = (self.range * u32::from(probability)) >> 8;
        let limit = u64::from(split + 1) << 56;
        if self.value >= limit {
            self.value -= limit;
            self.normalize(self.range - split);
            true
        } else {
            self.normalize(split + 1);
            false
        }
    }

    /// Moves a range from 1 to 255 to use eight bits.
    #[inline(always)]
    fn normalize(&mut self, range: u32) {
        let shift = range.leading_zeros() & 7;
        self.range = (range << shift) - 1;
        self.value <<= shift;
        self.ready -= shift as i32;
    }

    /// Gives a random sign to a number, as one of the seven answers after a
    /// refill. It is a flag that never guesses, as it would fail half of the
    /// time.
    #[inline(always)]
    pub fn sign_ready(&mut self, number: i32) -> i32 {
        let split = self.range >> 1;
        let limit = u64::from(split + 1) << 56;
        let is_negative = self.value >= limit;
        let mask = u64::from(is_negative).wrapping_neg();
        self.value = (self.value - (limit & mask)) << 1;
        // Both halves need one place to use eight bits again.
        self.ready -= 1;
        self.range = (self.range - u32::from(is_negative)) | 1;
        (number ^ mask as i32) - mask as i32
    }

    /// Reads a flag that is as likely to be set as not.
    #[inline(always)]
    pub fn flag(&mut self) -> bool {
        self.read(128)
    }

    /// Reads a number of `bits` bits, the highest first.
    pub fn number(&mut self, bits: u32) -> u8 {
        (0..bits).fold(0, |number, _| (number << 1) | u8::from(self.flag()))
    }

    /// Reads a flag and, if it is set, a number followed by its sign.
    pub fn optional_signed(&mut self, bits: u32) -> Option<i32> {
        self.flag().then(|| {
            let number = i32::from(self.number(bits));
            if self.flag() { -number } else { number }
        })
    }
}
