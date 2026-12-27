// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! Finds the pages that would need too much time or memory before drawing them:
//! hayro cannot stop once it starts. It covers what damaged and hostile files do
//! most, not everything, so a program still needs its own limits.

use std::{collections::HashSet, f64::consts::SQRT_2, io::Read, panic::resume_unwind};

use flate2::read::ZlibDecoder;
use hayro::{
    hayro_interpret::{
        BlendMode, CacheKey, ClipPath, Context, Device, DrawMode, DrawProps, Image, ImageDrawProps,
        InterpreterCache, InterpreterSettings, Paint, SoftMask, StrokeProps,
        font::{Glyph, GlyphRun},
        interpret_page,
        pattern::Pattern,
    },
    hayro_syntax::{
        Pdf,
        content::ops::TypedInstruction,
        object::{Array, Dict, Name, Stream},
        page::Page,
    },
    kurbo::{Affine, BezPath, Cap, Join, PathEl, Rect, Shape},
};

use crate::Error;

/// The most bytes that a single part of the file may have once decompressed.
const MAX_STREAM: u64 = 512 << 20;
/// A stream compressed more than this is counted before it is used. The most that
/// this compression can reach is about 1030.
const SUSPICIOUS_RATIO: u64 = 100;
const SAMPLE: u64 = 64 << 10;
/// The most pixels of an image, and of one in JPEG 2000, which needs many more
/// bytes for each.
const MAX_IMAGE: u64 = 1 << 30;
const MAX_JPEG2000: u64 = 150_000_000;
/// The most parts of a page that are looked at one by one.
const MAX_PARTS: usize = 10_000;

/// From these sizes, in pixels, and this number of instructions, a page is
/// rehearsed before drawing it.
const SUSPICIOUS_SIZE: f64 = 1e6;
const SUSPICIOUS_COUNT: usize = 200_000;

// The limits of the rehearsal.
const MAX_CALLS: usize = 2_000_000;
const MAX_CURVE: f64 = 1e13;
const MAX_DASHES: f64 = 5e7;
const MAX_ROWS: f64 = 6e7;
const MAX_PATTERNS: usize = 6;

/// What a panic carries when a page goes over a limit.
pub(super) struct Exceeded;

/// Stops the work in progress. [`guard`](super::guard) turns it into an error.
pub(super) fn exceeded() -> ! {
    resume_unwind(Box::new(Exceeded))
}

/// Checks the parts of a page that are decompressed whole. It says if the page
/// has parts inside other parts, which can multiply.
pub(super) fn parts(page: &Page<'_>) -> Result<bool, Error> {
    if let Some(content) = page.raw().get::<Stream<'_>>(b"Contents") {
        stream(&content)?;
    } else if let Some(contents) = page.raw().get::<Array<'_>>(b"Contents") {
        for content in contents.filter_iter::<Stream<'_>>().take(MAX_PARTS) {
            stream(&content)?;
        }
    }
    let mut nested = false;
    let mut seen = HashSet::new();
    let mut waiting = vec![page.raw().get::<Dict<'_>>(b"Resources")];
    waiting.push(
        page.raw()
            .get::<Dict<'_>>(b"Parent")
            .and_then(|parent| parent.get(b"Resources")),
    );
    while let Some(resources) = waiting.pop() {
        let Some(resources) = resources else { continue };
        let parts = |kind: &[u8]| {
            let parts = resources.get::<Dict<'_>>(kind).unwrap_or_else(Dict::empty);
            let names: Vec<_> = parts.keys().take(MAX_PARTS).collect();
            (parts, names)
        };
        let (fonts, names) = parts(b"Font");
        nested |= names.iter().any(|name| {
            let font = fonts.get::<Dict<'_>>(&**name);
            font.and_then(|font| font.get::<Name<'_>>(b"Subtype"))
                .as_deref()
                == Some(b"Type3")
        });
        for kind in [b"XObject".as_slice(), b"Pattern"] {
            let (parts, names) = parts(kind);
            for name in names {
                let Some(part) = parts.get::<Stream<'_>>(&*name) else {
                    continue;
                };
                if seen.len() >= MAX_PARTS || !seen.insert(part.obj_id()) {
                    continue;
                }
                stream(&part)?;
                if part.dict().get::<Name<'_>>(b"Subtype").as_deref() == Some(b"Image") {
                    image(&part)?;
                } else {
                    nested = true;
                    waiting.push(part.dict().get(b"Resources"));
                }
            }
        }
    }
    Ok(nested)
}

