// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! The text of a chapter. Places in it count all the text of the body as the file has
//! it, with its line breaks and what is not seen. They do not depend on the layout, so
//! they can be saved.

use std::{
    collections::{HashMap, HashSet},
    ops::Range,
};

use blitz_dom::{
    BaseDocument, Node, NodeData, NodeId, local_name,
    node::{Affinity, TextBrush, TextLayout},
};
use parley::layout::{Cluster, ClusterSide, Line, PositionedLayoutItem};

use super::{
    dom,
    drawing::{self, Letter},
    hyphens::{Added, Hyphen},
    math,
    pages::places,
    ruby::Reading,
    vertical::Turn,
};
use crate::{
    Rect,
    search::{self, is_cjk},
};

/// These start a line of text even if they are not blocks.
const LINES: [&str; 6] = ["br", "td", "th", "tr", "li", "hr"];

/// Blitz knows nodes by this number in its layouts.
type Layout = TextLayout;

/// The text of the chapter, which does not change with the layout.
#[derive(Default)]
pub(super) struct Text {
    pub raw: String,
    parts: Vec<Part>,
    by_node: HashMap<NodeId, usize>,
    /// The text as it is read: without what is hidden, with one space between words
    /// and a line break between paragraphs.
    shown: String,
    /// Where each piece of `shown` starts, there and in `raw`.
    origins: Vec<(usize, usize)>,
    links: Vec<Link>,
    pictures: Vec<NodeId>,
    /// Elements with a name, and the text at their start.
    names: HashMap<String, (NodeId, usize)>,
}

/// The text between two tags.
struct Part {
    node: NodeId,
    start: usize,
    /// The same in UTF-16.
    start_16: usize,
    size: usize,
    starts_line: bool,
    /// Such as the cells of a formula.
    starts_word: bool,
    keeps_spaces: bool,
    /// The soft hyphens that the document has and the book does not.
    added: Added,
    /// It is the reading of other letters, which is not read with them.
    is_reading: bool,
}

struct Link {
    reference: String,
    range: Range<usize>,
    pictures: Vec<NodeId>,
}

/// Where the text is with the present layout.
#[derive(Default)]
pub(super) struct Lines {
    blocks: Vec<Block>,
    /// The block of each part of the text.
    of_parts: Vec<Option<usize>>,
    boxes: HashMap<NodeId, Rect>,
    /// The text inside of vector pictures, in the order of the chapter.
    drawn: Vec<Letter>,
    pub hyphens: Vec<Hyphen>,
    pub readings: Vec<Placed>,
}

/// A reading in its place.
pub(super) struct Placed {
    pub node: NodeId,
    /// Where its text starts.
    pub start: (f32, f32),
    /// The height of the middle of its letters.
    pub middle: f32,
}

struct Block {
    node: NodeId,
    /// Where its lines start.
    left: f32,
    top: f32,
    bounds: Rect,
}

enum Step {
    Enter(NodeId),
    Leave(NodeId),
}

impl Part {
    fn range(&self) -> Range<usize> {
        self.start..self.start + self.size
    }
}

