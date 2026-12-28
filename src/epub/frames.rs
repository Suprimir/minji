// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! Margins, borders and padding of a part of a line, as the frame around some words or
//! the space before a verse. Blitz leaves them out. Here an empty box at each end takes
//! their space, and what is seen of them is drawn later.

use std::collections::{HashMap, HashSet};

use anyrender::{AntiAliasing, PaintScene};
use blitz_dom::{
    BaseDocument, CopyStyleGetters, Node, NodeData, NodeId, QualName, ns,
    util::{Color, ToColorColor},
};
use kurbo::{Affine, BezPath, Cap, Insets, Line, Rect, Shape as _, Stroke};
use parley::layout::PositionedLayoutItem;
use peniko::Fill;
use style::{
    computed_values::{direction::T as Direction, white_space_collapse::T as Spaces},
    properties::ComputedValues,
    values::{
        computed::{BorderSideWidth, BorderStyle, Color as StyleColor, LengthPercentage, Margin},
        generics::length::GenericMargin,
    },
};

use super::dom;
use crate::search::is_cjk;

/// The boxes take the values of the element that they are in, so they follow the size of
/// the letters.
pub(super) const CSS: &str = "minji-start,minji-end{display:inline-block!important;\
    float:none!important;position:static!important;box-sizing:content-box!important;\
    width:0!important;height:0!important;min-width:0!important;min-height:0!important;\
    max-width:none!important;margin:0!important;padding:0!important;\
    border:0 none transparent!important;background:none!important;\
    vertical-align:baseline!important}\
    minji-join{display:inline!important;text-wrap-mode:nowrap!important;\
    background:none!important;margin:inherit!important;padding:inherit!important;\
    border:inherit!important}\
    minji-start{margin-inline-start:inherit!important;padding-inline-start:inherit!important;\
    border-inline-start-width:inherit!important;border-inline-start-style:inherit!important}\
    minji-end{margin-inline-end:inherit!important;padding-inline-end:inherit!important;\
    border-inline-end-width:inherit!important;border-inline-end-style:inherit!important}";
/// Those of a chapter. The rest are left out.
const MAX_FRAMES: usize = 20_000;
/// Elements inside of the lines of a paragraph. One with more is left without boxes, since
/// it could have too many styles for Blitz.
const MAX_TOGETHER: usize = 6000;
/// Blitz puts them in a line as a whole, or they have a space of their own.
const APART: [&str; 13] = [
    "img", "svg", "math", "canvas", "video", "audio", "iframe", "object", "input", "button",
    "textarea", "select", "ruby",
];
/// Of a border. A longer one is drawn whole.
const MAX_DASHES: f64 = 10_000.0;
/// A line cannot be cut next to it.
const JOINER: &str = "\u{2060}";

#[derive(Default)]
pub(super) struct Frames {
    /// What is not of the book.
    pub added: HashSet<NodeId>,
    /// The boxes at the start and at the end of each element.
    ends: HashMap<NodeId, [NodeId; 2]>,
    shapes: Vec<Shape>,
}

/// Something to draw, in pixels from the start of the strip.
pub(super) struct Shape {
    top: f64,
    bottom: f64,
    path: BezPath,
    color: Color,
    /// If it is not filled.
    line: Option<Stroke>,
}

/// A chapter in the order of its lines.
enum Step {
    Open(NodeId),
    Close(NodeId),
    Text {
        node: NodeId,
        /// The spaces at the start and at the end that could be left out.
        spaces: [usize; 2],
        ends: [char; 2],
        is_empty: bool,
    },
    /// The end of a line or something without letters.
    Break,
}

/// Where a box goes.
enum Place {
    First(NodeId),
    Last(NodeId),
    After(NodeId),
    Before(NodeId),
    /// At the start of an element whose text starts with some spaces, which go out of it.
    AfterSpaces(NodeId, NodeId, usize),
    BeforeSpaces(NodeId, NodeId, usize),
}

