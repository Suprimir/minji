// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

use std::io::{Cursor, Write};

use image::{
    DynamicImage, ImageDecoder, ImageError, ImageFormat, ImageReader, codecs::png::PngEncoder,
};

use crate::{Area, Error, resize::resize, webp};

/// The most pixels a page may have; as RGBA this is 160 MB.
pub(crate) const MAX_PIXELS: u64 = 40_000_000;
/// The longest side that can change its size.
const MAX_SIDE: u32 = 1 << 17;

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
        Ok(Pixels::decode(bytes)?.into_image())
    }

    /// `rgba` must have four bytes for each pixel.
    pub(crate) fn from_rgba(width: u32, height: u32, rgba: Vec<u8>) -> Self {
        Self {
            width,
            height,
            rgba,
        }
    }

    /// In pixels.
    pub fn width(&self) -> u32 {
        self.width
    }

    /// In pixels.
    pub fn height(&self) -> u32 {
        self.height
    }

    /// Red, green, blue and alpha of each pixel, without empty space between rows. The
    /// color is not multiplied by the alpha.
    pub fn rgba(&self) -> &[u8] {
        &self.rgba
    }

    /// Writes the image as a PNG file.
    pub fn write_png(&self, output: impl Write) -> Result<(), Error> {
        use image::{ExtendedColorType::Rgba8, ImageEncoder};
        PngEncoder::new(output)
            .write_image(&self.rgba, self.width, self.height, Rgba8)
            .map_err(from_image)?;
        Ok(())
    }
}

/// A decoded picture with only the channels that it needs. In gray, as almost every page of
/// a manga, it takes a quarter of the memory and of the time.
pub(crate) struct Pixels {
    pub width: u32,
    pub height: u32,
    data: Data,
}

enum Data {
    Gray(Vec<u8>),
    Rgb(Vec<u8>),
    /// Every pixel is opaque.
    Solid(Vec<u8>),
    Rgba(Vec<u8>),
}

impl Data {
    fn from_rgba(rgba: Vec<u8>) -> Self {
        let mut all = rgba.as_chunks::<4>().0.iter();
        if all.all(|pixel| pixel[3] == 255) {
            Self::Solid(rgba)
        } else {
            Self::Rgba(rgba)
        }
    }
}

impl Pixels {
    /// The size of a picture, which can be cut after its header.
    pub fn size(bytes: &[u8]) -> Result<(u32, u32), Error> {
        let reader = ImageReader::new(Cursor::new(bytes)).with_guessed_format()?;
        if reader.format() == Some(ImageFormat::WebP) {
            return webp::dimensions(bytes, MAX_PIXELS);
        }
        let (width, height) = reader.into_dimensions().map_err(from_image)?;
        if u64::from(width) * u64::from(height) > MAX_PIXELS {
            return Err(Error::TooLarge);
        }
        Ok((width, height))
    }

    /// Recognizes the format by its content. Only the first frame of an animation is used.
    pub fn decode(bytes: &[u8]) -> Result<Self, Error> {
        let reader = ImageReader::new(Cursor::new(bytes)).with_guessed_format()?;
        if reader.format() == Some(ImageFormat::WebP) {
            let (width, height, rgba) = webp::decode(bytes, MAX_PIXELS)?;
            return Ok(Self {
                width,
                height,
                data: Data::from_rgba(rgba),
            });
        }
        let decoder = reader.into_decoder().map_err(from_image)?;
        let (width, height) = decoder.dimensions();
        if u64::from(width) * u64::from(height) > MAX_PIXELS {
            return Err(Error::TooLarge);
        }
        let data = match DynamicImage::from_decoder(decoder).map_err(from_image)? {
            DynamicImage::ImageLuma8(image) => Data::Gray(image.into_raw()),
            DynamicImage::ImageRgb8(image) => Data::Rgb(image.into_raw()),
            image => Data::from_rgba(image.into_rgba8().into_raw()),
        };
        Ok(Self {
            width,
            height,
            data,
        })
    }