fn image(image: &Stream<'_>) -> Result<(), Error> {
    let side = |key: &[u8]| u64::from(image.dict().get::<u32>(key).unwrap_or(0));
    let pixels = side(b"Width").saturating_mul(side(b"Height"));
    let limit = if filters(image).iter().any(|filter| filter == b"JPXDecode") {
        MAX_JPEG2000
    } else {
        MAX_IMAGE
    };
    if pixels > limit {
        return Err(Error::TooLarge);
    }
    Ok(())
}

/// The names of the ways in which a stream is compressed, in order.
fn filters(stream: &Stream<'_>) -> Vec<Vec<u8>> {
    let dict = stream.dict();
    let mut names = Vec::new();
    for key in [b"F".as_slice(), b"Filter"] {
        if let Some(name) = dict.get::<Name<'_>>(key) {
            names.push(name.to_vec());
        } else if let Some(list) = dict.get::<Array<'_>>(key) {
            names.extend(
                list.filter_iter::<Name<'_>>()
                    .take(8)
                    .map(|name| name.to_vec()),
            );
        }
    }
    names
}

/// Counts what a stream takes once decompressed, without keeping it, if it could
/// go over the limit.
fn stream(stream: &Stream<'_>) -> Result<(), Error> {
    let times = filters(stream)
        .iter()
        .take_while(|filter| matches!(filter.as_slice(), b"FlateDecode" | b"Fl"))
        .count();
    let data = stream.raw_data();
    if times == 0 || (times == 1 && data.len() as u64 * 1032 < MAX_STREAM) {
        return Ok(());
    }
    let decoder = |data| -> Box<dyn Read + '_> {
        let first: Box<dyn Read + '_> = Box::new(ZlibDecoder::new(data));
        (1..times.min(8)).fold(first, |inner, _| Box::new(ZlibDecoder::new(inner)))
    };
    let count = |data, limit| {
        // What cannot be decompressed is for hayro to decide.
        let mut total = 0;
        let mut decoder = decoder(data);
        let mut buffer = vec![0; 32 << 10];
        while total <= limit {
            match decoder.read(&mut buffer) {
                Ok(read) if read > 0 => total += read as u64,
                _ => break,
            }
        }
        total
    };
    let sample = &data[..data.len().min(SAMPLE as usize)];
    if times == 1 && count(sample, SAMPLE * SUSPICIOUS_RATIO) < SAMPLE * SUSPICIOUS_RATIO {
        return Ok(());
    }
    if count(&data, MAX_STREAM) > MAX_STREAM {
        return Err(Error::TooLarge);
    }
    Ok(())
}

/// A quick look for instructions that draw something huge, or too many of them.
pub(super) fn is_suspicious(page: &Page<'_>, transform: Affine) -> bool {
    let mut current = transform;
    let mut saved = Vec::new();
    let mut count = 0;
    let mut instructions = page.typed_operations();
    while let Some(instruction) = instructions.next() {
        count += 1;
        let largest = match instruction {
            TypedInstruction::SaveState(_) => {
                saved.push(current);
                0.0
            }
            TypedInstruction::RestoreState(_) => {
                current = saved.pop().unwrap_or(current);
                0.0
            }
            TypedInstruction::Transform(matrix) => {
                current *= Affine::new(
                    [matrix.0, matrix.1, matrix.2, matrix.3, matrix.4, matrix.5]
                        .map(|number| number.as_f64()),
                );
                1.0
            }
            TypedInstruction::LineWidth(width) => width.0.as_f64(),
            TypedInstruction::CubicTo(to) => {
                let numbers = [to.0, to.1, to.2, to.3, to.4, to.5];
                numbers
                    .iter()
                    .fold(0.0, |most, number| number.as_f64().abs().max(most))
            }
            TypedInstruction::SetTextMatrix(to) => {
                let numbers = [to.0, to.1, to.2, to.3];
                numbers
                    .iter()
                    .fold(0.0, |most, number| number.as_f64().abs().max(most))
            }
            TypedInstruction::TextFont(font) => font.1.as_f64(),
            // Its cost depends on the line, which only the rehearsal knows.
            TypedInstruction::DashPattern(dash) if dash.0.raw_iter().next().is_some() => {
                f64::INFINITY
            }
            _ => 0.0,
        };
        let large = largest != 0.0 && is_over(largest.abs() * scale(current), SUSPICIOUS_SIZE);
        if large || count > SUSPICIOUS_COUNT {
            return true;
        }
    }
    false
}

/// Not being a number is as bad as being too large.
fn is_over(size: f64, limit: f64) -> bool {
    size.is_nan() || size >= limit
}

/// How much a transform enlarges at most, or a little more.
fn scale(transform: Affine) -> f64 {
    let [a, b, c, d, ..] = transform.as_coeffs();
    a.hypot(b).max(c.hypot(d))
}