impl Frames {
    /// Adds the boxes. The styles have to be known.
    pub fn prepare(document: &mut BaseDocument) -> Self {
        let mut frames = Self::default();
        let mut counts: HashMap<_, usize> = HashMap::new();
        let mut wanted = Vec::new();
        for node in dom::elements(document).filter(|node| is_flow(node)) {
            let block = block_of(document, node);
            *counts.entry(block).or_default() += 1;
            if wanted.len() < MAX_FRAMES && takes_space(node) {
                wanted.push((node.id, block));
            }
        }
        let wanted = wanted.into_iter();
        let wanted = wanted.filter(|(_, block)| counts[block] <= MAX_TOGETHER);
        let wanted: HashSet<_> = wanted.map(|(id, _)| id).collect();
        if wanted.is_empty() {
            return frames;
        }
        for (element, place, joiners, is_end) in plan(&steps(document), &wanted) {
            let space = frames.add(document, &place, joiners, is_end);
            frames.ends.entry(element).or_insert([space; 2])[usize::from(is_end)] = space;
        }
        frames
    }

    fn add(
        &mut self,
        document: &mut BaseDocument,
        place: &Place,
        joiners: [bool; 2],
        is_end: bool,
    ) -> NodeId {
        let content = |text: NodeId| match document.get_node(text).map(|node| &node.data) {
            Some(NodeData::Text(data)) => data.content.clone(),
            _ => String::new(),
        };
        let content = match place {
            Place::AfterSpaces(_, text, _) | Place::BeforeSpaces(_, text, _) => content(*text),
            _ => String::new(),
        };
        let first = match place {
            Place::First(element) => document
                .get_node(*element)
                .and_then(|node| node.children.first().copied()),
            _ => None,
        };
        let mut mutator = document.mutate();
        let name = if is_end { "minji-end" } else { "minji-start" };
        let name = QualName::new(None, ns!(html), name.into());
        let space = mutator.create_element(name, Vec::new());
        let mut nodes = vec![space];
        if joiners != [false; 2] {
            // A line can always be cut after a box, unless its text cannot be cut at all.
            let name = QualName::new(None, ns!(html), "minji-join".into());
            let join = mutator.create_element(name, Vec::new());
            if joiners[0] {
                let joiner = mutator.create_text_node(JOINER);
                mutator.append_children(join, &[joiner]);
            }
            if joiners[1] {
                mutator.append_children(join, &[space]);
                nodes.clear();
            }
            nodes.insert(0, join);
        }
        self.added.extend(&nodes);
        match *place {
            Place::First(element) => match first {
                Some(first) => mutator.insert_nodes_before(first, &nodes),
                None => mutator.append_children(element, &nodes),
            },
            Place::Last(element) => mutator.append_children(element, &nodes),
            Place::After(node) => mutator.insert_nodes_after(node, &nodes),
            Place::Before(node) => mutator.insert_nodes_before(node, &nodes),
            Place::AfterSpaces(element, text, size) => {
                let spaces = mutator.create_text_node(&content[..size]);
                mutator.set_node_text(text, &content[size..]);
                mutator.insert_nodes_before(element, &[spaces]);
                mutator.insert_nodes_before(text, &nodes);
            }
            Place::BeforeSpaces(element, text, size) => {
                let start = content.len() - size;
                let spaces = mutator.create_text_node(&content[start..]);
                mutator.set_node_text(text, &content[..start]);
                mutator.insert_nodes_after(element, &[spaces]);
                mutator.insert_nodes_after(text, &nodes);
            }
        }
        space
    }

