// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! Vector pictures (SVG): how much work they need, and where their text is. Blitz draws
//! them, but it knows nothing about what is inside.

use std::{io::Cursor, ops::Range};

use blitz_dom::node::{ImageData, SvgImageData};
use image::ImageReader;
use usvg::{Group, ImageKind, Node, Paint, Path, Text, Transform};

use crate::{Error, Rect};

/// Groups inside of others.
const MAX_DEPTH: usize = 100;
/// Shapes, groups and letters. What is used many times counts every time.
const MAX_NODES: usize = 500_000;
/// What needs a picture of its own before going to the page, as if transparent.
const MAX_LAYERS: usize = 5000;
/// Pieces of the lines that are not continuous.
const MAX_DASHES: f32 = 1e6;
/// Pixels of the pictures inside, which are read each time.
const MAX_PIXELS: u64 = 150_000_000;
/// How far to look for the text of a drawing in that of the chapter.
const MAX_AHEAD: usize = 20_000;

/// Work to draw all the vector pictures of a chapter.
#[derive(Default)]
pub(super) struct Work {
    nodes: usize,
    layers: usize,
    dashes: f32,
    pixels: u64,
}

impl Work {
    /// Fails if it is too much.
    pub fn add(&mut self, tree: &usvg::Tree) -> Result<(), Error> {
        let mut waiting = vec![(tree.root(), 0)];
        while let Some((group, depth)) = waiting.pop() {
            self.nodes += 1;
            let mut inner = Vec::new();
            for node in group.children() {
                match node {
                    Node::Group(group) => {
                        let mut mask = group.mask();
                        while let Some(next) = mask {
                            self.layers += 1;
                            inner.push(next.root());
                            mask = next.mask();
                        }
                        let mut clip = group.clip_path();
                        while let Some(next) = clip {
                            self.layers += 1;
                            inner.push(next.root());
                            clip = next.clip_path();
                        }
                        self.layers += group.filters().len();
                        self.layers += usize::from(group.should_isolate());
                        inner.push(group);
                    }
                    Node::Path(path) => {
                        self.nodes += 1;
                        self.dashes += dashes(path);
                        let paints = [
                            path.fill().map(usvg::Fill::paint),
                            path.stroke().map(usvg::Stroke::paint),
                        ];
                        for paint in paints.into_iter().flatten() {
                            if let Paint::Pattern(pattern) = paint {
                                self.layers += 1;
                                inner.push(pattern.root());
                            }
                        }
                    }
                    Node::Image(image) => match image.kind() {
                        ImageKind::SVG(tree) => inner.push(tree.root()),
                        ImageKind::PNG(data)
                        | ImageKind::JPEG(data)
                        | ImageKind::GIF(data)
                        | ImageKind::WEBP(data) => {
                            let reader = ImageReader::new(Cursor::new(&**data));
                            let reader = reader.with_guessed_format().ok();
                            let size = reader.and_then(|reader| reader.into_dimensions().ok());
                            let (width, height) = size.unwrap_or_default();
                            self.pixels += u64::from(width) * u64::from(height);
                        }
                    },
                    Node::Text(text) => inner.push(text.flattened()),
                }
            }
            if depth > MAX_DEPTH
                || self.nodes + waiting.len() + inner.len() > MAX_NODES
                || self.layers > MAX_LAYERS
                || self.dashes.is_nan()
                || self.dashes > MAX_DASHES
                || self.pixels > MAX_PIXELS
            {
                return Err(Error::TooLarge);
            }
            waiting.extend(inner.into_iter().map(|group| (group, depth + 1)));
        }
        Ok(())
    }
}

fn dashes(path: &Path) -> f32 {
    let Some(dashes) = path.stroke().and_then(usvg::Stroke::dasharray) else {
        return 0.0;
    };
    let points = path.data().points();
    let length: f32 = points
        .windows(2)
        .map(|two| (two[0].x - two[1].x).hypot(two[0].y - two[1].y))
        .sum();
    length / dashes.iter().sum::<f32>() * dashes.len() as f32
}

/// The vector picture of an element.
pub(super) fn picture(node: &blitz_dom::Node) -> Option<&SvgImageData> {
    match node.element_data()?.image_data()? {
        ImageData::Svg(picture) => Some(picture),
        _ => None,
    }
}

/// A letter, or a few drawn as one.
#[derive(Clone, Debug, PartialEq)]
pub(super) struct Letter {
    /// In the text of the chapter.
    pub range: Range<usize>,
    pub bounds: Rect,
}

