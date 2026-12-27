// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! The text of a PDF page: groups the letters that hayro reports into words and
//! lines, and finds, selects and locates parts of them.

use std::{collections::HashSet, ops::Range};

use hayro::{
    hayro_interpret::{
        BlendMode, ClipPath, Context, Device, DrawMode, DrawProps, Image, ImageDrawProps,
        InterpreterCache, InterpreterSettings, SoftMask,
        font::{Glyph, GlyphRun},
        hayro_cmap::{BfString, WritingMode},
        interpret_page,
        util::TransformExt,
    },
    hayro_syntax::{
        self,
        object::{self, dict::Dict},
        page::Page,
    },
    kurbo::{self, Affine, BezPath, Point, Vec2},
};
use unicode_normalization::{UnicodeNormalization, char::is_combining_mark};

use super::{check::exceeded, decode_text};

/// The most letters read from a page. The rest are ignored.
const MAX_LETTERS: usize = 500_000;
/// The most drawing instructions gone through to read the text of a page.
const MAX_CALLS: usize = 5_000_000;
/// Fonts measure their letters in this many parts of their size.
const UNITS: f64 = 1000.0;

// How high and low the box of a letter goes, and the distances that separate
// letters. All of them are parts of the size of the font.
const ASCENT: f64 = 0.85;
const DESCENT: f64 = 0.2;
const LINE_GAP: f64 = 3.0;
const LINE_SHIFT: f64 = 0.5;

/// How far apart two words are at least, in a line that has spaces, in one that
/// does not and also adjusts its letters one by one, and in one that does neither.
const GAP_WITH_SPACES: f64 = 0.17;
const GAP_ADJUSTED: f64 = 0.12;
const GAP_EXACT: f64 = 0.08;
/// The same between Chinese or Japanese letters.
const GAP_CJK: f64 = 0.5;

/// A rectangle in points from the top left corner of the page as it is seen, the
/// same measure as [`Pdf::page_size`](crate::Pdf::page_size).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Rect {
    pub left: f32,
    pub top: f32,
    pub right: f32,
    pub bottom: f32,
}

impl Rect {
    fn union(self, other: Self) -> Self {
        Self {
            left: self.left.min(other.left),
            top: self.top.min(other.top),
            right: self.right.max(other.right),
            bottom: self.bottom.max(other.bottom),
        }
    }

    /// How far a point is on each side: zero if it is inside.
    fn distance(self, x: f32, y: f32) -> (f32, f32) {
        let outside = |low: f32, high: f32, at: f32| (low - at).max(at - high).max(0.0);
        (
            outside(self.left, self.right, x),
            outside(self.top, self.bottom, y),
        )
    }
}

/// Letters without a space between them.
#[derive(Clone, Debug, PartialEq)]
#[non_exhaustive]
pub struct Word {
    /// Its place in [`PageText::text`], in bytes.
    pub range: Range<usize>,
    pub bounds: Rect,
}

/// The text of a page and where each letter is.
#[derive(Clone, Debug, Default)]
pub struct PageText {
    text: String,
    words: Vec<Word>,
    letters: Vec<Letter>,
}

/// One character of the text that is not a space.
#[derive(Clone, Debug)]
struct Letter {
    start: usize,
    end: usize,
    line: usize,
    bounds: Rect,
    flow: Flow,
}

/// Where the next letter goes.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Flow {
    Right,
    Left,
    Down,
    Up,
}

impl PageText {
    /// The words in the order of the document, with a space between them and a
    /// line break between lines. Empty if the page is only an image.
    pub fn text(&self) -> &str {
        &self.text
    }

    pub fn words(&self) -> &[Word] {
        &self.words
    }

    /// Every place where `query` is, as ranges of [`PageText::text`]. It ignores
    /// capital letters, accents, line breaks and the hyphens that cut a word at
    /// the end of a line.
    pub fn find(&self, query: &str) -> Vec<Range<usize>> {
        let keep_hyphens = query.chars().any(|c| fold_dash(c) == '-');
        let query = Folded::new(query.trim(), true).text;
        if query.is_empty() {
            return Vec::new();
        }
        let page = Folded::new(&self.text, keep_hyphens);
        page.text
            .match_indices(&query)
            .map(|(start, found)| {
                page.origin(start).start..page.origin(start + found.len() - 1).end
            })
            .collect()
    }