impl Text {
    /// `ours` are the elements that are not of the book.
    pub fn read(
        document: &BaseDocument,
        ours: &HashSet<NodeId>,
        mut hyphens: HashMap<NodeId, Added>,
    ) -> Self {
        let mut text = Self::default();
        let body = dom::first_named(document, "body");
        let Some(body) = body.or(document.try_root_element().map(|root| root.id)) else {
            return text;
        };
        let mut size_16 = 0;
        let mut starts_line = true;
        let mut starts_word = false;
        let mut preformatted = 0;
        let mut readings = 0;
        let mut open_links = Vec::new();
        let mut steps = vec![Step::Enter(body)];
        while let Some(step) = steps.pop() {
            let (Step::Enter(id) | Step::Leave(id)) = step;
            let Some(node) = document.get_node(id).filter(|_| !ours.contains(&id)) else {
                continue;
            };
            if let NodeData::Text(data) = &node.data {
                let added = hyphens.remove(&id).unwrap_or_default();
                let content = &added.remove(&data.content);
                text.by_node.insert(id, text.parts.len());
                text.parts.push(Part {
                    node: id,
                    start: text.raw.len(),
                    start_16: size_16,
                    size: content.len(),
                    starts_line: std::mem::take(&mut starts_line),
                    starts_word: std::mem::take(&mut starts_word),
                    keeps_spaces: preformatted > 0,
                    added,
                    is_reading: readings > 0,
                });
                text.raw.push_str(content);
                size_16 += content.encode_utf16().count();
                continue;
            }
            let Some(element) = node.element_data() else {
                continue;
            };
            let name = &*element.name.local;
            starts_line |= LINES.contains(&name)
                || name == "mtr"
                || name != "rt"
                    && name != "ruby"
                    && !math::is_name(name)
                    && !math::is_letters(node)
                    && node.is_or_contains_block();
            starts_word |= name == "mtd";
            // In a vector picture each line can be apart without a space between.
            let is_apart = || text.raw.ends_with(char::is_whitespace);
            starts_line |= name == "text"
                || name == "tspan" && element.attr(local_name!("y")).is_some() && !is_apart();
            let at = text.raw.len();
            let is_reading = usize::from(["rt", "rp", "rtc"].contains(&name));
            if let Step::Leave(_) = step {
                readings -= is_reading;
                preformatted -= usize::from(name == "pre");
                if name == "a"
                    && element.attr(local_name!("href")).is_some()
                    && let Some(link) = open_links.pop()
                {
                    let link: &mut Link = &mut text.links[link];
                    link.range.end = at;
                }
                continue;
            }
            readings += is_reading;
            preformatted += usize::from(name == "pre");
            for key in [local_name!("id"), local_name!("name")] {
                if let Some(name) = element.attr(key) {
                    text.names.entry(name.to_owned()).or_insert((id, at));
                }
            }
            if name == "a"
                && let Some(reference) = element.attr(local_name!("href"))
            {
                open_links.push(text.links.len());
                text.links.push(Link {
                    reference: reference.to_owned(),
                    range: at..at,
                    pictures: Vec::new(),
                });
            }
            if name == "img" || name == "svg" {
                text.pictures.push(id);
                if let Some(&link) = open_links.last() {
                    text.links[link].pictures.push(id);
                }
            }
            steps.push(Step::Leave(id));
            steps.extend(node.children.iter().rev().map(|&child| Step::Enter(child)));
        }
        text
    }

    /// Leaves the text of the document as in the book.
    pub fn remove_hyphens(&mut self, document: &mut BaseDocument) {
        let mut mutator = document.mutate();
        for part in &mut self.parts {
            if !std::mem::take(&mut part.added).is_empty() {
                mutator.set_node_text(part.node, &self.raw[part.range()]);
            }
        }
    }

    pub fn set_hyphens(&mut self, mut hyphens: HashMap<NodeId, Added>) {
        for part in &mut self.parts {
            part.added = hyphens.remove(&part.node).unwrap_or_default();
        }
    }

    /// Prepares the text as it is read. `lines` says what is hidden.
    pub fn show(&mut self, lines: &Lines) {
        let mut starts_line = false;
        let mut starts_word = false;
        let mut pieces = Vec::new();
        for (part, block) in self.parts.iter().zip(&lines.of_parts) {
            starts_line |= part.starts_line;
            starts_word |= part.starts_word;
            if part.is_reading || block.is_none() && lines.drawn(part.range()).is_empty() {
                continue;
            }
            for (at, c) in self.raw[part.start..part.start + part.size].char_indices() {
                pieces.push((
                    part.start + at,
                    c,
                    part.keeps_spaces,
                    starts_line,
                    starts_word,
                ));
                if !c.is_whitespace() || part.keeps_spaces {
                    starts_line = false;
                    starts_word = false;
                }
            }
        }
        for (at, c, keeps_spaces, starts_line, starts_word) in pieces {
            // A soft hyphen only says where the word could be cut.
            if c == '\u{ad}' {
                continue;
            }
            let last = self.shown.chars().next_back();
            let is_apart = last.is_none_or(char::is_whitespace);
            if c.is_whitespace() && !keeps_spaces {
                if !is_apart && !starts_line {
                    self.push(' ', at);
                }
                continue;
            }
            if starts_line && last.is_some_and(|last| last != '\n') {
                self.push('\n', at);
            } else if starts_word && !is_apart {
                self.push(' ', at);
            }
            self.push(c, at);
        }
    }