/// Finds the letters of a drawing in `source`, which has those of the chapter with their
/// places, without spaces. `space` is where the drawing is. If `contains`, it keeps its
/// proportions.
pub(super) fn letters(
    picture: &SvgImageData,
    space: Rect,
    contains: bool,
    source: &[(usize, char)],
) -> Vec<Letter> {
    let (mut width, mut height) = (space.right - space.left, space.bottom - space.top);
    let size = picture.tree.size();
    if contains {
        let zoom = (width / size.width()).min(height / size.height());
        (width, height) = (size.width() * zoom, size.height() * zoom);
    }
    let view = picture.viewport_transform(width, height).post_translate(
        f32::midpoint(space.left, space.right) - width / 2.0,
        f32::midpoint(space.top, space.bottom) - height / 2.0,
    );
    let mut found = Vec::new();
    let mut next = 0;
    let mut texts = Vec::new();
    read_texts(picture.tree.root(), &mut texts);
    for text in texts {
        let content: Vec<char> = text
            .chunks()
            .iter()
            .flat_map(|chunk| chunk.text().chars())
            .filter(|c| !c.is_whitespace())
            .collect();
        if content.is_empty() {
            continue;
        }
        let rest = &source[next..source.len().min(next + MAX_AHEAD + content.len())];
        let is_here =
            |place: &[(usize, char)]| place.iter().map(|&(_, c)| c).eq(content.iter().copied());
        // What is drawn twice is found only once.
        let Some(at) = rest.windows(content.len()).position(is_here) else {
            continue;
        };
        let here = &rest[at..at + content.len()];
        next += at + content.len();
        place_letters(text, view, here, &mut found);
    }
    found
}

/// How deep it can go was checked before.
fn read_texts<'a>(group: &'a Group, texts: &mut Vec<&'a Text>) {
    for node in group.children() {
        match node {
            Node::Group(group) => read_texts(group, texts),
            Node::Text(text) => texts.push(text),
            _ => {}
        }
    }
}

fn place_letters(text: &Text, view: Transform, source: &[(usize, char)], found: &mut Vec<Letter>) {
    let all = view.pre_concat(text.abs_transform());
    let glyphs: Vec<_> = text
        .layouted()
        .iter()
        .flat_map(|span| &span.positioned_glyphs)
        .collect();
    let mut next = 0;
    for (number, glyph) in glyphs.iter().enumerate() {
        let letters = glyph.text.chars().filter(|c| !c.is_whitespace());
        let count = letters.clone().count();
        let Some(here) = source
            .get(next..next + count)
            .filter(|here| !here.is_empty())
        else {
            continue;
        };
        // An accent can be a glyph of its own, with the text of its letter.
        if !here.iter().map(|&(_, c)| c).eq(letters) {
            continue;
        }
        next += count;
        let place = glyph.transform();
        let length = place.sx.hypot(place.ky);
        if length == 0.0 {
            continue;
        }
        let (x, y) = (place.sx / length, place.ky / length);
        let size = glyph.font_size();
        // Until the next one of the same line.
        let width = glyphs.get(number + 1).map(|next| {
            let next = next.transform();
            let (across, down) = (next.tx - place.tx, next.ty - place.ty);
            (across * x + down * y, down * x - across * y)
        });
        let width = width
            .filter(|&(along, away)| along > 0.0 && along < size * 2.0 && away.abs() < size / 4.0)
            .map_or(size / 2.0, |(along, _)| along);
        let mut bounds: Option<Rect> = None;
        for (along, away) in [(0.0, -0.8), (width, -0.8), (0.0, 0.25), (width, 0.25)] {
            let away = away * size;
            let (left, top) = (
                place.tx + along * x - away * y,
                place.ty + along * y + away * x,
            );
            let corner = (
                all.sx * left + all.kx * top + all.tx,
                all.ky * left + all.sy * top + all.ty,
            );
            let corner = Rect {
                left: corner.0,
                top: corner.1,
                right: corner.0,
                bottom: corner.1,
            };
            bounds = Some(bounds.map_or(corner, |bounds| bounds.union(corner)));
        }
        let (Some(bounds), (first, _), (last, c)) = (bounds, here[0], here[count - 1]) else {
            continue;
        };
        found.push(Letter {
            range: first..last + c.len_utf8(),
            bounds,
        });
    }
}