    /// The word at a point of the page, if there is one.
    pub fn word_at(&self, x: f32, y: f32) -> Option<&Word> {
        self.words
            .iter()
            .find(|word| word.bounds.distance(x, y) == (0.0, 0.0))
    }

    /// The text between two points of the page, as when dragging the pointer from
    /// one to the other. A point outside of the text uses the closest letter.
    pub fn select(&self, from: (f32, f32), to: (f32, f32)) -> Range<usize> {
        let (from, to) = (self.offset_at(from), self.offset_at(to));
        from.min(to)..from.max(to)
    }

    /// The rectangles that cover a range of [`PageText::text`]: usually one for
    /// each line.
    pub fn bounds(&self, range: Range<usize>) -> Vec<Rect> {
        let mut found: Vec<(usize, Rect)> = Vec::new();
        let first = self
            .letters
            .partition_point(|letter| letter.end <= range.start);
        for letter in &self.letters[first..] {
            if letter.start >= range.end {
                break;
            }
            match found.last_mut() {
                Some((line, bounds)) if *line == letter.line && touches(*bounds, letter) => {
                    *bounds = bounds.union(letter.bounds);
                }
                _ => found.push((letter.line, letter.bounds)),
            }
        }
        found.into_iter().map(|(_, bounds)| bounds).collect()
    }

    /// The place in the text closest to a point.
    fn offset_at(&self, (x, y): (f32, f32)) -> usize {
        // Being in the same line matters more than being close.
        let distance = |letter: &Letter| {
            let (across, down) = letter.bounds.distance(x, y);
            match letter.flow {
                Flow::Right | Flow::Left => across + down * 4.0,
                Flow::Down | Flow::Up => across * 4.0 + down,
            }
        };
        let closest = self
            .letters
            .iter()
            .min_by(|a, b| distance(a).total_cmp(&distance(b)));
        let Some(letter) = closest else { return 0 };
        let middle_x = f32::midpoint(letter.bounds.left, letter.bounds.right);
        let middle_y = f32::midpoint(letter.bounds.top, letter.bounds.bottom);
        let before = match letter.flow {
            Flow::Right => x < middle_x,
            Flow::Left => x > middle_x,
            Flow::Down => y < middle_y,
            Flow::Up => y > middle_y,
        };
        if before { letter.start } else { letter.end }
    }
}

/// In a line that mixes directions, letters that follow each other in the text
/// can be far apart on the page.
fn touches(bounds: Rect, letter: &Letter) -> bool {
    let next = letter.bounds;
    let across = (next.left - bounds.right).max(bounds.left - next.right);
    let down = (next.top - bounds.bottom).max(bounds.top - next.bottom);
    let size = (next.right - next.left).max(next.bottom - next.top);
    across.max(down) <= size * LINE_GAP as f32
}

/// Text prepared to search in it, and where each part comes from.
struct Folded {
    text: String,
    /// The start of each part here and its range in the original.
    origins: Vec<(usize, Range<usize>)>,
}

impl Folded {
    fn new(original: &str, keep_hyphens: bool) -> Self {
        let mut folded = Self {
            text: String::with_capacity(original.len()),
            origins: Vec::with_capacity(original.len()),
        };
        let mut last = ' ';
        let mut letters = original.char_indices().peekable();
        while let Some((start, c)) = letters.next() {
            if c.is_whitespace() {
                let next = letters.peek().map_or(' ', |&(_, next)| next);
                // A line of Chinese or Japanese ends without a space.
                if !next.is_whitespace() && !(is_cjk(last) && is_cjk(next)) {
                    folded.push(' ', start..start + c.len_utf8());
                }
                continue;
            }
            let c = fold_dash(c);
            let end = letters.peek().map_or(original.len(), |&(next, _)| next);
            if c == '-' && last.is_alphabetic() && letters.next_if(|&(_, c)| c == '\n').is_some() {
                if keep_hyphens {
                    folded.push(c, start..end);
                }
                continue;
            }
            last = c;
            for part in std::iter::once(c).nfkd().flat_map(char::to_lowercase) {
                let part = match part {
                    '\u{300}'..='\u{36f}' => continue,
                    '‘' | '’' | '´' => '\'',
                    '“' | '”' => '"',
                    'ς' => 'σ',
                    other => other,
                };
                folded.push(part, start..end);
            }
        }
        folded
    }