    fn push(&mut self, c: char, at: usize) {
        let place = self.shown.len();
        let follows = |&(shown, raw): &(usize, usize)| place - shown == at - raw;
        if !self.origins.last().is_some_and(follows) {
            self.origins.push((place, at));
        }
        self.shown.push(c);
    }

    /// From a place in `shown` to the same one in `raw`.
    fn raw_at(&self, shown: usize) -> usize {
        let next = self.origins.partition_point(|origin| origin.0 <= shown);
        let origin = next.checked_sub(1).map(|at| self.origins[at]);
        origin.map_or(0, |(start, raw)| raw + shown - start)
    }

    /// The opposite: what is not shown is at the start of what follows.
    fn shown_at(&self, raw: usize) -> usize {
        let next = self.origins.partition_point(|origin| origin.1 <= raw);
        let end = self
            .origins
            .get(next)
            .map_or(self.shown.len(), |next| next.0);
        let origin = next.checked_sub(1).map(|at| self.origins[at]);
        origin.map_or(0, |(shown, start)| {
            shown.saturating_add(raw - start).min(end)
        })
    }

    pub fn find(&self, query: &str) -> Vec<Range<usize>> {
        search::find(&self.shown, query)
            .into_iter()
            .map(|found| self.raw_at(found.start)..self.raw_at(found.end - 1) + 1)
            .collect()
    }

    pub fn copy(&self, range: Range<usize>) -> &str {
        let shown = self.shown_at(range.start)..self.shown_at(range.end);
        self.shown.get(shown).unwrap_or_default().trim()
    }

    pub fn utf16_at(&self, at: usize) -> usize {
        let next = self.parts.partition_point(|part| part.start <= at);
        let Some(part) = next.checked_sub(1).map(|part| &self.parts[part]) else {
            return 0;
        };
        let content = &self.raw[part.start..part.start + part.size];
        let before = content
            .char_indices()
            .take_while(|(place, _)| part.start + place < at);
        part.start_16 + before.map(|(_, c)| c.len_utf16()).sum::<usize>()
    }

    pub fn byte_at(&self, at: usize) -> usize {
        let next = self.parts.partition_point(|part| part.start_16 <= at);
        let Some(part) = next.checked_sub(1).map(|part| &self.parts[part]) else {
            return 0;
        };
        let content = &self.raw[part.start..part.start + part.size];
        let mut place = part.start_16;
        for (size, c) in content.char_indices() {
            if place >= at {
                return part.start + size;
            }
            place += c.len_utf16();
        }
        part.start + part.size
    }

    /// The letters inside of an element with their places, without spaces.
    fn inside(&self, document: &BaseDocument, element: NodeId) -> Vec<(usize, char)> {
        let mut letters = Vec::new();
        let mut waiting = vec![element];
        while let Some(id) = waiting.pop() {
            if let Some(&part) = self.by_node.get(&id) {
                let part = self.parts[part].range();
                let content = self.raw[part.clone()].char_indices();
                let content = content.filter(|(_, c)| !c.is_whitespace());
                letters.extend(content.map(|(at, c)| (part.start + at, c)));
            }
            let Some(node) = document.get_node(id) else {
                continue;
            };
            let name = node.element_data().map(|element| &*element.name.local);
            if name != Some("style") {
                waiting.extend(node.children.iter().rev());
            }
        }
        letters
    }

    /// The first letter that is seen from a place on.
    fn letter_from(&self, at: usize) -> Option<Range<usize>> {
        let start = self.shown_at(at);
        let rest = self.shown.get(start..)?;
        let (before, c) = rest.char_indices().find(|(_, c)| !c.is_whitespace())?;
        let raw = self.raw_at(start + before);
        Some(raw..raw + c.len_utf8())
    }
}

impl Lines {
    /// The place of an element.
    pub fn place(&self, node: NodeId) -> Option<Rect> {
        self.boxes.get(&node).copied()
    }