    /// Finds what has to be drawn with the present layout. `texts` are the elements with
    /// lines, and where they start in CSS pixels.
    pub fn find(
        &mut self,
        document: &BaseDocument,
        texts: impl Iterator<Item = (NodeId, (f32, f32))>,
    ) {
        self.shapes.clear();
        let looks: HashMap<_, _> = self
            .ends
            .iter()
            .filter_map(|(&element, ends)| Some((element, Look::read(document, element, *ends)?)))
            .collect();
        if looks.is_empty() {
            return;
        }
        let scale = document.viewport().scale();
        for (block, (left, top)) in texts {
            let text = document.get_node(block).and_then(Node::element_data);
            let Some(text) = text.and_then(|element| element.inline_layout_data.as_ref()) else {
                continue;
            };
            for line in text.layout.lines() {
                // In the order in which they are found: those outside go first.
                let mut pieces: Vec<Piece> = Vec::new();
                let mut known = HashMap::new();
                for item in line.items() {
                    let (node, from, to, height) = match &item {
                        PositionedLayoutItem::GlyphRun(glyphs) => {
                            let metrics = glyphs.run().font_metrics();
                            let from = glyphs.offset();
                            let base = glyphs.baseline();
                            (
                                glyphs.style().brush.id,
                                from,
                                from + glyphs.advance(),
                                Some((base - metrics.ascent, base + metrics.descent)),
                            )
                        }
                        PositionedLayoutItem::InlineBox(space) => {
                            let node = NodeId::from_u64(space.id);
                            (node, space.x, space.x + space.width, None)
                        }
                    };
                    let mut next = Some(node);
                    let mut depth = 0;
                    while let Some(id) = next.filter(|&id| id != block) {
                        if looks.contains_key(&id) {
                            let piece = *known.entry(id).or_insert_with(|| {
                                pieces.push(Piece::new(id));
                                pieces.len() - 1
                            });
                            let piece = &mut pieces[piece];
                            piece.add(node, (from, to), height, &self.ends[&id]);
                            piece.depth = piece.depth.max(depth);
                        }
                        depth += 1;
                        next = document.get_node(id).and_then(|node| node.parent);
                    }
                }
                pieces.sort_by_key(|piece| std::cmp::Reverse(piece.depth));
                for piece in pieces {
                    let look = &looks[&piece.element];
                    let start = (left * scale, top * scale);
                    look.draw(&piece, start, scale, &mut self.shapes);
                }
            }
        }
    }

    pub fn shapes(&self) -> &[Shape] {
        &self.shapes
    }
}

/// `view` goes from the strip to the image.
pub(super) fn draw<'a>(
    shapes: impl Iterator<Item = &'a Shape>,
    scene: &mut impl PaintScene,
    view: Affine,
    (top, bottom): (f32, f32),
) {
    let enabled = AntiAliasing::Enabled;
    let (top, bottom) = (f64::from(top), f64::from(bottom));
    let is_seen = |shape: &&Shape| shape.bottom > top && shape.top < bottom;
    for shape in shapes.filter(is_seen) {
        let Shape {
            path, color, line, ..
        } = shape;
        match line {
            Some(line) => scene.stroke(line, view, *color, None, path, enabled),
            None => scene.fill(Fill::EvenOdd, view, *color, None, path, enabled),
        }
    }
}

/// What an element has in one line, in pixels.
struct Piece {
    element: NodeId,
    left: f32,
    right: f32,
    /// The top and the bottom of its own letters, or of any inside.
    height: Option<(f32, f32)>,
    has_own: bool,
    /// Whether its start and its end are in this line.
    ends: [bool; 2],
    depth: usize,
}

impl Piece {
    fn new(element: NodeId) -> Self {
        Self {
            element,
            left: f32::MAX,
            right: f32::MIN,
            height: None,
            has_own: false,
            ends: [false; 2],
            depth: 0,
        }
    }

    fn add(
        &mut self,
        node: NodeId,
        (from, to): (f32, f32),
        height: Option<(f32, f32)>,
        ends: &[NodeId; 2],
    ) {
        self.left = self.left.min(from);
        self.right = self.right.max(to);
        for (is_here, &end) in self.ends.iter_mut().zip(ends) {
            *is_here |= end == node;
        }
        let is_own = node == self.element;
        if height.is_some() && (self.height.is_none() || is_own && !self.has_own) {
            self.height = height;
            self.has_own = is_own;
        }
    }
}