    fn push(&mut self, c: char, origin: Range<usize>) {
        self.origins.push((self.text.len(), origin));
        self.text.push(c);
    }

    fn origin(&self, at: usize) -> Range<usize> {
        let after = self.origins.partition_point(|(start, _)| *start <= at);
        self.origins[after - 1].1.clone()
    }
}

fn fold_dash(c: char) -> char {
    match c {
        '\u{ad}' | '\u{2010}'..='\u{2015}' | '−' => '-',
        other => other,
    }
}

/// Chinese characters, Japanese syllables and their punctuation, which are
/// written without spaces. Korean uses them.
fn is_cjk(c: char) -> bool {
    matches!(c, '\u{3000}'..='\u{30ff}' | '\u{3400}'..='\u{9fff}' | '\u{f900}'..='\u{faff}'
        | '\u{ff00}'..='\u{ffef}' | '\u{20000}'..='\u{3ffff}')
}

/// Letters of Hebrew, Arabic and the other scripts written from right to left.
fn is_right_to_left(c: char) -> bool {
    matches!(c, '\u{590}'..='\u{8ff}' | '\u{fb1d}'..='\u{fdff}' | '\u{fe70}'..='\u{fefc}'
        | '\u{10800}'..='\u{10fff}' | '\u{1e800}'..='\u{1efff}')
        && !c.is_numeric()
}

/// Reads the text of a page.
pub(super) fn read(document: &hayro_syntax::Pdf, page: &Page<'_>) -> PageText {
    let (width, height) = page.render_dimensions();
    let area = kurbo::Rect::new(0.0, 0.0, f64::from(width), f64::from(height));
    let mut context = Context::new(
        page.initial_transform(true).to_kurbo(),
        area,
        &InterpreterCache::new(),
        document.xref(),
        // The fonts of the system are not needed to know what a letter means.
        InterpreterSettings::default(),
    );
    let mut collector = Collector {
        area,
        marks: Vec::new(),
        pieces: Vec::new(),
        seen: HashSet::new(),
        calls: 0,
    };
    interpret_page(page, &mut context, &mut collector);
    build(&collector.pieces)
}

/// What a glyph writes and where it is.
#[derive(Clone, Debug)]
struct Piece {
    /// Usually a letter, but a glyph can join several.
    text: String,
    start: Point,
    /// Where the next one is expected.
    end: Point,
    /// The direction from one to the other, with length one.
    direction: Vec2,
    /// The size of the font across the text, and along it: some documents stretch
    /// their letters.
    size: f64,
    width: f64,
    bounds: kurbo::Rect,
}

impl Piece {
    fn is_space(&self) -> bool {
        self.text.chars().all(char::is_whitespace)
    }

    fn is_right_to_left(&self) -> bool {
        self.text.chars().any(is_right_to_left)
    }

    fn is_mark(&self) -> bool {
        self.text.chars().all(is_combining_mark)
    }
}

/// Keeps the text and ignores the rest of the drawing.
struct Collector {
    area: kurbo::Rect,
    /// For each open mark of the document, the text it says that its glyphs have
    /// and the first of them.
    marks: Vec<Option<(String, usize)>>,
    pieces: Vec<Piece>,
    /// Some documents draw the same letter twice to make it bold.
    seen: HashSet<(String, i32, i64, i64)>,
    calls: usize,
}

impl Collector {
    fn call(&mut self) {
        self.calls += 1;
        if self.calls > MAX_CALLS {
            exceeded();
        }
    }