    pub fn to_image(&self) -> Image {
        let rgba = match &self.data {
            Data::Gray(gray) => gray_to_rgba(gray),
            Data::Rgb(rgb) => rgb_to_rgba(rgb),
            Data::Solid(rgba) | Data::Rgba(rgba) => rgba.clone(),
        };
        Image::from_rgba(self.width, self.height, rgba)
    }

    fn into_image(self) -> Image {
        match self.data {
            Data::Solid(rgba) | Data::Rgba(rgba) => Image::from_rgba(self.width, self.height, rgba),
            _ => self.to_image(),
        }
    }

    /// A part of the picture as it is with another size.
    pub fn draw(&self, width: u32, height: u32, area: Area) -> Result<Image, Error> {
        let ends = (
            area.x.checked_add(area.width),
            area.y.checked_add(area.height),
        );
        let (Some(right), Some(bottom)) = ends else {
            return Err(Error::InvalidLayout);
        };
        if area.width == 0 || area.height == 0 || right > width || bottom > height {
            return Err(Error::InvalidLayout);
        }
        let sides = [self.width, self.height, area.width, area.height];
        if u64::from(area.width) * u64::from(area.height) > MAX_PIXELS
            || sides.iter().any(|&side| side > MAX_SIDE)
        {
            return Err(Error::TooLarge);
        }
        let size = (self.width as usize, self.height as usize);
        let to = (width as usize, height as usize);
        let area = (
            area.x as usize..right as usize,
            area.y as usize..bottom as usize,
        );
        let (width, height) = (area.0.len() as u32, area.1.len() as u32);
        let rgba = match &self.data {
            Data::Gray(gray) => gray_to_rgba(&resize::<1>(gray, size, to, area)),
            Data::Rgb(rgb) => rgb_to_rgba(&resize::<3>(rgb, size, to, area)),
            Data::Solid(rgba) => resize::<4>(rgba, size, to, area),
            Data::Rgba(rgba) => {
                // What is transparent has a color too, which must not mix with the others.
                let mut rgba = rgba.clone();
                for pixel in rgba.as_chunks_mut::<4>().0 {
                    let alpha = u16::from(pixel[3]);
                    for side in &mut pixel[..3] {
                        *side = ((u16::from(*side) * alpha + 127) / 255) as u8;
                    }
                }
                let mut rgba = resize::<4>(&rgba, size, to, area);
                for pixel in rgba.as_chunks_mut::<4>().0 {
                    let alpha = u16::from(pixel[3]).max(1);
                    for side in &mut pixel[..3] {
                        *side = ((u16::from(*side) * 255 + alpha / 2) / alpha).min(255) as u8;
                    }
                }
                rgba
            }
        };
        Ok(Image::from_rgba(width, height, rgba))
    }
}

fn gray_to_rgba(gray: &[u8]) -> Vec<u8> {
    let mut rgba = vec![255; gray.len() * 4];
    for (pixel, &gray) in rgba.as_chunks_mut::<4>().0.iter_mut().zip(gray) {
        *pixel = [gray, gray, gray, 255];
    }
    rgba
}

fn rgb_to_rgba(rgb: &[u8]) -> Vec<u8> {
    let pixels = rgb.as_chunks::<3>().0;
    let mut rgba = vec![255; pixels.len() * 4];
    for (pixel, &[red, green, blue]) in rgba.as_chunks_mut::<4>().0.iter_mut().zip(pixels) {
        *pixel = [red, green, blue, 255];
    }
    rgba
}

impl std::fmt::Debug for Image {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Image({}x{})", self.width, self.height)
    }
}

/// Not a `From`, which would be public.
fn from_image(error: ImageError) -> Error {
    match error {
        ImageError::Limits(_) => Error::TooLarge,
        ImageError::IoError(error) => error.into(),
        error => Error::Damaged(error.to_string()),
    }
}