/// A border at one side, in CSS pixels.
#[derive(Clone, Copy, PartialEq)]
pub(super) struct Side {
    pub width: f32,
    pub style: BorderStyle,
    pub color: Color,
}

pub(super) fn color(style: &ComputedValues, color: &StyleColor) -> Color {
    let current = style.clone_color();
    color.resolve_to_absolute(&current).as_color_color()
}

/// Top, right, bottom and left.
pub(super) fn sides(style: &ComputedValues) -> [Side; 4] {
    let border = style.get_border();
    let side = |width: &BorderSideWidth, line: BorderStyle, paint: &StyleColor| Side {
        width: if line.none_or_hidden() {
            0.0
        } else {
            width.0.to_f32_px()
        },
        style: line,
        color: color(style, paint),
    };
    [
        side(
            &border.border_top_width,
            border.border_top_style,
            &border.border_top_color,
        ),
        side(
            &border.border_right_width,
            border.border_right_style,
            &border.border_right_color,
        ),
        side(
            &border.border_bottom_width,
            border.border_bottom_style,
            &border.border_bottom_color,
        ),
        side(
            &border.border_left_width,
            border.border_left_style,
            &border.border_left_color,
        ),
    ]
}

/// Draws the border that fills an area, in pixels.
pub(super) fn draw_side(side: &Side, area: Rect, is_flat: bool, shapes: &mut Vec<Shape>) {
    let (width, length) = if is_flat {
        (area.height(), area.width())
    } else {
        (area.width(), area.height())
    };
    if width <= 0.0 || length <= 0.0 {
        return;
    }
    let mut add = |middle: f64, width: f64| {
        let line = if is_flat {
            let y = area.y0 + middle;
            Line::new((area.x0, y), (area.x1, y))
        } else {
            let x = area.x0 + middle;
            Line::new((x, area.y0), (x, area.y1))
        };
        shapes.push(Shape {
            top: area.y0,
            bottom: area.y1,
            path: line.to_path(0.1),
            color: side.color,
            line: Some(stroke(side.style, width, length)),
        });
    };
    if side.style == BorderStyle::Double && width >= 3.0 {
        add(width / 6.0, width / 3.0);
        add(width * 5.0 / 6.0, width / 3.0);
    } else {
        add(width / 2.0, width);
    }
}

/// How an element is seen, in CSS pixels.
struct Look {
    top: Side,
    right: Side,
    bottom: Side,
    left: Side,
    paper: Color,
    /// Above and below.
    padding: [f32; 2],
    /// Outside of the border and inside of it, at the start and at the end.
    margins: [f32; 2],
    paddings: [f32; 2],
    is_rtl: bool,
    radius: f32,
}

impl Look {
    /// None if there is nothing to draw.
    fn read(document: &BaseDocument, element: NodeId, ends: [NodeId; 2]) -> Option<Self> {
        let style = document.get_node(element)?.primary_styles()?;
        let [top, right, bottom, left] = sides(&style);
        let paper = color(&style, &style.get_background().background_color);
        let all = [&top, &right, &bottom, &left];
        if paper.components[3] == 0.0 && all.iter().all(|side| side.width == 0.0) {
            return None;
        }
        let padding = style.get_padding();
        let length = |length: &LengthPercentage| length.to_length().map_or(0.0, |size| size.px());
        // Each box has them only at one side.
        let boxes = ends.map(|end| {
            let layout = document.get_node(end)?.final_layout();
            let (margin, padding) = (&layout.margin, &layout.padding);
            Some((margin.left + margin.right, padding.left + padding.right))
        });
        let [start, end] = [boxes[0]?, boxes[1]?];
        Some(Self {
            padding: [
                length(&padding.padding_top.0),
                length(&padding.padding_bottom.0),
            ],
            margins: [start.0, end.0],
            paddings: [start.1, end.1],
            is_rtl: style.clone_direction() == Direction::Rtl,
            radius: length(&style.get_border().border_top_left_radius.0.width.0),
            top,
            right,
            bottom,
            left,
            paper,
        })
    }