    fn add(&mut self, text: String, transform: Affine, advance: f64, size: f64, vertical: bool) {
        let [across_x, across_y, up_x, up_y, ..] = transform.as_coeffs();
        let start = transform * Point::ZERO;
        let width = if vertical {
            size
        } else {
            across_x.hypot(across_y) * UNITS
        };
        let unit = |vector: Vec2| vector / vector.hypot().max(1e-12);
        let up = unit(Vec2::new(up_x, up_y)) * size;
        let end_of_letter = transform * Point::new(advance, 0.0);
        let (direction, end) = if vertical {
            (unit(-up), start - up)
        } else {
            (unit(Vec2::new(across_x, across_y)), end_of_letter)
        };
        let bounds =
            kurbo::Rect::from_points(start + up * ASCENT, end_of_letter - up * DESCENT).union(
                kurbo::Rect::from_points(start - up * DESCENT, end_of_letter + up * ASCENT),
            );
        if !bounds.is_finite() || !size.is_finite() || !self.area.contains(bounds.center()) {
            return;
        }
        if !text.trim().is_empty() {
            // The grid depends on the size, so sizes cannot share one.
            let scale = (size * 0.1).max(1e-3).log2().floor() as i32;
            let step = f64::from(scale).exp2();
            let (x, y) = ((start.x / step) as i64, (start.y / step) as i64);
            let near = |x, y| self.seen.contains(&(text.clone(), scale, x, y));
            if (x - 1..=x + 1).any(|x| (y - 1..=y + 1).any(|y| near(x, y))) {
                return;
            }
            self.seen.insert((text.clone(), scale, x, y));
        }
        self.pieces.push(Piece {
            text,
            start,
            end,
            direction,
            size,
            width,
            bounds,
        });
    }
}

impl Device<'_> for Collector {
    fn draw_glyph_run(&mut self, run: &GlyphRun<'_, '_>, props: DrawProps<'_>, _: &DrawMode) {
        let vertical = matches!(run.writing_mode(), WritingMode::Vertical);
        let glyphs = run.glyphs();
        self.call();
        let advance = |glyph: &Glyph<'_>| {
            let advance = match glyph {
                Glyph::Outline(glyph) => glyph.advance_width(),
                Glyph::Type3(glyph) => glyph.advance_width(),
            };
            f64::from(advance.unwrap_or(500.0))
        };
        let average = glyphs.iter().map(|glyph| advance(glyph)).sum::<f64>() / glyphs.len() as f64;
        for glyph in glyphs {
            if self.pieces.len() >= MAX_LETTERS {
                return;
            }
            let transform = props.transform * glyph.transform();
            let [across_x, across_y, up_x, up_y, ..] = transform.as_coeffs();
            let mut size = up_x.hypot(up_y) * UNITS;
            if matches!(**glyph, Glyph::Type3(_)) {
                // These fonts choose their own units, so their size says nothing.
                size = across_x.hypot(across_y) * average * 2.0;
            }
            let text = match glyph.as_unicode() {
                Some(BfString::Char(c)) => clean([c]),
                Some(BfString::String(text)) => clean(text.chars()),
                // Fonts often leave out the meaning of the space.
                None if glyph.char_code() == u32::from(b' ') => " ".to_owned(),
                None => String::new(),
            };
            self.add(text, transform, advance(glyph), size, vertical);
        }
    }

    fn begin_marked_content(&mut self, _: &[u8], properties: Option<&Dict<'_>>) {
        let text = properties.and_then(|properties| {
            let text = properties.get::<object::String<'_>>(b"ActualText".as_slice())?;
            Some(clean(decode_text(text.as_ref()).chars()))
        });
        self.marks.push(text.map(|text| (text, self.pieces.len())));
    }

    fn end_marked_content(&mut self) {
        let Some(Some((text, first))) = self.marks.pop() else {
            return;
        };
        // Only for a part of a word: with more, each letter knows its place better.
        let Some((start, rest)) = self.pieces.get(first..).and_then(<[_]>::split_first) else {
            return;
        };
        if text.is_empty() || text.contains(char::is_whitespace) {
            return;
        }
        let mut whole = start.clone();
        for piece in rest {
            if !matches!(gap(&whole, piece), Some(gap) if gap < GAP_WITH_SPACES) {
                return;
            }
            whole.bounds = whole.bounds.union(piece.bounds);
            if (piece.end - whole.end).dot(whole.direction) > 0.0 {
                whole.end = piece.end;
            }
        }
        whole.text = text;
        self.pieces.truncate(first);
        self.pieces.push(whole);
    }

    fn draw_path(&mut self, _: &BezPath, _: DrawProps<'_>, _: &DrawMode) {
        self.call();
    }

    fn push_clip_path(&mut self, _: &ClipPath) {
        self.call();
    }

    fn push_transparency_group(
        &mut self,
        _: f32,
        _: Option<SoftMask<'_>>,
        _: BlendMode,
        _: bool,
        _: bool,
    ) {
    }
    fn draw_image(&mut self, _: Image<'_, '_>, _: ImageDrawProps<'_>) {}
    fn pop_clip(&mut self) {}
    fn pop_transparency_group(&mut self) {}
}

