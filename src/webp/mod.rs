// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! WebP images (RFC 9649), decoded in safe Rust.
//!
//! The result is the same as with libwebp, the reference decoder, byte by
//! byte. Of an animation, only the first frame is drawn.

mod bits;
mod color;
mod filter;
mod lossless;
mod lossy;
mod predict;
mod tables;
#[cfg(test)]
mod tests;

use crate::Error;

/// The size of an image, if it has no more than `max_pixels`.
pub fn dimensions(file: &[u8], max_pixels: u64) -> Result<(u32, u32), Error> {
    let content = content(file)?;
    match Canvas::read(content, max_pixels)? {
        Some(canvas) => Ok((canvas.width, canvas.height)),
        None => Frame::find(content)?.dimensions(max_pixels),
    }
}

/// Decodes an image to RGBA, if it has no more than `max_pixels`.
pub fn decode(file: &[u8], max_pixels: u64) -> Result<(u32, u32, Vec<u8>), Error> {
    let content = content(file)?;
    let Some(canvas) = Canvas::read(content, max_pixels)? else {
        let frame = Frame::find(content)?;
        let (width, height) = frame.dimensions(max_pixels)?;
        return Ok((width, height, frame.decode()?.into_flattened()));
    };
    let Canvas {
        width,
        height,
        is_animated,
    } = canvas;
    if !is_animated {
        let frame = Frame::find(content)?;
        if frame.dimensions(max_pixels)? != (width, height) {
            return Err(damaged("the WebP image has two different sizes"));
        }
        return Ok((width, height, frame.decode()?.into_flattened()));
    }

    let frame = Chunks(content).find(|(name, _)| *name == b"ANMF");
    let (place, data) = frame
        .and_then(|(_, data)| data.split_first_chunk::<16>())
        .ok_or_else(|| damaged("the WebP animation has no frames"))?;
    let [x, y, frame_width, frame_height] =
        [0, 3, 6, 9].map(|i| number([place[i], place[i + 1], place[i + 2]]));
    let (x, y) = (2 * x, 2 * y);
    let frame = Frame::find(data)?;
    let size = frame.dimensions(max_pixels)?;
    if size != (frame_width + 1, frame_height + 1) || x + size.0 > width || y + size.1 > height {
        return Err(damaged("the first WebP frame has the wrong size"));
    }
    let pixels = frame.decode()?;
    if size == (width, height) {
        return Ok((width, height, pixels.into_flattened()));
    }
    let mut image = vec![[0; 4]; width as usize * height as usize];
    let rows = image.chunks_exact_mut(width as usize).skip(y as usize);
    for (to, from) in rows.zip(pixels.chunks_exact(size.0 as usize)) {
        to[x as usize..][..from.len()].copy_from_slice(from);
    }
    Ok((width, height, image.into_flattened()))
}

/// What is inside of the container.
fn content(file: &[u8]) -> Result<&[u8], Error> {
    match file.first_chunk::<12>() {
        Some([b'R', b'I', b'F', b'F', size @ .., b'W', b'E', b'B', b'P']) => {
            let end = (u32::from_le_bytes(*size) as usize).saturating_add(8);
            Ok(&file[12..end.clamp(12, file.len())])
        }
        _ => Err(damaged("this is not a WebP image")),
    }
}

/// What an image with more than its pixels says of itself.
struct Canvas {
    width: u32,
    height: u32,
    is_animated: bool,
}

impl Canvas {
    fn read(content: &[u8], max_pixels: u64) -> Result<Option<Self>, Error> {
        let Some((b"VP8X", header)) = Chunks(content).next() else {
            return Ok(None);
        };
        let Some(&[flags, _, _, _, w0, w1, w2, h0, h1, h2]) = header.first_chunk::<10>() else {
            return Err(damaged("the WebP image has no valid header"));
        };
        let width = number([w0, w1, w2]) + 1;
        let height = number([h0, h1, h2]) + 1;
        if u64::from(width) * u64::from(height) > max_pixels {
            return Err(Error::TooLarge);
        }
        Ok(Some(Self {
            width,
            height,
            is_animated: flags & 2 != 0,
        }))
    }
}