    /// `start` is where the lines of the text start, in pixels.
    fn draw(&self, piece: &Piece, start: (f32, f32), scale: f32, shapes: &mut Vec<Shape>) {
        let Some((above, below)) = piece.height else {
            return;
        };
        let sides = |[start, end]: [f32; 2]| {
            if self.is_rtl {
                [end, start]
            } else {
                [start, end]
            }
        };
        let [has_left, has_right] = if self.is_rtl {
            [piece.ends[1], piece.ends[0]]
        } else {
            piece.ends
        };
        // A line is seen even in the smallest sizes.
        let line = |side: &Side, is_here: bool| match (side.width * scale).round() {
            _ if !is_here || side.width == 0.0 => 0.0,
            width => f64::from(width.max(1.0)),
        };
        let widths = Insets {
            x0: line(&self.left, has_left),
            y0: line(&self.top, true),
            x1: line(&self.right, has_right),
            y1: line(&self.bottom, true),
        };
        let [margin_left, margin_right] = sides(self.margins);
        let inner = |size: f32, is_here: bool| if is_here { size * scale } else { 0.0 };
        let place = |at: f32| f64::from(at.round());
        let outer = Rect::new(
            place(start.0 + piece.left + inner(margin_left, has_left)),
            place(start.1 + above - self.padding[0] * scale) - widths.y0,
            place(start.0 + piece.right - inner(margin_right, has_right)),
            place(start.1 + below + self.padding[1] * scale) + widths.y1,
        );
        if outer.width() <= 0.0 || outer.height() <= 0.0 {
            return;
        }
        let radius = f64::from(self.radius * scale);
        let radius = |is_here: bool| if is_here { radius } else { 0.0 };
        let radii = (
            radius(has_left),
            radius(has_right),
            radius(has_right),
            radius(has_left),
        );
        if self.paper.components[3] > 0.0 {
            // Blitz has drawn it behind the letters, but not around them.
            let [left, right] = sides(self.paddings);
            let letters = Rect::new(
                outer.x0 + widths.x0 + f64::from(inner(left, has_left)),
                f64::from(start.1 + above),
                outer.x1 - widths.x1 - f64::from(inner(right, has_right)),
                f64::from(start.1 + below),
            );
            let mut path = outer.to_rounded_rect(radii).to_path(0.1);
            path.extend(letters.path_elements(0.1));
            shapes.push(Shape {
                top: outer.y0,
                bottom: outer.y1,
                path,
                color: self.paper,
                line: None,
            });
        }
        let is_same = |side: &Side, width: f64| {
            width == widths.y0 && side.style == self.top.style && side.color == self.top.color
        };
        if self.radius > 0.0
            && widths.y0 > 0.0
            && is_same(&self.right, widths.x1)
            && is_same(&self.bottom, widths.y1)
            && is_same(&self.left, widths.x0)
        {
            let middle = outer.inset(-widths.y0 / 2.0);
            shapes.push(Shape {
                top: outer.y0,
                bottom: outer.y1,
                path: middle.to_rounded_rect(radii).to_path(0.1),
                color: self.top.color,
                line: Some(stroke(self.top.style, widths.y0, outer.width())),
            });
            return;
        }
        let Rect { x0, y0, x1, y1 } = outer;
        for (side, area, is_flat) in [
            (&self.top, Rect::new(x0, y0, x1, y0 + widths.y0), true),
            (&self.right, Rect::new(x1 - widths.x1, y0, x1, y1), false),
            (&self.bottom, Rect::new(x0, y1 - widths.y1, x1, y1), true),
            (&self.left, Rect::new(x0, y0, x0 + widths.x0, y1), false),
        ] {
            draw_side(side, area, is_flat, shapes);
        }
    }
}