/// Separates joined letters such as "ﬁ", and leaves out what cannot be read.
fn clean(text: impl IntoIterator<Item = char>) -> String {
    let mut clean = String::new();
    for c in text {
        match c {
            '\u{fb00}'..='\u{fdff}' | '\u{fe70}'..='\u{fefc}' => {
                clean.extend(std::iter::once(c).nfkc());
            }
            '\u{ad}' => clean.push('-'),
            '\u{fffd}' | '\u{feff}' | '\u{200b}' | '\u{e000}'..='\u{f8ff}' => {}
            c if c.is_whitespace() => clean.push(' '),
            c if c.is_control() => {}
            c => clean.push(c),
        }
    }
    clean
}

/// The space between two pieces of the same line, in parts of their size, or
/// nothing if they are in different lines.
fn gap(last: &Piece, next: &Piece) -> Option<f64> {
    let size = last.size.max(next.size).max(1e-6);
    if last.direction.dot(next.direction) < 0.95 {
        return None;
    }
    let jump = next.start - last.end;
    if (last.direction.cross(jump) / size).abs() > LINE_SHIFT {
        return None;
    }
    let width = last.width.max(next.width).max(1e-6);
    let forward = last.direction.dot(jump) / width;
    // Hebrew and Arabic can come from right to left too.
    let backward = last.direction.dot(last.start - next.end) / width;
    let gap = if forward < -0.6
        && backward > -0.6
        && (last.is_right_to_left() || next.is_right_to_left())
    {
        backward
    } else {
        forward
    };
    (-1.0..LINE_GAP).contains(&gap).then_some(gap)
}

/// Old LaTeX documents draw "é" as an accent and then a letter over it.
fn join_accent(accent: &Piece, letter: &Piece) -> Option<Piece> {
    let mark = match accent.text.as_str() {
        "`" => '\u{300}',
        "´" => '\u{301}',
        "^" | "ˆ" => '\u{302}',
        "~" | "˜" => '\u{303}',
        "¯" => '\u{304}',
        "˘" => '\u{306}',
        "˙" => '\u{307}',
        "¨" => '\u{308}',
        "˚" => '\u{30a}',
        "˝" => '\u{30b}',
        "ˇ" => '\u{30c}',
        "¸" => '\u{327}',
        "˛" => '\u{328}',
        _ => return None,
    };
    let base = match letter.text.as_str() {
        "ı" => "i",
        "ȷ" => "j",
        text => text,
    };
    let center = (accent.start.to_vec2() + accent.end.to_vec2()) / 2.0;
    let along = |point: Vec2| letter.direction.dot(point);
    let inside = along(letter.start.to_vec2())..along(letter.end.to_vec2());
    if !base.chars().all(char::is_alphabetic)
        || !inside.contains(&along(center))
        || gap(accent, letter).is_none()
    {
        return None;
    }
    let text: String = base.chars().chain([mark]).nfc().collect();
    (text.chars().count() == base.chars().count()).then(|| Piece {
        text,
        ..letter.clone()
    })
}