    /// Makes the place of an element cover that of another one.
    pub fn join(&mut self, node: NodeId, other: NodeId) {
        let Some(other) = self.place(other) else {
            return;
        };
        self.boxes.entry(node).and_modify(|place| {
            place.left = place.left.min(other.left);
            place.top = place.top.min(other.top);
            place.right = place.right.max(other.right);
            place.bottom = place.bottom.max(other.bottom);
        });
    }

    /// The elements with text, and where it starts.
    pub fn texts(&self) -> impl Iterator<Item = (NodeId, (f32, f32))> {
        self.blocks
            .iter()
            .map(|block| (block.node, (block.left, block.top)))
    }

    /// `contains` says that pictures keep their proportions.
    pub fn read(
        document: &BaseDocument,
        text: &Text,
        readings: &[Reading],
        contains: bool,
    ) -> Self {
        let mut lines = Self::default();
        let turn = Turn::of(document);
        let mut of_nodes = HashMap::new();
        for place in places(document) {
            let Some(node) = document.get_node(place.node) else {
                continue;
            };
            let bounds = place.bounds;
            if bounds.bottom > bounds.top {
                lines.boxes.insert(place.node, bounds);
            }
            if let Some(picture) = drawing::picture(node) {
                let source = text.inside(document, place.node);
                if !source.is_empty() {
                    let space = turn.back(place.inside);
                    let letters = drawing::letters(picture, space, contains, &source);
                    lines.drawn.extend(letters.into_iter().map(|letter| Letter {
                        bounds: turn.turned(letter.bounds),
                        ..letter
                    }));
                }
            }
            let name = node.element_data().map(|element| &*element.name.local);
            if let Some(text) = text_of(node).filter(|_| name != Some("rt")) {
                let (mut left, mut top) = (place.inside.left, place.inside.top + text.block_offset);
                if turn == Turn::default() {
                    left += text.content_box_subpixel_offset.x;
                    top += text.content_box_subpixel_offset.y;
                    Hyphen::find(document, text, (left, top), &mut lines.hyphens);
                }
                of_nodes.insert(place.node, lines.blocks.len());
                lines.blocks.push(Block {
                    node: place.node,
                    left,
                    top,
                    bounds,
                });
            }
        }
        // The block of a part is one of the elements around it.
        let block_of = |part: &Part| {
            let mut next = Some(part.node);
            while let Some(id) = next {
                if let Some(&block) = of_nodes.get(&id) {
                    let text = document.get_node(id).and_then(text_of)?;
                    if text.offset_map.layout_range(part.node.as_u64()).is_some() {
                        return Some(block);
                    }
                }
                let node = document.get_node(id)?;
                next = node.layout_parent.get().or(node.parent);
            }
            None
        };
        lines.of_parts = text.parts.iter().map(block_of).collect();
        lines.drawn.sort_by_key(|letter| letter.range.start);
        let mut cells = HashMap::new();
        let placed = readings
            .iter()
            .filter_map(|reading| lines.over(document, text, reading, &mut cells));
        lines.readings = placed.collect();
        lines
    }