fn stroke(style: BorderStyle, width: f64, length: f64) -> Stroke {
    let stroke = Stroke::new(width).with_caps(Cap::Butt);
    if length > MAX_DASHES * width {
        return stroke;
    }
    match style {
        BorderStyle::Dashed => stroke.with_dashes(0.0, [width * 2.0, width]),
        BorderStyle::Dotted if width < 2.0 => stroke.with_dashes(0.0, [width, width]),
        BorderStyle::Dotted => {
            let stroke = stroke.with_caps(Cap::Round);
            stroke.with_dashes(-width / 2.0, [0.0, width * 2.0])
        }
        _ => stroke,
    }
}

fn is_flow(node: &Node) -> bool {
    node.display_style()
        .is_some_and(|kind| kind.is_inline_flow())
}

/// The element whose lines have this one.
fn block_of(document: &BaseDocument, node: &Node) -> Option<NodeId> {
    let mut parent = node.parent;
    while let Some(node) = parent.and_then(|id| document.get_node(id)) {
        if !is_flow(node) {
            return Some(node.id);
        }
        parent = node.parent;
    }
    None
}

/// Whether an element is a part of a line with something around it.
fn takes_space(node: &Node) -> bool {
    let name = node.element_data().map(|element| &*element.name.local);
    if !is_flow(node) || name.is_none_or(|name| APART.contains(&name) || name == "br") {
        return false;
    }
    let Some(style) = node.primary_styles() else {
        return false;
    };
    let (margin, padding, border) = (style.get_margin(), style.get_padding(), style.get_border());
    let is_zero = |size: &LengthPercentage| size.to_length().is_some_and(|size| size.px() == 0.0);
    let is_margin = |margin: &Margin| match margin {
        GenericMargin::LengthPercentage(size) => !is_zero(size),
        _ => false,
    };
    let is_line = |width: &BorderSideWidth, style: BorderStyle| {
        !style.none_or_hidden() && width.0.to_f32_px() > 0.0
    };
    let takes = is_margin(&margin.margin_left)
        || is_margin(&margin.margin_right)
        || !is_zero(&padding.padding_left.0)
        || !is_zero(&padding.padding_right.0)
        || is_line(&border.border_left_width, border.border_left_style)
        || is_line(&border.border_right_width, border.border_right_style)
        // These take no space, but are drawn.
        || is_line(&border.border_top_width, border.border_top_style)
        || is_line(&border.border_bottom_width, border.border_bottom_style);
    takes && !node.is_or_contains_block()
}

fn steps(document: &BaseDocument) -> Vec<Step> {
    enum Visit {
        Enter(NodeId),
        Leave(Step),
    }
    let mut steps = Vec::new();
    let mut waiting: Vec<_> = document
        .try_root_element()
        .map(|root| Visit::Enter(root.id))
        .into_iter()
        .collect();
    while let Some(visit) = waiting.pop() {
        let id = match visit {
            Visit::Enter(id) => id,
            Visit::Leave(step) => {
                steps.push(step);
                continue;
            }
        };
        let Some(node) = document.get_node(id) else {
            continue;
        };
        if let NodeData::Text(text) = &node.data {
            let parent = node.parent.and_then(|parent| document.get_node(parent));
            let style = parent.and_then(Node::primary_styles);
            let collapses =
                style.is_none_or(|style| style.clone_white_space_collapse() == Spaces::Collapse);
            let text = text.content.as_str();
            let ends = (text.chars().next(), text.chars().next_back());
            if let (Some(first), Some(last)) = ends {
                let is_space = |c: char| c.is_ascii_whitespace();
                let size = |cut: &str| if collapses { text.len() - cut.len() } else { 0 };
                steps.push(Step::Text {
                    node: id,
                    spaces: [
                        size(text.trim_start_matches(is_space)),
                        size(text.trim_end_matches(is_space)),
                    ],
                    ends: [first, last],
                    is_empty: text.trim().is_empty(),
                });
            }
            continue;
        }
        let Some(element) = node.element_data() else {
            continue;
        };
        let name = &*element.name.local;
        let Some(kind) = node.display_style().filter(|kind| !kind.is_none()) else {
            continue;
        };
        if APART.contains(&name) || name == "br" {
            steps.push(Step::Break);
            continue;
        }
        if kind.is_inline_flow() {
            steps.push(Step::Open(id));
            waiting.push(Visit::Leave(Step::Close(id)));
        } else {
            steps.push(Step::Break);
            waiting.push(Visit::Leave(Step::Break));
        }
        waiting.extend(node.children.iter().rev().map(|&child| Visit::Enter(child)));
    }
    steps
}

