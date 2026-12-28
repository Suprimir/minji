// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! What a chapter can have. Blitz needs too much time, memory or stack over these
//! limits, and some of its errors would end the whole program. In 35 real books the
//! most were 24 levels, 20,000 elements, 2 MB and words of 167 letters.

use std::{
    io::Cursor,
    time::{Duration, Instant},
};

use blitz_dom::{BaseDocument, NodeData, node::ImageData};
use image::{ImageFormat, ImageReader};

use super::{
    css, dom,
    drawing::{self, Work},
    fonts,
    pages::places,
    references,
};
use crate::{Error, Image, image::MAX_PIXELS, xml, xml::Element};

/// Bytes of the file of a chapter.
pub(super) const MAX_CHAPTER: u64 = 16 << 20;
/// Elements inside of others.
const MAX_DEPTH: usize = 64;
/// The same before knowing which tags close alone.
const MAX_OPEN: usize = 8000;
/// Words in a tag, which are more than its attributes.
const MAX_ATTRIBUTES: usize = 10_000;
/// Elements and texts.
const MAX_NODES: usize = 200_000;
/// Blitz takes a time for each one that grows with how many there are.
const MAX_LINE_BREAKS: usize = 30_000;
const MAX_SHADOWS: usize = 500;
/// How many times the length of a border can be its width: it is drawn dot by dot.
const MAX_DOTS: f32 = 1e6;
/// Selectors of one rule.
const MAX_SELECTORS: usize = 5000;
/// Slow selectors for each element.
const MAX_SLOW: usize = 5_000_000;
/// Elements from which some selectors take too long.
const LARGE: usize = 10_000;
/// For the rules of the book that Minji applies itself.
const MAX_TIME: Duration = Duration::from_secs(1);
const MAX_TEXT: usize = 8 << 20;
/// Text without a space, which cannot be cut in lines.
const MAX_WORD: usize = 50_000;
/// Pixels of all the pictures of a chapter together.
const MAX_ALL_PIXELS: u64 = 150_000_000;

/// Looks at the tags before making anything with them.
pub(super) fn check_markup(text: &str) -> Result<(), Error> {
    let (depth, attributes) = xml::measure(text);
    if depth > MAX_OPEN || attributes > MAX_ATTRIBUTES {
        return Err(Error::TooLarge);
    }
    Ok(())
}

pub(super) fn check(document: &BaseDocument) -> Result<(), Error> {
    let mut waiting: Vec<_> = document
        .try_root_element()
        .map(|root| (root.id, 1))
        .into_iter()
        .collect();
    let (mut nodes, mut size, mut line_breaks) = (0, 0, 0);
    while let Some((id, depth)) = waiting.pop() {
        let Some(node) = document.get_node(id) else {
            continue;
        };
        nodes += 1;
        let name = node.element_data().map(|element| &*element.name.local);
        // Their text is not shown.
        if name.is_some_and(|name| name == "style" || name == "script") {
            continue;
        }
        if let NodeData::Text(text) = &node.data {
            size += text.content.len();
            let mut words = text.content.split_whitespace();
            if words.any(|word| word.len() > MAX_WORD) {
                return Err(Error::TooLarge);
            }
        }
        if name == Some("br") {
            line_breaks += 1;
        }
        if depth > MAX_DEPTH
            || line_breaks > MAX_LINE_BREAKS
            || nodes > MAX_NODES
            || size > MAX_TEXT
        {
            return Err(Error::TooLarge);
        }
        waiting.extend(node.children.iter().map(|&child| (child, depth + 1)));
    }
    Ok(())
}

/// Empties the vector pictures that would never end, so the rest can be read.
pub(super) fn empty_endless(document: &mut BaseDocument) {
    for svg in dom::named(document, &["svg"]) {
        if references::is_endless(document, svg) {
            document.mutate().remove_and_drop_all_children(svg);
        }
    }
}

/// Looks at what would be too slow to draw, once everything has its place.
pub(super) fn check_drawing(document: &BaseDocument) -> Result<(), Error> {
    let mut shadows = 0;
    let mut work = Work::default();
    for place in places(document) {
        let Some(node) = document.get_node(place.node) else {
            continue;
        };
        if let Some(picture) = drawing::picture(node) {
            work.add(&picture.tree)?;
        }
        let behind = node
            .element_data()
            .map(|element| &element.background_images);
        for picture in behind.into_iter().flatten().flatten() {
            if let ImageData::Svg(picture) = &picture.image {
                work.add(&picture.tree)?;
            }
        }
        let Some(style) = node.primary_styles() else {
            continue;
        };
        shadows += style.get_effects().box_shadow.0.len();
        shadows += style.get_inherited_text().text_shadow.0.len();
        let layout = node.final_layout();
        let border = &layout.border;
        let sides = [border.left, border.right, border.top, border.bottom];
        let thinnest = sides.into_iter().filter(|side| *side > 0.0);
        let thinnest = thinnest.fold(f32::INFINITY, f32::min);
        let length = layout.size.width + layout.size.height;
        if shadows > MAX_SHADOWS || length / thinnest > MAX_DOTS {
            return Err(Error::TooLarge);
        }
    }
    Ok(())
}

