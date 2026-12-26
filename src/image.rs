// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

use std::io::{Cursor, Write};

use image::{
    DynamicImage, ImageDecoder, ImageError, ImageFormat, ImageReader, codecs::png::PngEncoder,
};
use webp_turbo::{AlphaOutput, DecodeError, DecodeLimits};

use crate::Error;

/// The most pixels a page may have; as RGBA this is 160 MB.
const MAX_PIXELS: u64 = 40_000_000;
/// The most memory decoding a WebP may take; the other decoders use the same.
const MAX_WEBP_MEMORY: u64 = 512 << 20;

/// A drawn page: rows from top to bottom, four bytes (RGBA) per pixel.
#[derive(Clone, PartialEq, Eq)]
pub struct Image {
    width: u32,
    height: u32,
    rgba: Vec<u8>,
}

impl Image {
    /// Decodes a PNG, JPEG, WebP or GIF, recognized by its content. Only the
    /// first frame of an animation is used.
    pub(crate) fn decode(bytes: &[u8]) -> Result<Self, Error> {
        let reader = ImageReader::new(Cursor::new(bytes)).with_guessed_format()?;
        if reader.format() == Some(ImageFormat::WebP) {
            return Self::decode_webp(bytes);
        }
        let decoder = reader.into_decoder()?;
        let (width, height) = decoder.dimensions();
        if u64::from(width) * u64::from(height) > MAX_PIXELS {
            return Err(Error::TooLarge);
        }
        let rgba = DynamicImage::from_decoder(decoder)?.into_rgba8().into_raw();
        Ok(Self {
            width,
            height,
            rgba,
        })
    }

    /// Takes less than half the time of the decoder in the `image` crate.
    fn decode_webp(bytes: &[u8]) -> Result<Self, Error> {
        let limits = DecodeLimits::new(MAX_PIXELS).with_max_memory(MAX_WEBP_MEMORY);
        let image = webp_turbo::read(bytes, limits)?;
        Ok(Self {
            width: image.width(),
            height: image.height(),
            rgba: image.to_rgba8(AlphaOutput::Straight)?,
        })
    }

    pub fn width(&self) -> u32 {
        self.width
    }

    pub fn height(&self) -> u32 {
        self.height
    }

    pub fn rgba(&self) -> &[u8] {
        &self.rgba
    }

    pub fn write_png(&self, output: impl Write) -> Result<(), Error> {
        use image::{ExtendedColorType::Rgba8, ImageEncoder};
        PngEncoder::new(output).write_image(&self.rgba, self.width, self.height, Rgba8)?;
        Ok(())
    }
}

impl std::fmt::Debug for Image {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Image({}x{})", self.width, self.height)
    }
}

impl From<ImageError> for Error {
    fn from(error: ImageError) -> Self {
        match error {
            ImageError::Limits(_) => Self::TooLarge,
            ImageError::IoError(error) => error.into(),
            error => Self::Damaged(error.to_string()),
        }
    }
}

impl From<DecodeError> for Error {
    fn from(error: DecodeError) -> Self {
        match error {
            DecodeError::TooLarge { .. } | DecodeError::TooMuchMemory { .. } => Self::TooLarge,
            error => Self::Damaged(error.to_string()),
        }
    }
}