/// Goes through the page without drawing, and stops if it is too much work.
pub(super) fn rehearse(document: &Pdf, page: &Page<'_>, transform: Affine, area: Rect) {
    let mut context = Context::new(
        transform,
        area,
        &InterpreterCache::new(),
        document.xref(),
        InterpreterSettings::default(),
    );
    let mut rehearsal = Rehearsal {
        area,
        calls: 0,
        dashes: 0.0,
        rows: 0.0,
        patterns: 0,
        open: Vec::new(),
        glyphs: HashSet::new(),
    };
    interpret_page(page, &mut context, &mut rehearsal);
}

struct Rehearsal {
    area: Rect,
    calls: usize,
    dashes: f64,
    /// Rows of pixels that the edges of the shapes cross: hayro keeps them all.
    rows: f64,
    /// How many patterns are inside others here.
    patterns: usize,
    /// Glyphs that are drawings, now being drawn and already seen.
    open: Vec<u128>,
    glyphs: HashSet<u128>,
}

impl Rehearsal {
    fn call(&mut self) {
        self.calls += 1;
        if self.calls > MAX_CALLS {
            exceeded();
        }
    }

    fn shape(&mut self, path: &BezPath, transform: Affine, stroke: Option<&StrokeProps>) {
        self.call();
        let scale = scale(transform);
        let mut bounds = path.control_box();
        let mut size = bounds.width().max(bounds.height()) * scale;
        if let Some(stroke) = stroke {
            let width = f64::from(stroke.line_width).abs();
            let extent = width * f64::from(stroke.miter_limit).max(SQRT_2) / 2.0;
            bounds = bounds.inflate(extent, extent);
            size += width * scale;
        }
        let shown = transform.transform_rect_bbox(bounds);
        if shown.is_finite() && !shown.overlaps(self.area) {
            // Neither does hayro draw it.
            return;
        }
        let curves = path
            .elements()
            .iter()
            .any(|part| matches!(part, PathEl::CurveTo(..) | PathEl::QuadTo(..)));
        let round = stroke
            .is_some_and(|stroke| stroke.line_join == Join::Round || stroke.line_cap == Cap::Round);
        if let Some(stroke) = stroke {
            let period: f64 = stroke
                .dash_array
                .iter()
                .map(|part| f64::from(part.abs()))
                .sum();
            if period > 0.0 {
                self.dashes += path.perimeter(1.0 / scale.max(1e-6)) / period;
            }
        }
        if (curves || round) && is_over(size, MAX_CURVE) || is_over(self.dashes, MAX_DASHES) {
            exceeded();
        }
        self.rows += shown.intersect(self.area).height();
        if self.rows > MAX_ROWS {
            exceeded();
        }
    }
}

impl<'a> Device<'a> for Rehearsal {
    fn draw_path(&mut self, path: &BezPath, props: DrawProps<'a>, mode: &DrawMode) {
        let stroke = match mode {
            DrawMode::Stroke(stroke) | DrawMode::FillAndStroke(_, stroke) => Some(stroke),
            DrawMode::Fill(_) | DrawMode::Invisible => None,
        };
        self.shape(path, props.transform, stroke);
        if let Paint::Pattern(pattern) = &props.paint
            && let Pattern::Tiling(pattern) = &**pattern
        {
            // Each one inside another can multiply the work.
            if self.patterns >= MAX_PATTERNS {
                exceeded();
            }
            self.patterns += 1;
            pattern.interpret(self, props.transform);
            self.patterns -= 1;
        }
    }

    fn push_clip_path(&mut self, clip: &ClipPath) {
        self.shape(&clip.path, Affine::IDENTITY, None);
    }

    fn push_transparency_group(
        &mut self,
        _: f32,
        _: Option<SoftMask<'a>>,
        _: BlendMode,
        _: bool,
        _: bool,
    ) {
        self.call();
    }

    fn draw_glyph_run(&mut self, run: &GlyphRun<'_, 'a>, props: DrawProps<'a>, _: &DrawMode) {
        for glyph in run.glyphs() {
            self.call();
            // Glyphs measure about 1000 before this transform.
            if is_over(
                scale(props.transform * glyph.transform()) * 1000.0,
                MAX_CURVE,
            ) {
                exceeded();
            }
            if let Glyph::Type3(drawing) = &**glyph {
                let key = drawing.cache_key();
                if self.open.contains(&key) {
                    // A letter made of itself.
                    exceeded();
                }
                if self.glyphs.insert(key) {
                    self.open.push(key);
                    drawing.interpret(self, props.transform, glyph.transform(), &props.paint);
                    self.open.pop();
                }
            }
        }
    }

    fn draw_image(&mut self, _: Image<'a, '_>, _: ImageDrawProps<'a>) {
        self.call();
    }

    fn pop_clip(&mut self) {}
    fn pop_transparency_group(&mut self) {}
}