/// Says which rules to apply. Those that are left out only change the look.
pub(super) struct Budget {
    start: Instant,
    elements: usize,
    slow: usize,
}

impl Budget {
    pub fn new(document: &BaseDocument) -> Self {
        Self {
            start: Instant::now(),
            elements: dom::elements(document).count(),
            slow: 0,
        }
    }

    /// Whether Blitz can use a style sheet.
    pub fn allows_sheet(&mut self, sheet: &str) -> bool {
        let (selectors, slow) = css::cost(sheet);
        self.slow += slow;
        selectors <= MAX_SELECTORS && self.slow * self.elements <= MAX_SLOW
    }

    pub fn allows(&self, selectors: &str) -> bool {
        !(css::is_slow(selectors) && self.elements > LARGE) && self.start.elapsed() < MAX_TIME
    }
}

/// Makes a file safe for Blitz: nothing if it is a picture that needs too much memory.
/// `pixels` counts those of the whole chapter.
pub(super) fn check_file(bytes: Vec<u8>, pixels: &mut u64) -> Option<Vec<u8>> {
    let reader = ImageReader::new(Cursor::new(&bytes))
        .with_guessed_format()
        .ok()?;
    let Some(format) = reader.format() else {
        // A compressed picture could be of any size.
        if bytes.starts_with(&[0x1f, 0x8b]) {
            return None;
        }
        // A vector picture, a font or a style sheet.
        let is_svg = bytes.windows(4).take(4096).any(|part| part == b"<svg");
        let is_deep = is_svg && xml::measure(&xml::decode(&bytes)).0 > MAX_DEPTH;
        let is_too_much = is_deep || is_svg && references::is_file_endless(&bytes);
        let is_too_much = is_too_much || fonts::is_useless(&bytes);
        return (!is_too_much).then_some(bytes);
    };
    if format == ImageFormat::WebP {
        // Blitz does not know this format.
        let image = Image::decode(&bytes).ok()?;
        *pixels += u64::from(image.width()) * u64::from(image.height());
        let mut png = Vec::new();
        image.write_png(&mut png).ok()?;
        return (*pixels <= MAX_ALL_PIXELS).then_some(png);
    }
    let (width, height) = reader.into_dimensions().ok()?;
    let size = u64::from(width) * u64::from(height);
    *pixels += size;
    (size <= MAX_PIXELS && *pixels <= MAX_ALL_PIXELS).then_some(bytes)
}

/// In CSS pixels.
pub(super) fn picture_size(bytes: &[u8]) -> Option<(f32, f32)> {
    let reader = ImageReader::new(Cursor::new(bytes)).with_guessed_format();
    let (width, height) = match reader.ok().and_then(|reader| reader.into_dimensions().ok()) {
        Some((width, height)) => (width as f32, height as f32),
        None => {
            let xml = Element::parse(bytes);
            let view = xml.find("svg")?.attribute("viewBox")?;
            let mut sides = view
                .split([' ', ','])
                .filter(|side| !side.is_empty())
                .skip(2);
            (sides.next()?.parse().ok()?, sides.next()?.parse().ok()?)
        }
    };
    let fits = |side: f32| (1.0..=f32::from(u16::MAX)).contains(&side);
    (fits(width) && fits(height)).then_some((width, height))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn leaves_out_pictures_that_need_too_much() {
        let mut picture = Cursor::new(Vec::new());
        let pixels = image::RgbImage::new(2, 2);
        pixels.write_to(&mut picture, ImageFormat::Png).unwrap();
        let picture = picture.into_inner();
        // The size in the header.
        let sized = |side: u32| {
            let mut picture = picture.clone();
            picture[16..20].copy_from_slice(&side.to_be_bytes());
            picture[20..24].copy_from_slice(&side.to_be_bytes());
            let crc = crc(&picture[12..29]);
            picture[29..33].copy_from_slice(&crc.to_be_bytes());
            picture
        };
        assert!(check_file(sized(60_000), &mut 0).is_none());
        // Each one fits, but not all of them.
        let mut pixels = 0;
        let fit = (0..20).filter(|_| check_file(sized(5000), &mut pixels).is_some());
        assert_eq!(fit.count(), 6);

        let deep = format!("<svg>{}", "<g>".repeat(1000));
        assert!(check_file(deep.into_bytes(), &mut 0).is_none());
        assert!(check_file(b"<svg><g/></svg>".to_vec(), &mut 0).is_some());
        assert!(check_file(vec![0x1f, 0x8b, 8], &mut 0).is_none());
    }

    fn crc(bytes: &[u8]) -> u32 {
        !bytes.iter().fold(u32::MAX, |crc, byte| {
            (0..8).fold(crc ^ u32::from(*byte), |crc, _| {
                (crc >> 1) ^ (0xEDB8_8320 * (crc & 1))
            })
        })
    }
}