/// Turns the pieces, in the order of the document, into text.
fn build(pieces: &[Piece]) -> PageText {
    let mut page = PageText::default();
    let mut line: Vec<Piece> = Vec::new();
    for piece in pieces.iter().filter(|piece| !piece.text.is_empty()) {
        if let Some(last) = line.last() {
            if let Some(joined) = join_accent(last, piece) {
                line.pop();
                line.push(joined);
                continue;
            }
            if gap(last, piece).is_none() {
                page.add_line(std::mem::take(&mut line));
            }
        }
        line.push(piece.clone());
    }
    page.add_line(line);
    page
}

impl PageText {
    fn add_line(&mut self, mut line: Vec<Piece>) {
        let mixed = line.iter().any(Piece::is_right_to_left);
        if mixed {
            line = reading_order(line);
        }
        let number = self.letters.last().map_or(0, |letter| letter.line + 1);
        let word_gap = word_gap(&line);
        let mut last: Option<&Piece> = None;
        let mut space = false;
        for piece in &line {
            if piece.is_space() {
                space = true;
                continue;
            }
            if let Some(last) = last {
                let limit = if is_cjk_piece(last) && is_cjk_piece(piece) {
                    GAP_CJK
                } else {
                    word_gap
                };
                space |= distance(last, piece) > limit;
            }
            if last.is_none() && !self.text.is_empty() {
                self.text.push('\n');
            } else if space && last.is_some() {
                self.text.push(' ');
            }
            self.add_piece(piece, number, last.is_none() || space);
            last = Some(piece);
            space = false;
        }
    }

    fn add_piece(&mut self, piece: &Piece, line: usize, mut new_word: bool) {
        let count = piece.text.chars().count() as f64;
        let flow = flow(piece);
        for (index, c) in piece.text.chars().enumerate() {
            if c.is_whitespace() {
                if !new_word {
                    self.text.push(' ');
                }
                new_word = true;
                continue;
            }
            let bounds = part(
                piece.bounds,
                flow,
                index as f64 / count,
                (index + 1) as f64 / count,
            );
            let start = self.text.len();
            self.text.push(c);
            let end = self.text.len();
            self.letters.push(Letter {
                start,
                end,
                line,
                bounds,
                flow,
            });
            match self.words.last_mut() {
                Some(word) if !new_word => {
                    word.range.end = end;
                    word.bounds = word.bounds.union(bounds);
                }
                _ => self.words.push(Word {
                    range: start..end,
                    bounds,
                }),
            }
            new_word = false;
        }
    }
}

/// How far apart two words of this line are at least.
fn word_gap(line: &[Piece]) -> f64 {
    let mut gaps: Vec<f64> = line
        .windows(2)
        .filter(|pair| !pair[0].is_space() && !pair[1].is_space())
        .map(|pair| distance(&pair[0], &pair[1]))
        .collect();
    if gaps.is_empty() {
        return GAP_WITH_SPACES;
    }
    gaps.sort_by(f64::total_cmp);
    let usual = gaps[gaps.len() / 2];
    let same = gaps
        .iter()
        .filter(|gap| (*gap - usual).abs() < 0.01)
        .count();
    let regular = same * 10 >= gaps.len() * 6;
    let letters = line
        .iter()
        .filter(|piece| piece.text.chars().all(char::is_alphabetic));
    // Titles can have their letters separated: "T I T L E".
    let spread = if regular && gaps.len() >= 4 && letters.count() * 10 >= line.len() * 7 {
        usual.clamp(0.0, 0.6)
    } else {
        0.0
    };
    let limit = if line.iter().any(Piece::is_space) {
        GAP_WITH_SPACES
    } else if regular && usual.abs() < 0.01 {
        GAP_EXACT
    } else {
        GAP_ADJUSTED
    };
    spread + limit
}

fn is_cjk_piece(piece: &Piece) -> bool {
    piece.text.chars().all(is_cjk)
}

fn flow(piece: &Piece) -> Flow {
    let Vec2 { x, y } = piece.direction;
    match (x.abs() >= y.abs(), piece.is_right_to_left()) {
        (true, reversed) if (x > 0.0) != reversed => Flow::Right,
        (true, _) => Flow::Left,
        (false, reversed) if (y > 0.0) != reversed => Flow::Down,
        (false, _) => Flow::Up,
    }
}

