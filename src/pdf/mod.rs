// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

mod check;
mod navigation;
mod text;

use std::{
    fs::File,
    io::Read,
    panic::{AssertUnwindSafe, catch_unwind},
    path::Path,
    sync::{Arc, OnceLock},
};

use hayro::{
    RenderCache, RenderSettings,
    hayro_interpret::{InterpreterSettings, font::FontQuery, util::TransformExt},
    hayro_syntax::{self, LoadPdfError, page::Page},
    kurbo::{self, Affine},
    render_into,
    vello_cpu::{
        Pixmap, RasterizerSettings, RenderContext, Resources, TargetInit,
        color::palette::css::WHITE, peniko::ImageAlphaType,
    },
};

use navigation::Places;
pub use navigation::{Heading, Link, Place, Target};
pub use text::{PageText, Rect, Word};

use crate::{Error, Image, clean_text, fonts, image::MAX_PIXELS};

const MAX_FILE_BYTES: u64 = 512 << 20;

/// An open PDF document, which stays in memory. Pages are read when asked for.
///
/// ```no_run
/// use minji::{Error, Pdf};
///
/// let document = match Pdf::open("document.pdf") {
///     Err(Error::Encrypted) => Pdf::with_password(std::fs::read("document.pdf")?, "secret")?,
///     other => other?,
/// };
/// // As wide as 1000 pixels.
/// let (width, _) = document.page_size(0)?;
/// let page = document.page(0, 1000.0 / width)?;
/// page.write_png(std::fs::File::create("page.png")?)?;
/// # Ok::<(), Error>(())
/// ```
pub struct Pdf {
    document: hayro_syntax::Pdf,
    info: PdfInfo,
    settings: InterpreterSettings,
    places: OnceLock<Places>,
}

impl std::fmt::Debug for Pdf {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Pdf")
            .field("info", &self.info)
            .field("pages", &self.page_count())
            .finish_non_exhaustive()
    }
}

/// What the document says about itself.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
#[non_exhaustive]
pub struct PdfInfo {
    /// The title, which is often missing or wrong.
    pub title: Option<String>,
    /// Who wrote it.
    pub author: Option<String>,
}

/// A part of a drawn page, in pixels from its top left corner.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Area {
    /// From the left.
    pub x: u32,
    /// From the top.
    pub y: u32,
    /// At least one.
    pub width: u32,
    /// At least one.
    pub height: u32,
}

impl Pdf {
    /// Opens a document from its file.
    pub fn open(path: impl AsRef<Path>) -> Result<Self, Error> {
        let mut bytes = Vec::new();
        File::open(path)?
            .take(MAX_FILE_BYTES + 1)
            .read_to_end(&mut bytes)?;
        Self::new(bytes)
    }

    /// Opens a document from the content of its file.
    pub fn new(bytes: Vec<u8>) -> Result<Self, Error> {
        Self::with_password(bytes, "")
    }

    /// Opens a document protected with a password. A wrong one gives
    /// [`Error::Encrypted`], the same as none.
    pub fn with_password(bytes: Vec<u8>, password: &str) -> Result<Self, Error> {
        if bytes.len() as u64 > MAX_FILE_BYTES {
            return Err(Error::TooLarge);
        }
        let document = guard(|| {
            hayro_syntax::Pdf::new_with_password(bytes, password).map_err(|error| match error {
                LoadPdfError::Decryption(_) => Error::Encrypted,
                LoadPdfError::Invalid => Error::Damaged(error.to_string()),
            })
        })?;
        if document.pages().is_empty() {
            return Err(Error::NoPages);
        }
        let metadata = document.metadata();
        let text = |field: &Option<Box<[u8]>>| clean_text(&decode_text(field.as_deref()?));
        let info = PdfInfo {
            title: text(&metadata.title),
            author: text(&metadata.author),
        };
        let mut settings = InterpreterSettings::default();
        let included = settings.font_resolver;
        settings.font_resolver = Arc::new(move |query| {
            // The fonts that hayro includes only have western letters.
            let from_system = match query {
                FontQuery::Fallback(query) => fonts::find(query),
                FontQuery::Standard(_) => None,
            };
            from_system.or_else(|| included(query))
        });
        Ok(Self {
            document,
            info,
            settings,
            places: OnceLock::new(),
        })
    }