    /// Where the text of a reading starts, over the middle of its letters. If they are in
    /// two lines, it goes in the one with more of them.
    /// `cells` keeps the letters of each block, with their lines.
    fn over(
        &self,
        document: &BaseDocument,
        text: &Text,
        reading: &Reading,
        cells: &mut HashMap<usize, Vec<(usize, Cell)>>,
    ) -> Option<Placed> {
        let scale = document.viewport().scale();
        let mut found: HashMap<(usize, usize), Cell> = HashMap::new();
        for base in &reading.base {
            let part = *text.by_node.get(base)?;
            let number = self.of_parts[part]?;
            let block = &self.blocks[number];
            let lines = document.get_node(block.node).and_then(text_of)?;
            let range = lines.offset_map.layout_range(base.as_u64())?;
            let cells = cells.entry(number).or_insert_with(|| {
                let lines = lines.layout.lines().enumerate();
                let mut cells: Vec<_> = lines
                    .flat_map(|(index, line)| {
                        let letters = block.letters(&line, scale, 0..usize::MAX);
                        letters.into_iter().map(move |cell| (index, cell))
                    })
                    .collect();
                cells.sort_by_key(|(_, cell)| cell.range.start);
                cells
            });
            let first = cells.partition_point(|(_, cell)| cell.range.end <= range.start);
            let inside = cells[first..].iter();
            for (index, cell) in inside.take_while(|(_, cell)| cell.range.start < range.end) {
                let line = found
                    .entry((number, *index))
                    .or_insert_with(|| cell.clone());
                line.bounds = line.bounds.union(cell.bounds);
                line.size = line.size.max(cell.size);
            }
        }
        let width = |cell: &Cell| cell.bounds.right - cell.bounds.left;
        let base = found
            .into_values()
            .max_by(|a, b| width(a).total_cmp(&width(b)))?;
        let own = document.get_node(reading.node).and_then(text_of)?;
        let line = own.layout.lines().next()?;
        let run = line.items().find_map(|item| match item {
            PositionedLayoutItem::GlyphRun(glyphs) => Some(glyphs.run().font_size()),
            PositionedLayoutItem::InlineBox(_) => None,
        })?;
        // From the bottom of the square of its letters to the top of that of the base.
        let baseline = base.baseline - base.size * 0.88 - run / scale * 0.12;
        let middle = f32::midpoint(base.bounds.left, base.bounds.right);
        Some(Placed {
            node: reading.node,
            start: (
                middle - own.layout.width() / scale / 2.0,
                baseline - line.metrics().baseline / scale,
            ),
            middle: f32::midpoint(base.bounds.top, base.bounds.bottom),
        })
    }

    /// The letters inside of vector pictures of a range of the text.
    fn drawn(&self, range: Range<usize>) -> &[Letter] {
        let from = |at| {
            self.drawn
                .partition_point(move |letter| letter.range.start < at)
        };
        let start = from(range.start);
        &self.drawn[start..from(range.end).max(start)]
    }

    /// The rectangles around them, one for each line.
    fn drawn_bounds(&self, range: Range<usize>) -> Vec<Rect> {
        let mut found: Vec<Rect> = Vec::new();
        for Letter { bounds, .. } in self.drawn(range) {
            let height = bounds.bottom - bounds.top;
            let follows = |last: &&mut Rect| {
                (last.top - bounds.top).abs() < height / 2.0
                    && bounds.left < last.right + height
                    && bounds.right > last.left - height
            };
            match found.last_mut().filter(follows) {
                Some(last) => *last = last.union(*bounds),
                None => found.push(*bounds),
            }
        }
        found
    }

    /// The one closest to a point, if no other text is closer.
    fn closest_drawn(&self, document: &BaseDocument, (x, y): (f32, f32)) -> Option<&Letter> {
        let distance = |bounds: &Rect| {
            let (across, down) = bounds.distance(x, y);
            across + down * 4.0
        };
        let order = |a: &&Letter, b: &&Letter| distance(&a.bounds).total_cmp(&distance(&b.bounds));
        let letter = self.drawn.iter().min_by(order)?;
        let limit = distance(&letter.bounds);
        let is_closer =
            |block: &Block| distance(&block.bounds) <= limit && has_text(document, block);
        (!self.blocks.iter().any(is_closer)).then_some(letter)
    }