/// Where each box goes, whether the line can be cut before and after it, and whether it is
/// that of the end. The spaces that a line leaves out have to stay together, so the boxes
/// go at the side of the letters.
fn plan(steps: &[Step], wanted: &HashSet<NodeId>) -> Vec<(NodeId, Place, [bool; 2], bool)> {
    // The letter before each step, and that from it on. None if the line starts or ends.
    let next = |known: Option<char>, step: &Step, side: usize| match step {
        Step::Text { ends, .. } => Some(ends[side]),
        Step::Break => None,
        Step::Open(_) | Step::Close(_) => known,
    };
    let mut before = Vec::with_capacity(steps.len());
    let mut known = None;
    for step in steps {
        before.push(known);
        known = next(known, step, 1);
    }
    let mut after = vec![None; steps.len()];
    known = None;
    for (index, step) in steps.iter().enumerate().rev() {
        known = next(known, step, 0);
        after[index] = known;
    }
    let is_letter = |c: Option<char>| c.is_some_and(|c| !c.is_whitespace());
    let is_space = |c: Option<char>| c.is_none_or(char::is_whitespace);
    // Whether a line could not be cut between them without the box.
    let is_together = |a: Option<char>, b: Option<char>| {
        let can_cut = |c: char| is_cjk(c) || ['-', '\u{2013}', '\u{2014}'].contains(&c);
        is_letter(a) && is_letter(b) && !a.is_some_and(can_cut) && !b.is_some_and(is_cjk)
    };
    let mut found = Vec::new();
    for (index, step) in steps.iter().enumerate() {
        let (before, after) = (before[index], after[index]);
        match step {
            Step::Open(element) if wanted.contains(element) => {
                let text = steps.get(index + 1).filter(|_| is_space(before));
                let (place, has_letter) = match text {
                    Some(&Step::Text {
                        node,
                        spaces: [size, _],
                        is_empty: false,
                        ..
                    }) if size > 0 => (Place::AfterSpaces(*element, node, size), true),
                    Some(&Step::Text {
                        node,
                        spaces: [size, _],
                        ..
                    }) if size > 0
                        && !matches!(steps.get(index + 2), Some(Step::Close(_)) | None) =>
                    {
                        (Place::After(node), false)
                    }
                    _ => (Place::First(*element), is_letter(after)),
                };
                found.push((
                    *element,
                    place,
                    [is_together(before, after), has_letter],
                    false,
                ));
            }
            Step::Close(element) if wanted.contains(element) => {
                let text = index.checked_sub(1).map(|index| &steps[index]);
                let text = text.filter(|_| is_space(after));
                let (place, has_letter) = match text {
                    Some(&Step::Text {
                        node,
                        spaces: [_, size],
                        is_empty: false,
                        ..
                    }) if size > 0 => (Place::BeforeSpaces(*element, node, size), true),
                    Some(&Step::Text {
                        node,
                        spaces: [_, size],
                        ..
                    }) if size > 0 && index > 1 && !matches!(steps[index - 2], Step::Open(_)) => {
                        (Place::Before(node), false)
                    }
                    // Not even after a space, or the box could go alone to the next line.
                    _ => (Place::Last(*element), before.is_some()),
                };
                found.push((
                    *element,
                    place,
                    [has_letter, is_together(before, after)],
                    true,
                ));
            }
            _ => {}
        }
    }
    found
}