    /// What the document says about itself.
    pub fn info(&self) -> &PdfInfo {
        &self.info
    }

    /// Always one or more.
    pub fn page_count(&self) -> usize {
        self.document.pages().len()
    }

    /// The width and height of a page as it is seen, in points: 72 are an inch.
    /// Pages count from zero.
    pub fn page_size(&self, page: usize) -> Result<(f32, f32), Error> {
        Ok(self.get(page)?.render_dimensions())
    }

    /// Draws a page over white. With a `scale` of 1, each point is a pixel.
    /// The scale must be finite and positive.
    pub fn page(&self, page: usize, scale: f32) -> Result<Image, Error> {
        let (width, height) = scaled_size(self.get(page)?, scale);
        let area = Area {
            x: 0,
            y: 0,
            width,
            height,
        };
        self.page_area(page, scale, area)
    }

    /// Draws only a part of what [`Pdf::page`] would, to look at it closely
    /// without the memory that the whole page needs. What is outside of the
    /// page is white.
    /// The scale must be finite and positive, and both area dimensions must be positive.
    pub fn page_area(&self, page: usize, scale: f32, area: Area) -> Result<Image, Error> {
        let page = self.get(page)?;
        if !scale.is_finite() || scale <= 0.0 || area.width == 0 || area.height == 0 {
            return Err(Error::InvalidLayout);
        }
        let pixels = u64::from(area.width) * u64::from(area.height);
        let (Ok(width), Ok(height)) = (u16::try_from(area.width), u16::try_from(area.height))
        else {
            return Err(Error::TooLarge);
        };
        if pixels > MAX_PIXELS {
            return Err(Error::TooLarge);
        }
        guard(|| {
            // The page fills whole pixels, so its edges are sharp.
            let (page_width, page_height) = page.render_dimensions();
            let (full_width, full_height) = scaled_size(page, scale);
            let transform = Affine::translate((-f64::from(area.x), -f64::from(area.y)))
                * Affine::scale_non_uniform(
                    f64::from(full_width) / f64::from(page_width),
                    f64::from(full_height) / f64::from(page_height),
                )
                * page.initial_transform(true).to_kurbo();
            if check::parts(page)? || check::is_suspicious(page, transform) {
                let area = kurbo::Rect::new(0.0, 0.0, f64::from(width), f64::from(height));
                check::rehearse(&self.document, page, transform, area);
            }
            let mut context = RenderContext::new(width, height);
            // Keeping the cache for other pages would save about two milliseconds
            // in pages of text, but it grows without limit.
            render_into(
                page,
                &RenderCache::new(),
                &self.settings,
                &RenderSettings::default(),
                &mut context,
                transform,
            );
            context.flush();
            let mut pixmap = Pixmap::new(width, height);
            context.render_with(
                &mut pixmap,
                &mut Resources::default(),
                RasterizerSettings {
                    target_init: TargetInit::Clear(WHITE),
                    ..Default::default()
                },
            );
            // Over white nothing is transparent, so there is nothing to convert.
            let rgba = pixmap.take_rgba8(ImageAlphaType::AlphaPremultiplied);
            Ok(Image::from_rgba(area.width, area.height, rgba))
        })
    }

    /// Reads the text of a page and the place of each word.
    pub fn text(&self, page: usize) -> Result<PageText, Error> {
        let page = self.get(page)?;
        guard(|| {
            check::parts(page)?;
            Ok(text::read(&self.document, page))
        })
    }