fn damaged(detail: &str) -> Error {
    Error::Damaged(detail.into())
}

fn number([a, b, c]: [u8; 3]) -> u32 {
    u32::from_le_bytes([a, b, c, 0])
}

/// The named parts of a file, until one is cut.
struct Chunks<'a>(&'a [u8]);

impl<'a> Iterator for Chunks<'a> {
    type Item = (&'a [u8; 4], &'a [u8]);

    fn next(&mut self) -> Option<Self::Item> {
        let (name, rest) = self.0.split_first_chunk::<4>()?;
        let (size, rest) = rest.split_first_chunk::<4>()?;
        let size = u32::from_le_bytes(*size) as usize;
        let (data, rest) = rest.split_at_checked(size)?;
        // A byte is added to the parts with an odd size.
        self.0 = rest.get(size % 2..).unwrap_or_default();
        Some((name, data))
    }
}

enum Frame<'a> {
    Lossless(&'a [u8]),
    Lossy {
        data: &'a [u8],
        alpha: Option<&'a [u8]>,
    },
}

impl<'a> Frame<'a> {
    fn find(content: &'a [u8]) -> Result<Self, Error> {
        let mut alpha = None;
        for (name, data) in Chunks(content) {
            match name {
                b"ALPH" => alpha = alpha.or(Some(data)),
                b"VP8 " => return Ok(Self::Lossy { data, alpha }),
                b"VP8L" => return Ok(Self::Lossless(data)),
                _ => {}
            }
        }
        Err(damaged("the WebP image is cut or has no pixels"))
    }

    fn dimensions(&self, max_pixels: u64) -> Result<(u32, u32), Error> {
        let (width, height) = match self {
            Self::Lossless(data) => lossless::dimensions(data)?,
            Self::Lossy { data, .. } => lossy::dimensions(data)?,
        };
        if u64::from(width) * u64::from(height) > max_pixels {
            return Err(Error::TooLarge);
        }
        Ok((width, height))
    }

    fn decode(&self) -> Result<Vec<[u8; 4]>, Error> {
        match self {
            Self::Lossless(data) => lossless::decode(data),
            Self::Lossy { data, alpha } => {
                let mut image = lossy::decode(data)?;
                if let Some(alpha) = alpha {
                    let (width, height) = lossy::dimensions(data)?;
                    add_alpha(&mut image, width as usize, height as usize, alpha)?;
                }
                Ok(image)
            }
        }
    }
}

/// Decodes the transparency of a lossy image.
fn add_alpha(image: &mut [[u8; 4]], width: usize, height: usize, data: &[u8]) -> Result<(), Error> {
    let (&header, data) = data
        .split_first()
        .ok_or_else(|| damaged("the WebP transparency is empty"))?;
    match header & 3 {
        0 => {
            if data.len() < image.len() {
                return Err(damaged("the WebP transparency is cut"));
            }
            for (pixel, &alpha) in image.iter_mut().zip(data) {
                pixel[3] = alpha;
            }
        }
        1 => {
            // It is a lossless image that only uses green.
            let alpha = lossless::decode_stream(data, width, height)?;
            for (pixel, alpha) in image.iter_mut().zip(alpha) {
                pixel[3] = alpha[1];
            }
        }
        _ => return Err(damaged("the WebP transparency has an unknown format")),
    }

    let method = (header >> 2) & 3;
    if method == 0 {
        return Ok(());
    }
    // Each value is stored as the difference with its neighbors.
    let mut above = vec![0; width];
    for (y, row) in image.chunks_exact_mut(width).enumerate() {
        let mut left = above[0];
        let mut corner = above[0];
        for (pixel, above) in row.iter_mut().zip(&mut above) {
            let predicted = match method {
                _ if y == 0 => left,
                1 => left,
                2 => *above,
                _ => (i16::from(left) + i16::from(*above) - i16::from(corner)).clamp(0, 255) as u8,
            };
            corner = *above;
            left = pixel[3].wrapping_add(predicted);
            pixel[3] = left;
            *above = left;
        }
    }
    Ok(())
}