    /// The rectangles around a range of the text: usually one for each line.
    pub fn bounds(&self, document: &BaseDocument, text: &Text, range: Range<usize>) -> Vec<Rect> {
        let mut found: Vec<((usize, usize), Rect)> = Vec::new();
        let first = text
            .parts
            .partition_point(|part| part.start + part.size <= range.start);
        for (part, block) in text.parts.iter().zip(&self.of_parts).skip(first) {
            if part.start >= range.end {
                break;
            }
            let Some(number) = *block else { continue };
            let block = &self.blocks[number];
            let Some(lines) = document.get_node(block.node).and_then(text_of) else {
                continue;
            };
            let place = |at: usize| {
                let inside = at.clamp(part.start, part.start + part.size) - part.start;
                let inside = part.added.to_new(inside);
                lines.offset_map.layout_offset(part.node.as_u64(), inside)
            };
            let (Some(start), Some(end)) = (place(range.start), place(range.end)) else {
                continue;
            };
            let Some(first) = Cluster::from_byte_index(&lines.layout, start) else {
                continue;
            };
            let first = first.path().line_index();
            let scale = document.viewport().scale();
            for (index, line) in lines.layout.lines().enumerate().skip(first) {
                if line.text_range().start >= end {
                    break;
                }
                let line_number = (number, index);
                let mut space: Option<Rect> = None;
                for cell in block.letters(&line, scale, start..end) {
                    let Cell { range, bounds, .. } = cell;
                    // The space at the end of a line can go out of the margin.
                    if lines.text.get(range).unwrap_or_default().trim().is_empty() {
                        space = Some(bounds);
                        continue;
                    }
                    let last = found.last_mut().filter(|(last, _)| *last == line_number);
                    match last {
                        // In a line that mixes directions they can be apart.
                        Some((_, all)) => {
                            let joined = space.take().map_or(*all, |space| all.union(space));
                            // A long reading leaves some space before its letters.
                            let near = (bounds.bottom - bounds.top) * 0.8;
                            if bounds.left <= joined.right + near
                                && bounds.right >= joined.left - near
                            {
                                *all = joined.union(bounds);
                            } else {
                                found.push((line_number, bounds));
                            }
                        }
                        None => found.push((line_number, bounds)),
                    }
                }
            }
        }
        // Lines that are very close would overlap.
        for at in 1..found.len() {
            let ((block, line), next) = found[at];
            let ((last_block, last_line), last) = found[at - 1];
            if block == last_block && line == last_line + 1 && last.bottom > next.top {
                let middle = f32::midpoint(last.bottom, next.top);
                found[at - 1].1.bottom = middle;
                found[at].1.top = middle;
            }
        }
        let mut found: Vec<_> = found.into_iter().map(|(_, bounds)| bounds).collect();
        found.extend(self.drawn_bounds(range));
        found
    }