    /// The contents that the document offers to move around it, in order. Empty if
    /// it has none.
    pub fn contents(&self) -> Result<Vec<Heading>, Error> {
        guard(|| Ok(navigation::contents(&self.document, self.places())))
    }

    /// The links of a page to other places of the document and to the web.
    pub fn links(&self, page: usize) -> Result<Vec<Link>, Error> {
        let page = self.get(page)?;
        guard(|| Ok(navigation::links(&self.document, self.places(), page)))
    }

    fn places(&self) -> &Places {
        self.places.get_or_init(|| Places::new(&self.document))
    }

    fn get(&self, page: usize) -> Result<&Page<'_>, Error> {
        self.document.pages().get(page).ok_or(Error::PageNotFound)
    }
}

/// Round each side to the nearest pixel, keeping at least one pixel.
fn scaled_size(page: &Page, scale: f32) -> (u32, u32) {
    let (width, height) = page.render_dimensions();
    let scaled = |side: f32| ((side * scale).round() as u32).max(1);
    (scaled(width), scaled(height))
}

/// Turns a panic into an error: hayro can still have one with a damaged file.
fn guard<T>(work: impl FnOnce() -> Result<T, Error>) -> Result<T, Error> {
    // What `work` changes is not used again after a panic, except what hayro
    // keeps from the file, which it only fills once each part is complete.
    catch_unwind(AssertUnwindSafe(work)).unwrap_or_else(|panic| {
        Err(if panic.is::<check::Exceeded>() {
            Error::TooLarge
        } else {
            Error::Damaged("the PDF could not be processed".into())
        })
    })
}

/// Text outside of the pages: UTF-16 or UTF-8 with a mark, or the encoding of
/// PDF itself (ISO 32000-1, 7.9.2.2 and annex D).
fn decode_text(bytes: &[u8]) -> String {
    const FROM_18: [char; 8] = ['˘', 'ˇ', 'ˆ', '˙', '˝', '˛', '˚', '˜'];
    const FROM_80: [char; 33] = [
        '•', '†', '‡', '…', '—', '–', 'ƒ', '⁄', '‹', '›', '−', '‰', '„', '“', '”', '‘', '’', '‚',
        '™', 'ﬁ', 'ﬂ', 'Ł', 'Œ', 'Š', 'Ÿ', 'Ž', 'ı', 'ł', 'œ', 'š', 'ž', '\u{fffd}', '€',
    ];
    let utf16 = |bytes: &[u8], read: fn([u8; 2]) -> u16| {
        let units: Vec<u16> = bytes.as_chunks().0.iter().map(|&unit| read(unit)).collect();
        String::from_utf16_lossy(&units)
    };
    match bytes {
        [0xfe, 0xff, text @ ..] => utf16(text, u16::from_be_bytes),
        [0xff, 0xfe, text @ ..] => utf16(text, u16::from_le_bytes),
        [0xef, 0xbb, 0xbf, text @ ..] => String::from_utf8_lossy(text).into_owned(),
        _ => bytes
            .iter()
            .map(|&byte| match byte {
                0x18..=0x1f => FROM_18[usize::from(byte - 0x18)],
                0x80..=0xa0 => FROM_80[usize::from(byte - 0x80)],
                _ => char::from(byte),
            })
            .collect(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decodes_each_kind_of_text() {
        assert_eq!(
            decode_text(b"\xfe\xff\x00E\x00\xf1\xd8\x3d\xdc\x31"),
            "Eñ🐱"
        );
        assert_eq!(decode_text(b"\xff\xfeE\x00\xf1\x00"), "Eñ");
        assert_eq!(decode_text(b"\xef\xbb\xbfE\xc3\xb1"), "Eñ");
        assert_eq!(decode_text(b"E\xf1 \x8dx\x8e \xa0\x18"), "Eñ “x” €˘");
        // Cut in the middle of a letter.
        assert_eq!(decode_text(b"\xfe\xff\x00E\x00"), "E");
    }
}