/// A part of a box, from 0 to 1 in the direction of the text.
fn part(bounds: kurbo::Rect, flow: Flow, from: f64, to: f64) -> Rect {
    let (mut left, mut right, mut top, mut bottom) = (bounds.x0, bounds.x1, bounds.y0, bounds.y1);
    let (width, height) = (bounds.width(), bounds.height());
    match flow {
        Flow::Right => (left, right) = (left + width * from, left + width * to),
        Flow::Left => (left, right) = (right - width * to, right - width * from),
        Flow::Down => (top, bottom) = (top + height * from, top + height * to),
        Flow::Up => (top, bottom) = (bottom - height * to, bottom - height * from),
    }
    Rect {
        left: left as f32,
        top: top as f32,
        right: right as f32,
        bottom: bottom as f32,
    }
}

/// The empty space between two pieces of a line, whichever goes first.
fn distance(a: &Piece, b: &Piece) -> f64 {
    let along = |point: Point| a.direction.dot(point.to_vec2());
    let after = along(b.start) - along(a.end);
    let before = along(a.start) - along(b.end);
    after.max(before) / a.width.max(b.width).max(1e-6)
}

/// Puts a line with Hebrew or Arabic in the order in which it is read, from the
/// place of each letter: documents save them in either direction.
fn reading_order(line: Vec<Piece>) -> Vec<Piece> {
    let direction = line[0].direction;
    let center = |piece: &Piece| direction.dot((piece.start.to_vec2() + piece.end.to_vec2()) / 2.0);
    let (marks, mut letters): (Vec<_>, Vec<_>) = line.into_iter().partition(Piece::is_mark);
    letters.sort_by(|a, b| center(a).total_cmp(&center(b)));
    // Vowels and other marks go after the letter that has them.
    let mut marked: Vec<Vec<Piece>> = vec![Vec::new(); letters.len()];
    for mark in marks {
        let at = center(&mark);
        let next = letters.partition_point(|letter| center(letter) < at);
        let far = |index: usize| {
            letters
                .get(index)
                .filter(|letter| !letter.is_space())
                .map_or(f64::INFINITY, |letter| (center(letter) - at).abs())
        };
        let previous = next.saturating_sub(1);
        let closest = if far(previous) <= far(next) {
            previous
        } else {
            next
        };
        if let Some(marks) = marked.get_mut(closest) {
            marks.push(mark);
        }
    }
    let count = |test: fn(char) -> bool| {
        let characters = letters.iter().flat_map(|piece| piece.text.chars());
        characters.filter(|&c| test(c)).count()
    };
    let right_to_left =
        count(is_right_to_left) >= count(|c| c.is_alphabetic() && !is_right_to_left(c));

    // Parts of a single direction. Spaces and signs belong to the letters around
    // them, or to the direction of the line if those are different.
    let strong = |piece: &Piece| {
        if piece.is_right_to_left() {
            Some(true)
        } else {
            piece
                .text
                .chars()
                .any(char::is_alphanumeric)
                .then_some(false)
        }
    };
    let kinds: Vec<_> = letters.iter().map(strong).collect();
    let mut before = Vec::with_capacity(kinds.len());
    let mut last = None;
    for kind in &kinds {
        last = kind.or(last);
        before.push(last);
    }
    let mut after = vec![None; kinds.len()];
    last = None;
    for (index, kind) in kinds.iter().enumerate().rev() {
        last = kind.or(last);
        after[index] = last;
    }
    let mut runs: Vec<(bool, Vec<Vec<Piece>>)> = Vec::new();
    for (index, (letter, marks)) in letters.into_iter().zip(marked).enumerate() {
        let reversed = match (before[index], after[index]) {
            (Some(before), Some(after)) if before == after => before,
            _ => right_to_left,
        };
        let group = std::iter::once(letter).chain(marks).collect();
        match runs.last_mut() {
            Some((direction, run)) if *direction == reversed => run.push(group),
            _ => runs.push((reversed, vec![group])),
        }
    }
    for (reversed, run) in &mut runs {
        if *reversed {
            run.reverse();
        }
    }
    if right_to_left {
        runs.reverse();
    }
    runs.into_iter()
        .flat_map(|(_, run)| run)
        .flatten()
        .collect()
}