    /// The letter closest to a point, and whether the point is over it.
    fn closest<'a>(
        &self,
        document: &'a BaseDocument,
        (x, y): (f32, f32),
    ) -> Option<(&'a Layout, Cluster<'a, TextBrush>, ClusterSide, bool)> {
        let scale = document.viewport().scale();
        let distance = |block: &Block| {
            let (across, down) = block.bounds.distance(x, y);
            across + down * 4.0
        };
        let area = |block: &Block| {
            (block.bounds.right - block.bounds.left) * (block.bounds.bottom - block.bounds.top)
        };
        // A box can be inside of another one.
        let block = self.blocks.iter().filter(|block| has_text(document, block));
        let block = block.min_by(|a, b| {
            distance(a)
                .total_cmp(&distance(b))
                .then(area(a).total_cmp(&area(b)))
        })?;
        let text = document.get_node(block.node).and_then(text_of)?;
        let inside = ((x - block.left) * scale, (y - block.top) * scale);
        let (cluster, side) = Cluster::from_point(&text.layout, inside.0, inside.1)?;
        let line = cluster.line();
        let line = line.metrics();
        let bounds = block.cluster(&cluster, scale)?;
        let is_over = (bounds.left..=bounds.right).contains(&x)
            && (line.block_min_coord..=line.block_max_coord).contains(&inside.1);
        Some((text, cluster, side, is_over))
    }

    /// The place in the text closest to a point.
    pub fn offset_at(&self, document: &BaseDocument, text: &Text, point: (f32, f32)) -> usize {
        if let Some(Letter { range, bounds }) = self.closest_drawn(document, point) {
            let is_before = point.0 < f32::midpoint(bounds.left, bounds.right);
            return if is_before { range.start } else { range.end };
        }
        let Some((lines, cluster, side, _)) = self.closest(document, point) else {
            return 0;
        };
        let range = cluster.text_range();
        let is_before = (side == ClusterSide::Left) != cluster.is_rtl();
        let (at, affinity) = if is_before {
            (range.start, Affinity::Downstream)
        } else {
            (range.end, Affinity::Upstream)
        };
        text.origin(lines, at, affinity).unwrap_or(0)
    }

    pub fn word_at(
        &self,
        document: &BaseDocument,
        text: &Text,
        point: (f32, f32),
    ) -> Option<Range<usize>> {
        if let Some(letter) = self.closest_drawn(document, point) {
            let is_over = letter.bounds.distance(point.0, point.1) == (0.0, 0.0);
            return is_over
                .then(|| word_around(&text.raw, letter.range.clone()))
                .flatten();
        }
        let (lines, cluster, _, is_over) = self.closest(document, point)?;
        let range = cluster.text_range();
        let Range { start, end } = word_around(&lines.text, range).filter(|_| is_over)?;
        let start = text.origin(lines, start, Affinity::Downstream)?;
        let end = text.origin(lines, end, Affinity::Upstream)?;
        (start < end).then_some(start..end)
    }

    /// Where the first letter from a place on is.
    pub fn letter(&self, document: &BaseDocument, text: &Text, at: usize) -> Option<Rect> {
        let letter = text.letter_from(at)?;
        self.bounds(document, text, letter).first().copied()
    }

    /// The first text, in the order of the chapter, that is under a place.
    pub fn text_under(&self, document: &BaseDocument, text: &Text, top: f32) -> Option<usize> {
        let scale = document.viewport().scale();
        for (part, block) in text.parts.iter().zip(&self.of_parts) {
            let content = &text.raw[part.start..part.start + part.size];
            let Some(block) = block.map(|block| &self.blocks[block]) else {
                let mut drawn = self.drawn(part.range()).iter();
                if let Some(letter) = drawn.find(|letter| letter.bounds.bottom > top + 1.0) {
                    return Some(letter.range.start);
                }
                continue;
            };
            if block.bounds.bottom <= top || content.trim().is_empty() {
                continue;
            }
            let lines = document.get_node(block.node).and_then(text_of)?;
            let Some(range) = lines.offset_map.layout_range(part.node.as_u64()) else {
                continue;
            };
            let line = lines.layout.lines().find(|line| {
                line.text_range().end > range.start
                    && block.top + line.metrics().block_max_coord / scale > top + 1.0
            });
            let Some(start) = line.map(|line| line.text_range().start.max(range.start)) else {
                continue;
            };
            if start < range.end {
                let at = text.origin(lines, start, Affinity::Downstream)?;
                return text.letter_from(at).map(|letter| letter.start);
            }
        }
        None
    }

    pub fn links<'a>(
        &'a self,
        document: &'a BaseDocument,
        text: &'a Text,
    ) -> impl Iterator<Item = (&'a str, Vec<Rect>)> {
        text.links.iter().map(|link| {
            let mut bounds = self.bounds(document, text, link.range.clone());
            let pictures = link.pictures.iter();
            bounds.extend(pictures.filter_map(|picture| self.boxes.get(picture)));
            (link.reference.as_str(), bounds)
        })
    }

    /// In the order of the chapter, with nothing for those that are not seen.
    pub fn pictures(&self, text: &Text) -> Vec<Option<Rect>> {
        let bounds = |picture| self.boxes.get(picture).copied();
        text.pictures.iter().map(bounds).collect()
    }

    /// Where an element with a name starts.
    pub fn name(&self, document: &BaseDocument, text: &Text, name: &str) -> Option<Rect> {
        let (node, at) = text.names.get(name)?;
        if let Some(bounds) = self.place(*node) {
            return Some(bounds);
        }
        // A tag always falls between parts. Use the current layout because
        // resizing can show or hide whole paragraphs after the book opens.
        let edge = |part: &Part, first: bool| {
            if part.is_reading {
                return None;
            }
            let mut letters = text.raw[part.range()]
                .char_indices()
                .filter(|(_, c)| !c.is_whitespace() && *c != '\u{ad}');
            let (offset, c) = if first {
                letters.next()
            } else {
                letters.next_back()
            }?;
            let start = part.start + offset;
            self.bounds(document, text, start..start + c.len_utf8())
                .first()
                .copied()
        };
        let index = text.parts.partition_point(|part| part.start < *at);
        let (before, after) = text.parts.split_at(index);
        // An empty marker at the end has no following letter. Keep it on the last line.
        after
            .iter()
            .find_map(|part| edge(part, true))
            .or_else(|| before.iter().rev().find_map(|part| edge(part, false)))
    }
}

/// A letter in a line.
#[derive(Clone)]
struct Cell {
    /// In the text of the block.
    range: Range<usize>,
    bounds: Rect,
    baseline: f32,
    size: f32,
}

impl Block {
    /// The letters of a part of the text that are in a line, from left to right.
    fn letters(&self, line: &Line<'_, TextBrush>, scale: f32, range: Range<usize>) -> Vec<Cell> {
        let mut letters = Vec::new();
        let mut last = None;
        for item in line.items() {
            let PositionedLayoutItem::GlyphRun(glyphs) = item else {
                continue;
            };
            let run = glyphs.run();
            // It comes in several pieces if it has several styles.
            if last.replace(run.index()) == Some(run.index()) {
                continue;
            }
            let font = run.font_metrics();
            let baseline = line.metrics().baseline;
            let mut left = glyphs.offset();
            for cluster in run.visual_clusters() {
                let right = left + cluster.advance();
                let place = cluster.text_range();
                if place.start < range.end && place.end > range.start {
                    let bounds = Rect {
                        left: self.left + left / scale,
                        top: self.top + (baseline - font.ascent) / scale,
                        right: self.left + right / scale,
                        bottom: self.top + (baseline + font.descent) / scale,
                    };
                    letters.push(Cell {
                        range: place,
                        bounds,
                        baseline: self.top + baseline / scale,
                        size: run.font_size() / scale,
                    });
                }
                left = right;
            }
        }
        letters
    }

    fn cluster(&self, cluster: &Cluster<'_, TextBrush>, scale: f32) -> Option<Rect> {
        let left = cluster.visual_offset()?;
        let run = cluster.run();
        let font = run.font_metrics();
        let baseline = cluster.line().metrics().baseline;
        Some(Rect {
            left: self.left + left / scale,
            top: self.top + (baseline - font.ascent) / scale,
            right: self.left + (left + cluster.advance()) / scale,
            bottom: self.top + (baseline + font.descent) / scale,
        })
    }
}

impl Text {
    /// From a place in the text of a block to the same one here.
    fn origin(&self, lines: &Layout, at: usize, affinity: Affinity) -> Option<usize> {
        let place = |affinity| {
            let (node, inside) = lines.offset_map.source_position(at, affinity)?;
            let part = *self.by_node.get(&NodeId::from_u64(node))?;
            let part = &self.parts[part];
            Some(part.start + part.added.to_old(inside))
        };
        let other = match affinity {
            Affinity::Upstream => Affinity::Downstream,
            Affinity::Downstream => Affinity::Upstream,
        };
        place(affinity).or_else(|| place(other))
    }
}

fn text_of(node: &Node) -> Option<&Layout> {
    node.element_data()?.inline_layout_data.as_deref()
}

fn has_text(document: &BaseDocument, block: &Block) -> bool {
    let text = document.get_node(block.node).and_then(text_of);
    text.is_some_and(|text| !text.text.trim().is_empty())
}

/// The word with the letter at `range`, if it is one.
fn word_around(text: &str, range: Range<usize>) -> Option<Range<usize>> {
    let c = text.get(range.clone())?.chars().next()?;
    if !is_letter(c) {
        return None;
    }
    let is_joined = |c: &char| is_letter(*c) && !is_cjk(*c);
    let size = |letters: &mut dyn Iterator<Item = char>| -> usize {
        letters.take_while(is_joined).map(char::len_utf8).sum()
    };
    if !is_joined(&c) {
        return Some(range);
    }
    let before = size(&mut text[..range.start].chars().rev());
    let after = size(&mut text[range.end..].chars());
    Some(range.start - before..range.end + after)
}

/// Also what is inside of a word, as in `don’t` or `well-known`.
fn is_letter(c: char) -> bool {
    c.is_alphanumeric()
        || unicode_normalization::char::is_combining_mark(c)
        || ['’', '\'', '-', '\u{ad}'].contains(&c)
}
