// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! Formulas (MathML), which Blitz does not know. Each letter or sign is a box that
//! Blitz writes and measures, and here they are put in their places. Lines, roots and
//! tall brackets are drawn here too. The letters stay in the document, so they can be
//! found, selected and highlighted as the rest.
//!
//! Sizes are in times the size of the letters of the formula. Heights go down from the
//! line where the letters stand.

use std::collections::HashSet;

use anyrender::{AntiAliasing, PaintScene};
use blitz_dom::{
    BaseDocument, CopyStyleGetters, LocalName, NodeId, QualName, local_name, ns, util::ToColorColor,
};
use kurbo::{Affine, BezPath, Stroke};
use parley::layout::PositionedLayoutItem;
use peniko::Fill;
use skrifa::{FontRef, GlyphId, MetadataProvider, instance::Size as FontSize, raw::types::F2Dot14};

use crate::Rect;

/// Hides what is not for reading, and leaves each letter out of the lines.
pub(super) const CSS: &str = "annotation,annotation-xml{display:none!important}";
/// Marks the boxes that this module places.
const MARK: &str = "data-minji-math";
/// The height of the middle of `+` and of the lines of the fractions.
const AXIS: f32 = 0.27;
/// The width of the lines.
const LINE: f32 = 0.05;
/// The space over and under a formula.
const AIR: f32 = 0.12;
/// The letters of a formula that is too wide are not made smaller than this.
const MIN_SHRINK: f32 = 0.5;

#[derive(Default)]
pub(super) struct Formulas {
    all: Vec<Formula>,
    /// Elements that the book does not have.
    pub added: HashSet<NodeId>,
}

struct Formula {
    node: NodeId,
    own_style: String,
    is_block: bool,
    content: Item,
    size: Size,
    shrink: f32,
    shapes: Vec<Shape>,
}

/// Something of a formula, before being placed.
enum Item {
    Letters(Letters),
    Space(f32),
    Row(Vec<Item>),
    Fraction {
        parts: [Box<Item>; 2],
        line: f32,
    },
    Root {
        content: Box<Item>,
        index: Option<Box<Item>>,
    },
    /// What is under and over it, next to it or in its middle.
    Scripts {
        base: Box<Item>,
        under: Option<Box<Item>>,
        over: Option<Box<Item>>,
        are_limits: bool,
    },
    Table(Table),
}

struct Letters {
    node: NodeId,
    own_style: String,
    text: String,
    /// The size of its letters.
    size: f32,
    is_large: bool,
    can_stretch: bool,
    /// Before and after it, if something gives them.
    spaces: (Option<f32>, Option<f32>),
    is_operator: bool,
    is_hidden: bool,
    font: &'static str,
}

struct Table {
    rows: Vec<Vec<Cell>>,
    column_spaces: Vec<f32>,
    row_spaces: Vec<f32>,
    /// Lines after each column and row.
    column_lines: Vec<bool>,
    row_lines: Vec<bool>,
    has_frame: bool,
    size: f32,
}

struct Cell {
    content: Item,
    align: Align,
    span: usize,
}

#[derive(Clone, Copy, PartialEq)]
enum Align {
    Left,
    Center,
    Right,
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
struct Size {
    width: f32,
    /// Over the line of the letters, and under it.
    rise: f32,
    depth: f32,
}

#[derive(Clone)]
struct Shape {
    path: BezPath,
    /// The width of the line, or none if it is filled.
    line: Option<f32>,
}

/// Something with its place.
enum Piece {
    Letters {
        node: NodeId,
        own_style: String,
        size: f32,
        font: &'static str,
        left: f32,
        /// Of its box.
        top: f32,
        is_hidden: bool,
    },
    Shape(Shape),
}

#[derive(Default)]
struct Placed {
    size: Size,
    pieces: Vec<Piece>,
}

/// How something has to be written.
#[derive(Clone, Copy)]
struct Style {
    level: u8,
    /// With more space, as in a formula alone in its line.
    is_display: bool,
    variant: Option<&'static str>,
    is_hidden: bool,
    zoom: f32,
}

impl Style {
    fn size(self) -> f32 {
        self.zoom * [1.0, 0.71, 0.5][usize::from(self.level.min(2))]
    }

    fn smaller(self) -> Self {
        Self {
            level: self.level.saturating_add(1),
            is_display: false,
            ..self
        }
    }
}

/// Whether a box is a letter of a formula, which goes with its line.
pub(super) fn is_letters(node: &blitz_dom::Node) -> bool {
    node.attr(LocalName::from(MARK)).is_some()
}

/// Whether an element is of a formula, whatever Blitz thinks that it is.
pub(super) fn is_name(name: &str) -> bool {
    const NAMES: [&str; 32] = [
        "math",
        "mi",
        "mn",
        "mo",
        "ms",
        "mtext",
        "mspace",
        "mrow",
        "mfrac",
        "msqrt",
        "mroot",
        "mstyle",
        "merror",
        "mpadded",
        "mphantom",
        "mfenced",
        "menclose",
        "msub",
        "msup",
        "msubsup",
        "munder",
        "mover",
        "munderover",
        "mmultiscripts",
        "mtable",
        "mtr",
        "mtd",
        "mlabeledtr",
        "maction",
        "semantics",
        "mprescripts",
        "none",
    ];
    NAMES.contains(&name)
}

impl Formulas {
    /// Reads the formulas, before anything is placed.
    pub fn prepare(document: &mut BaseDocument) -> Self {
        let mut formulas = Self::default();
        for node in document.query_selector_all("math").unwrap_or_default() {
            if is_inside(document, node) {
                continue;
            }
            let is_block = attribute(document, node, "display").as_deref() == Some("block");
            let own = attribute(document, node, "displaystyle");
            let style = Style {
                level: 0,
                is_display: own.map_or(is_block, |own| own == "true"),
                variant: None,
                is_hidden: false,
                zoom: 1.0,
            };
            let mut reader = Reader {
                document,
                added: &mut formulas.added,
            };
            let content = reader.children(node, style);
            formulas.all.push(Formula {
                node,
                own_style: attribute(document, node, "style").unwrap_or_default(),
                is_block,
                content,
                size: Size::default(),
                shrink: 1.0,
                shapes: Vec::new(),
            });
        }
        formulas
    }

    pub fn is_empty(&self) -> bool {
        self.all.is_empty()
    }

    /// Puts the letters in their places, once Blitz has measured them.
    pub fn place(&mut self, document: &mut BaseDocument) {
        for formula in &mut self.all {
            let Some(letter) = letter_size(document, formula.node) else {
                continue;
            };
            let measure = Measure { document, letter };
            let Placed { mut size, pieces } = measure.place(&formula.content);
            // Blitz rounds the places, and a page could cut the edge of a letter.
            size.rise += AIR;
            size.depth += AIR;
            formula.size = size;
            formula.shapes.clear();
            for piece in pieces {
                match piece {
                    Piece::Shape(shape) => formula.shapes.push(shape),
                    Piece::Letters {
                        node,
                        own_style,
                        size: letter,
                        font,
                        left,
                        top,
                        is_hidden,
                    } => {
                        let hidden = if is_hidden { "hidden" } else { "inherit" };
                        let style = format!(
                            "{own_style};{};left:{:.4}em!important;top:{:.4}em!important;\
                             visibility:{hidden}!important",
                            letters_style(letter, font),
                            left / letter,
                            (size.rise + top) / letter,
                        );
                        set_style(document, node, &style);
                    }
                }
            }
            formula.write(document);
        }
    }

    /// Makes smaller those that do not fit, and says if something has changed.
    pub fn fit(&mut self, document: &mut BaseDocument) -> bool {
        let mut has_changed = false;
        for formula in &mut self.all {
            let Some(letter) = letter_size(document, formula.node) else {
                continue;
            };
            let Some(space) = space_for(document, formula.node) else {
                continue;
            };
            let width = formula.size.width * letter / formula.shrink;
            let shrink = (space / width).clamp(MIN_SHRINK, 1.0);
            if (shrink - formula.shrink).abs() > 0.001 {
                formula.shrink = shrink;
                formula.write(document);
                has_changed = true;
            }
        }
        has_changed
    }

    /// Draws the lines. `bounds` says where each formula is, in CSS pixels, and `view`
    /// goes from there, in pixels, to the image.
    pub fn draw(
        &self,
        scene: &mut impl PaintScene,
        document: &BaseDocument,
        bounds: impl Fn(NodeId) -> Option<Rect>,
        view: Affine,
        (top, bottom): (f32, f32),
    ) {
        let scale = document.viewport().scale();
        for formula in self.all.iter().filter(|formula| !formula.shapes.is_empty()) {
            let Some(place) = bounds(formula.node) else {
                continue;
            };
            if place.bottom * scale < top || place.top * scale > bottom {
                continue;
            }
            let node = document.get_node(formula.node);
            let Some(style) = node.and_then(|node| node.primary_styles()) else {
                continue;
            };
            let Some(letter) = letter_size(document, formula.node) else {
                continue;
            };
            let color = style.clone_color().as_color_color();
            let start = (
                f64::from(place.left * scale),
                f64::from((place.top + formula.size.rise * letter) * scale),
            );
            let view = view * Affine::translate(start) * Affine::scale((letter * scale).into());
            for shape in &formula.shapes {
                let enabled = AntiAliasing::Enabled;
                if let Some(width) = shape.line {
                    // A thinner line would be hard to see.
                    let width = f64::from(width.max(0.9 / (letter * scale)));
                    let line = Stroke::new(width).with_caps(kurbo::Cap::Butt);
                    scene.stroke(&line, view, color, None, &shape.path, enabled);
                } else {
                    scene.fill(Fill::NonZero, view, color, None, &shape.path, enabled);
                }
            }
        }
    }
}

impl Formula {
    fn write(&self, document: &mut BaseDocument) {
        let Size { width, rise, depth } = self.size;
        let kind = if self.is_block {
            "display:block!important;margin:0.7em auto!important".to_owned()
        } else {
            format!(
                "display:inline-block!important;vertical-align:{:.4}em!important",
                -depth
            )
        };
        let style = format!(
            "{};{kind};position:relative!important;box-sizing:content-box!important;\
             width:{width:.4}em!important;height:{:.4}em!important;\
             font-size:{:.4}em!important;text-indent:0!important;padding:0!important;\
             max-width:none!important",
            self.own_style,
            rise + depth,
            self.shrink,
        );
        set_style(document, self.node, &style);
    }
}

fn attribute(document: &BaseDocument, node: NodeId, name: &str) -> Option<String> {
    let value = document.get_node(node)?.attr(LocalName::from(name))?;
    Some(value.trim().to_owned())
}

fn set_style(document: &mut BaseDocument, node: NodeId, style: &str) {
    let old = document.get_node(node);
    // Blitz would work again even if nothing changes.
    if old.and_then(|old| old.attr(local_name!("style"))) == Some(style) {
        return;
    }
    let name = QualName::new(None, ns!(), local_name!("style"));
    document.mutate().set_attribute(node, name, style);
}

fn letters_style(size: f32, font: &str) -> String {
    format!(
        "display:block!important;position:absolute!important;white-space:nowrap!important;\
         font-size:{size:.4}em!important;line-height:1!important;letter-spacing:0!important;\
         text-indent:0!important;margin:0!important;padding:0!important;{font}"
    )
}

/// The size of the letters of an element, in CSS pixels.
fn letter_size(document: &BaseDocument, node: NodeId) -> Option<f32> {
    let style = document.get_node(node)?.primary_styles()?;
    let size = style.clone_font().font_size.computed_size().px();
    (size > 0.0 && size.is_finite()).then_some(size)
}

fn is_inside(document: &BaseDocument, node: NodeId) -> bool {
    let mut next = document.get_node(node).and_then(|node| node.parent);
    while let Some(node) = next.and_then(|id| document.get_node(id)) {
        if node
            .element_data()
            .is_some_and(|e| &*e.name.local == "math")
        {
            return true;
        }
        next = node.parent;
    }
    false
}

/// The width of the box with the lines where a formula is.
fn space_for(document: &BaseDocument, node: NodeId) -> Option<f32> {
    let mut next = document.get_node(node)?.parent;
    while let Some(node) = next.and_then(|id| document.get_node(id)) {
        let layout = node.final_layout();
        let sides =
            layout.padding.left + layout.padding.right + layout.border.left + layout.border.right;
        let width = layout.size.width - sides;
        let is_line = node.element_data()?.inline_layout_data.is_some();
        if width > 0.0 && (is_line || node.is_or_contains_block()) {
            return Some(width);
        }
        next = node.parent;
    }
    None
}

/// A length as `2em` or `3px`.
fn length(value: &str) -> Option<f32> {
    let named = [
        ("veryverythinmathspace", 1.0),
        ("verythinmathspace", 2.0),
        ("thinmathspace", 3.0),
        ("mediummathspace", 4.0),
        ("thickmathspace", 5.0),
        ("verythickmathspace", 6.0),
        ("veryverythickmathspace", 7.0),
    ];
    if let Some((_, size)) = named.iter().find(|(name, _)| *name == value) {
        return Some(size / 18.0);
    }
    let end = value.trim_end_matches(|c: char| c.is_ascii_alphabetic() || c == '%');
    let number: f32 = end.trim().parse().ok()?;
    let unit = match &value[end.len()..] {
        "em" => 1.0,
        "ex" => 0.5,
        "px" => 1.0 / 16.0,
        "pt" => 1.0 / 12.0,
        "pc" => 1.0,
        "in" => 6.0,
        "cm" => 2.36,
        "mm" => 0.236,
        "%" => 0.01,
        _ => return None,
    };
    Some((number * unit).clamp(-50.0, 50.0))
}

/// What a sign is, for the space around it.
#[derive(Clone, Copy, PartialEq)]
enum Sign {
    Relation,
    Operation,
    Comma,
    /// Those as a sum, which are larger.
    Large,
    Bracket,
    /// A name as `det`, or a sign with no space.
    Other,
    /// They only say something to programs.
    Unseen,
}

fn sign(text: &str) -> Sign {
    let mut all = text.chars();
    let (Some(c), None) = (all.next(), all.next()) else {
        return Sign::Other;
    };
    match c {
        '\u{2061}'..='\u{2064}' | '\u{200b}' => Sign::Unseen,
        ',' | ';' => Sign::Comma,
        '('
        | ')'
        | '['
        | ']'
        | '{'
        | '}'
        | '|'
        | '‖'
        | '∥'
        | '\u{2308}'..='\u{230b}'
        | '⟨'
        | '⟩'
        | '\u{2329}'
        | '\u{232a}'
        | '〈'
        | '〉' => Sign::Bracket,
        '∏'
        | '∐'
        | '∑'
        | '\u{222b}'..='\u{2233}'
        | '\u{22c0}'..='\u{22c3}'
        | '\u{2a00}'..='\u{2a09}' => Sign::Large,
        '+'
        | '-'
        | '±'
        | '×'
        | '÷'
        | '·'
        | '*'
        | '†'
        | '‡'
        | '•'
        | '∓'
        | '∔'
        | '−'
        | '\u{2216}'..='\u{2219}'
        | '\u{2227}'..='\u{222a}'
        | '\u{2293}'..='\u{22a1}'
        | '⋄'
        | '⋅'
        | '⋆'
        | '\u{22ce}'
        | '\u{22cf}'
        | '⨯'
        | '⨿' => Sign::Operation,
        '='
        | '<'
        | '>'
        | ':'
        | '\u{2190}'..='\u{21ff}'
        | '\u{2208}'..='\u{220d}'
        | '∝'
        | '∣'
        | '∤'
        | '∦'
        | '\u{2234}'..='\u{2237}'
        | '\u{223c}'..='\u{2292}'
        | '\u{22a2}'..='\u{22bf}'
        | '\u{22c8}'..='\u{22cd}'
        | '\u{22d0}'..='\u{22ed}'
        | '\u{27f0}'..='\u{27ff}'
        | '\u{2a7d}'..='\u{2ab9}' => Sign::Relation,
        _ => Sign::Other,
    }
}

/// Reads the elements of a formula.
struct Reader<'a> {
    document: &'a mut BaseDocument,
    added: &'a mut HashSet<NodeId>,
}

impl Reader<'_> {
    fn attribute(&self, node: NodeId, name: &str) -> Option<String> {
        attribute(self.document, node, name)
    }

    fn elements(&self, node: NodeId) -> Vec<NodeId> {
        let children = self
            .document
            .get_node(node)
            .map(|node| node.children.clone());
        let mut children = children.unwrap_or_default().to_vec();
        children.retain(|&child| {
            let child = self.document.get_node(child);
            child.is_some_and(|child| child.element_data().is_some())
        });
        children
    }

    fn name(&self, node: NodeId) -> String {
        let element = self
            .document
            .get_node(node)
            .and_then(|node| node.element_data());
        element.map_or_else(String::new, |element| element.name.local.to_string())
    }

    fn children(&mut self, node: NodeId, style: Style) -> Item {
        let children = self.elements(node);
        self.row(&children, style)
    }

    fn row(&mut self, nodes: &[NodeId], style: Style) -> Item {
        let mut items: Vec<_> = nodes.iter().map(|&node| self.read(node, style)).collect();
        spread(&mut items, style.level);
        if items.len() == 1 {
            items.remove(0)
        } else {
            Item::Row(items)
        }
    }

    /// One of the parts of an element, by its order.
    fn part(&mut self, parts: &[NodeId], at: usize, style: Style) -> Box<Item> {
        let part = parts.get(at).map(|&part| self.read(part, style));
        Box::new(part.unwrap_or(Item::Space(0.0)))
    }

    fn read(&mut self, node: NodeId, style: Style) -> Item {
        let style = self.style(node, style);
        let name = self.name(node);
        match &*name {
            "mi" | "mn" | "mo" | "mtext" | "ms" => self.letters(node, &name, style),
            "mspace" => {
                let width = self.attribute(node, "width");
                Item::Space(width.and_then(|width| length(&width)).unwrap_or(0.0))
            }
            "mfrac" => {
                let parts = self.elements(node);
                let line = self.attribute(node, "linethickness");
                let line = line.map_or(LINE, |line| match &*line {
                    "thin" => LINE / 2.0,
                    "thick" => LINE * 2.0,
                    "0" => 0.0,
                    line => length(line).unwrap_or(LINE).max(0.0),
                });
                let inside = if style.is_display {
                    Style {
                        is_display: false,
                        ..style
                    }
                } else {
                    style.smaller()
                };
                Item::Fraction {
                    parts: [0, 1].map(|at| self.part(&parts, at, inside)),
                    line,
                }
            }
            "msqrt" => Item::Root {
                content: Box::new(self.children(node, style)),
                index: None,
            },
            "mroot" => {
                let parts = self.elements(node);
                Item::Root {
                    content: self.part(&parts, 0, style),
                    index: Some(self.part(&parts, 1, style.smaller().smaller())),
                }
            }
            "msub" | "msup" | "msubsup" | "munder" | "mover" | "munderover" => {
                self.scripts(node, &name, style)
            }
            "mmultiscripts" => self.many_scripts(node, style),
            "mfenced" => self.fenced(node, style),
            "mtable" => self.table(node, style),
            // Only the first one is the formula.
            "semantics" | "maction" => {
                let parts = self.elements(node);
                *self.part(&parts, 0, style)
            }
            "annotation" | "annotation-xml" | "none" | "mprescripts" => Item::Space(0.0),
            _ if is_name(&name) => self.children(node, style),
            // Something that is not of a formula.
            _ => self.letters(node, "mtext", style),
        }
    }

    fn style(&self, node: NodeId, mut style: Style) -> Style {
        if let Some(value) = self.attribute(node, "displaystyle") {
            style.is_display = value == "true";
        }
        if let Some(value) = self.attribute(node, "scriptlevel") {
            let level = value.trim_start_matches('+').parse::<i16>().unwrap_or(0);
            let is_change = value.starts_with(['+', '-']);
            let level = level + if is_change { i16::from(style.level) } else { 0 };
            style.level = level.clamp(0, 2) as u8;
        }
        if let Some(value) = self.attribute(node, "mathsize") {
            let zoom = match &*value {
                "small" => Some(0.8),
                "normal" => Some(1.0),
                "big" => Some(1.25),
                value => length(value),
            };
            style.zoom = zoom.unwrap_or(1.0).clamp(0.3, 4.0);
        }
        if let Some(value) = self.attribute(node, "mathvariant") {
            const FONTS: [(&str, &str); 7] = [
                ("normal", ""),
                (
                    "bold-italic",
                    "font-weight:bold!important;font-style:italic!important",
                ),
                ("bold", "font-weight:bold!important"),
                ("italic", "font-style:italic!important"),
                ("double-struck", "font-weight:bold!important"),
                ("sans-serif", "font-family:sans-serif!important"),
                ("monospace", "font-family:monospace!important"),
            ];
            let font = FONTS.iter().find(|(name, _)| value.starts_with(name));
            style.variant = font.map(|(_, font)| *font).or(style.variant);
        }
        style.is_hidden |= self.name(node) == "mphantom";
        style
    }

    fn letters(&mut self, node: NodeId, name: &str, style: Style) -> Item {
        let content = self.document.get_node(node).map(|node| node.text_content());
        let text = content.unwrap_or_default();
        let text = text.split_whitespace().collect::<Vec<_>>().join(" ");
        // Those as `sin` need a space too.
        let is_name = name == "mi" && text.chars().count() > 1;
        let is_operator = name == "mo" || is_name;
        let kind = if is_operator {
            sign(&text)
        } else {
            Sign::Other
        };
        let own_style = self.attribute(node, "style").unwrap_or_default();
        if text.is_empty() || kind == Sign::Unseen {
            set_style(self.document, node, "display:none!important");
            return Item::Space(0.0);
        }
        let is_large = kind == Sign::Large;
        let is_letter = name == "mi" && text.chars().count() == 1;
        let font = match style.variant {
            Some(font) => font,
            None if is_letter => "font-style:italic!important",
            None => "",
        };
        let size = style.size()
            * if is_large && style.is_display {
                1.45
            } else {
                1.0
            };
        let space = |name| self.attribute(node, name).and_then(|space| length(&space));
        let spaces = (space("lspace"), space("rspace"));
        let stretchy = self.attribute(node, "stretchy");
        let mark = QualName::new(None, ns!(), LocalName::from(MARK));
        self.document.mutate().set_attribute(node, mark, "");
        let style_text = format!("{own_style};{}", letters_style(size, font));
        set_style(self.document, node, &style_text);
        Item::Letters(Letters {
            node,
            own_style,
            text,
            size,
            is_large,
            can_stretch: kind == Sign::Bracket && stretchy.as_deref() != Some("false"),
            spaces,
            is_operator,
            is_hidden: style.is_hidden,
            font,
        })
    }

    /// A sign that the book gives as an attribute.
    fn new_sign(&mut self, parent: NodeId, text: &str, style: Style) -> Item {
        let mut mutator = self.document.mutate();
        let name = QualName::new(None, ns!(html), local_name!("span"));
        let node = mutator.create_element(name, Vec::new());
        let content = mutator.create_text_node(text);
        mutator.append_children(node, &[content]);
        mutator.append_children(parent, &[node]);
        drop(mutator);
        self.added.insert(node);
        self.letters(node, "mo", style)
    }

    fn fenced(&mut self, node: NodeId, style: Style) -> Item {
        let parts = self.elements(node);
        let open = self.attribute(node, "open").unwrap_or_else(|| "(".into());
        let close = self.attribute(node, "close").unwrap_or_else(|| ")".into());
        let commas = self.attribute(node, "separators");
        let commas = commas.unwrap_or_else(|| ",".into());
        let commas: Vec<_> = commas.chars().filter(|c| !c.is_whitespace()).collect();
        let mut inside = Vec::new();
        for (at, &part) in parts.iter().enumerate() {
            if let Some(comma) = at
                .checked_sub(1)
                .and_then(|at| commas.get(at).or(commas.last()))
            {
                inside.push(self.new_sign(node, &comma.to_string(), style));
            }
            inside.push(self.read(part, style));
        }
        spread(&mut inside, style.level);
        let mut items = vec![Item::Row(inside)];
        if !open.is_empty() {
            items.insert(0, self.new_sign(node, &open, style));
        }
        if !close.is_empty() {
            items.push(self.new_sign(node, &close, style));
        }
        spread(&mut items, style.level);
        Item::Row(items)
    }

    fn scripts(&mut self, node: NodeId, name: &str, style: Style) -> Item {
        let parts = self.elements(node);
        let base = self.part(&parts, 0, style);
        // Limits go at the side of the sign in the middle of a text.
        let moves = |item: &Item| {
            operator(item).is_some_and(|sign| {
                let is_name = ["lim", "max", "min", "sup", "inf", "lim sup", "lim inf"];
                sign.is_large || is_name.contains(&&*sign.text)
            })
        };
        let are_limits = name.starts_with("mu") || name == "mover";
        let are_limits = are_limits && (style.is_display || !moves(&base));
        let mut part = |at| Some(self.part(&parts, at, style.smaller()));
        let (under, over) = match name {
            "msub" | "munder" => (part(1), None),
            "msup" | "mover" => (None, part(1)),
            _ => (part(1), part(2)),
        };
        Item::Scripts {
            base,
            under,
            over,
            are_limits,
        }
    }

    fn many_scripts(&mut self, node: NodeId, style: Style) -> Item {
        let parts = self.elements(node);
        let Some((&base, rest)) = parts.split_first() else {
            return Item::Space(0.0);
        };
        let middle = rest
            .iter()
            .position(|&part| self.name(part) == "mprescripts");
        let (after, before) = rest.split_at(middle.unwrap_or(rest.len()));
        let base = self.read(base, style);
        let mut pairs = |parts: &[NodeId], base: Item| {
            let inside = style.smaller();
            let mut items = Vec::new();
            let mut base = Some(base);
            for at in (0..parts.len()).step_by(2) {
                items.push(Item::Scripts {
                    base: Box::new(base.take().unwrap_or(Item::Space(0.0))),
                    under: Some(self.part(parts, at, inside)),
                    over: Some(self.part(parts, at + 1, inside)),
                    are_limits: false,
                });
            }
            items.extend(base);
            items
        };
        let mut items = pairs(before.get(1..).unwrap_or_default(), Item::Space(0.0));
        items.extend(pairs(after, base));
        Item::Row(items)
    }

    fn table(&mut self, node: NodeId, style: Style) -> Item {
        let list = |reader: &Self, node, name: &str| -> Vec<String> {
            let value = reader.attribute(node, name).unwrap_or_default();
            value.split_whitespace().map(str::to_owned).collect()
        };
        let own = self.attribute(node, "displaystyle");
        let inside = Style {
            is_display: own.is_some_and(|own| own == "true"),
            ..style
        };
        let aligns = list(self, node, "columnalign");
        let mut rows = Vec::new();
        for row in self.elements(node) {
            let mut cells = self.elements(row);
            // The number of the formula goes after it.
            if self.name(row) == "mlabeledtr" && !cells.is_empty() {
                cells.rotate_left(1);
            }
            let row_aligns = list(self, row, "columnalign");
            let mut all = Vec::new();
            for (at, cell) in cells.into_iter().enumerate() {
                let own = list(self, cell, "columnalign").into_iter().next();
                let from = |list: &[String]| list.get(at).or(list.last()).cloned();
                let align = own.or_else(|| from(&row_aligns)).or_else(|| from(&aligns));
                let span = self.attribute(cell, "columnspan");
                all.push(Cell {
                    content: self.children(cell, inside),
                    align: match align.as_deref() {
                        Some("left") => Align::Left,
                        Some("right") => Align::Right,
                        _ => Align::Center,
                    },
                    span: span.and_then(|span| span.parse().ok()).unwrap_or(1),
                });
            }
            rows.push(all);
        }
        let spaces = |list: Vec<String>, usual: f32| {
            let list = list
                .iter()
                .map(|space| length(space).unwrap_or(usual).max(0.0));
            let mut list: Vec<_> = list.collect();
            if list.is_empty() {
                list.push(usual);
            }
            list
        };
        let lines = |list: Vec<String>| list.iter().map(|line| line != "none").collect();
        let frame = self.attribute(node, "frame");
        Item::Table(Table {
            rows,
            column_spaces: spaces(list(self, node, "columnspacing"), 0.8),
            row_spaces: spaces(list(self, node, "rowspacing"), 0.4),
            column_lines: lines(list(self, node, "columnlines")),
            row_lines: lines(list(self, node, "rowlines")),
            has_frame: frame.is_some_and(|frame| frame != "none"),
            size: style.size(),
        })
    }
}

/// The sign that decides the space around something.
fn operator(item: &Item) -> Option<&Letters> {
    match item {
        Item::Letters(letters) => letters.is_operator.then_some(letters),
        Item::Scripts { base, .. } => operator(base),
        _ => None,
    }
}

fn operator_mut(item: &mut Item) -> Option<&mut Letters> {
    match item {
        Item::Letters(letters) => letters.is_operator.then_some(letters),
        Item::Scripts { base, .. } => operator_mut(base),
        _ => None,
    }
}

/// Gives each sign of a row its space.
fn spread(items: &mut [Item], level: u8) {
    let is_space = |item: &Item| matches!(item, Item::Space(_));
    let kinds: Vec<_> = items
        .iter()
        .map(|item| operator(item).map(|letters| sign(&letters.text)))
        .collect();
    let seen: Vec<_> = (0..items.len())
        .filter(|&at| !is_space(&items[at]))
        .collect();
    for (order, &at) in seen.iter().enumerate() {
        let Some(kind) = kinds[at] else { continue };
        let last = order.checked_sub(1).map(|order| kinds[seen[order]]);
        let next = seen.get(order + 1).map(|&at| kinds[at]);
        // As the sign of a number.
        let is_first = match last {
            None => true,
            Some(last) => matches!(
                last,
                Some(Sign::Relation | Sign::Operation | Sign::Comma | Sign::Large)
            ),
        };
        let Some(letters) = operator_mut(&mut items[at]) else {
            continue;
        };
        let is_name = letters.text.chars().all(char::is_alphabetic);
        let (before, after) = match kind {
            _ if level > 0 => (0.0, 0.0),
            Sign::Relation => (5.0, 5.0),
            Sign::Operation if is_first || next.is_none() => (0.0, 0.0),
            Sign::Operation => (4.0, 4.0),
            Sign::Comma => (0.0, 3.0),
            Sign::Large => (if last.is_some() { 3.0 } else { 0.0 }, 3.0),
            Sign::Other if is_name && next != Some(Some(Sign::Bracket)) => (0.0, 3.0),
            _ => (0.0, 0.0),
        };
        let (own_before, own_after) = letters.spaces;
        letters.spaces = (
            own_before.or(Some(before / 18.0)),
            own_after.or(Some(after / 18.0)),
        );
    }
}

impl Letters {
    fn spaces(&self) -> (f32, f32) {
        (self.spaces.0.unwrap_or(0.0), self.spaces.1.unwrap_or(0.0))
    }
}

impl Placed {
    fn add(&mut self, other: Self, x: f32, y: f32) {
        for mut piece in other.pieces {
            match &mut piece {
                Piece::Letters { left, top, .. } => {
                    *left += x;
                    *top += y;
                }
                Piece::Shape(shape) => shape
                    .path
                    .apply_affine(Affine::translate((f64::from(x), f64::from(y)))),
            }
            self.pieces.push(piece);
        }
        let size = &mut self.size;
        size.width = size.width.max(x + other.size.width);
        size.rise = size.rise.max(other.size.rise - y);
        size.depth = size.depth.max(other.size.depth + y);
    }

    fn line(&mut self, points: &[(f32, f32)], width: f32) {
        let mut path = BezPath::new();
        for (at, &(x, y)) in points.iter().enumerate() {
            let point = (f64::from(x), f64::from(y));
            if at == 0 {
                path.move_to(point);
            } else {
                path.line_to(point);
            }
        }
        self.shape(path, Some(width));
    }

    fn shape(&mut self, path: BezPath, line: Option<f32>) {
        self.pieces.push(Piece::Shape(Shape { path, line }));
    }
}

/// Finds the place of everything.
struct Measure<'a> {
    document: &'a BaseDocument,
    /// The size of the letters of the formula, in CSS pixels.
    letter: f32,
}

impl Measure<'_> {
    fn place(&self, item: &Item) -> Placed {
        match item {
            Item::Letters(letters) => self.letters(letters),
            Item::Space(width) => Placed {
                size: Size {
                    width: *width,
                    ..Size::default()
                },
                pieces: Vec::new(),
            },
            Item::Row(items) => self.row(items),
            Item::Fraction { parts, line } => self.fraction(parts, *line),
            Item::Root { content, index } => self.root(content, index.as_deref()),
            Item::Scripts {
                base,
                under,
                over,
                are_limits,
            } => {
                let (under, over) = (under.as_deref(), over.as_deref());
                if *are_limits {
                    self.limits(base, under, over)
                } else {
                    self.scripts(base, under, over)
                }
            }
            Item::Table(table) => self.table(table),
        }
    }

    fn letters(&self, letters: &Letters) -> Placed {
        let mut placed = Placed::default();
        let node = self.document.get_node(letters.node);
        let element = node.and_then(|node| node.element_data());
        let text = element.and_then(|element| element.inline_layout_data.as_deref());
        let line = text.and_then(|text| text.layout.lines().next());
        let (Some(text), Some(line)) = (text, line) else {
            return placed;
        };
        let unit = self.document.viewport().scale() * self.letter;
        let (mut rise, mut depth) = (f32::MIN, f32::MIN);
        let mut last = None;
        for item in line.items() {
            let PositionedLayoutItem::GlyphRun(glyphs) = item else {
                continue;
            };
            let run = glyphs.run();
            if last.replace(run.index()) == Some(run.index()) {
                continue;
            }
            let font = run.font();
            let Ok(font) = FontRef::from_index(font.data.as_ref(), font.index) else {
                continue;
            };
            let variation: Vec<_> = run
                .normalized_coords()
                .iter()
                .map(|at| F2Dot14::from_bits(at.to_bits()))
                .collect();
            let metrics = font.glyph_metrics(FontSize::new(run.font_size()), &variation[..]);
            for cluster in run.visual_clusters() {
                for glyph in cluster.glyphs() {
                    if let Some(bounds) = metrics.bounds(GlyphId::new(glyph.id)) {
                        rise = rise.max(bounds.y_max + glyph.y);
                        depth = depth.max(-bounds.y_min - glyph.y);
                    }
                }
            }
        }
        let (before, after) = letters.spaces();
        let size = Size {
            width: text.layout.width() / unit,
            rise: rise.max(-2.0 * unit) / unit,
            depth: depth.max(-2.0 * unit) / unit,
        };
        // Large signs go around the middle of the line.
        let down = if letters.is_large {
            (size.rise - size.depth) / 2.0 - AXIS
        } else {
            0.0
        };
        placed.pieces.push(Piece::Letters {
            node: letters.node,
            own_style: letters.own_style.clone(),
            size: letters.size,
            font: letters.font,
            left: before,
            top: down - line.metrics().baseline / unit,
            is_hidden: letters.is_hidden,
        });
        placed.size = Size {
            width: size.width + before + after,
            rise: size.rise - down,
            depth: size.depth + down,
        };
        placed
    }

    fn row(&self, items: &[Item]) -> Placed {
        // Of a tall bracket with something at its side, only the bracket for now. Placing
        // the rest twice in each level would never end.
        let mut all: Vec<_> = items
            .iter()
            .map(|item| self.place(bracket(item).map_or(item, |(base, _, _)| base)))
            .collect();
        let halves = halves(items, &all);
        for ((item, placed), half) in items.iter().zip(&mut all).zip(halves) {
            if let Item::Letters(letters) = item
                && letters.can_stretch
            {
                stretch(letters, placed, half);
            } else if let Some((base, under, over)) = bracket(item) {
                let mut base_placed = std::mem::take(placed);
                if let Item::Letters(letters) = base {
                    stretch(letters, &mut base_placed, half);
                }
                *placed = self.around(base_placed, 0.0, under, over);
            }
        }
        let mut row = Placed::default();
        let mut left = 0.0;
        let mut is_empty = true;
        for placed in all {
            let width = placed.size.width;
            if is_empty && !placed.pieces.is_empty() {
                row.size.rise = placed.size.rise;
                row.size.depth = placed.size.depth;
                is_empty = false;
            }
            row.add(placed, left, 0.0);
            left += width;
        }
        row.size.width = left.max(0.0);
        row
    }

    fn fraction(&self, parts: &[Box<Item>; 2], line: f32) -> Placed {
        let [top, bottom] = parts.each_ref().map(|part| self.place(part));
        let mut placed = Placed::default();
        let gap = 0.13 + line / 2.0;
        let width = top.size.width.max(bottom.size.width) + 0.12;
        let up = -(AXIS + gap + top.size.depth);
        let down = -AXIS + gap + bottom.size.rise;
        let left = |part: &Placed| 0.06 + (width - part.size.width) / 2.0;
        let (of_top, of_bottom) = (left(&top), left(&bottom));
        placed.add(top, of_top, up);
        placed.add(bottom, of_bottom, down);
        if line > 0.0 {
            placed.line(&[(0.06, -AXIS), (0.06 + width, -AXIS)], line);
        }
        placed.size.width = width + 0.12;
        placed
    }

    fn root(&self, content: &Item, index: Option<&Item>) -> Placed {
        let content = self.place(content);
        let mut placed = Placed::default();
        let top = -content.size.rise.max(0.45) - 0.14;
        let bottom = content.size.depth.max(0.0) + 0.06;
        let height = bottom - top;
        let index = index.map(|index| self.place(index));
        let start = index
            .as_ref()
            .map_or(0.0, |index| (index.size.width - 0.22).max(0.0));
        if let Some(index) = index {
            let raise = bottom - height * 0.5 - 0.08 - index.size.depth;
            placed.add(index, 0.04, raise);
        }
        let middle = bottom - (height * 0.5).min(0.62);
        let width = start + 0.62 + content.size.width;
        placed.line(
            &[
                (start + 0.04, middle + 0.05),
                (start + 0.15, middle),
                (start + 0.31, bottom),
            ],
            0.08,
        );
        placed.line(
            &[
                (start + 0.3, bottom + 0.02),
                (start + 0.55, top),
                (width, top),
            ],
            LINE,
        );
        placed.add(content, start + 0.59, 0.0);
        placed.size.rise = placed.size.rise.max(-top + LINE);
        placed.size.depth = placed.size.depth.max(bottom + 0.02);
        placed.size.width = width + 0.06;
        placed
    }

    fn scripts(&self, base: &Item, under: Option<&Item>, over: Option<&Item>) -> Placed {
        {
            // An integral leans to the right.
            let is_integral = |letters: &Letters| letters.text.starts_with(['∫', '∬', '∭', '∮']);
            let lean = match base {
                Item::Letters(letters) if is_integral(letters) => 0.25 * letters.size,
                _ => 0.0,
            };
            self.around(self.place(base), lean, under, over)
        }
    }

    /// The same with the main part in its place.
    fn around(
        &self,
        mut base: Placed,
        lean: f32,
        under: Option<&Item>,
        over: Option<&Item>,
    ) -> Placed {
        let size = base.size;
        let under = under.map(|under| self.place(under));
        let over = over.map(|over| self.place(over));
        let mut down = under.as_ref().map_or(0.0, |under| {
            0.18_f32.max(size.depth + 0.08).max(under.size.rise - 0.36)
        });
        let up = over.as_ref().map_or(0.0, |over| {
            0.38_f32.max(size.rise - 0.28).max(over.size.depth + 0.12)
        });
        if let (Some(under), Some(over)) = (&under, &over) {
            let gap = up - over.size.depth + down - under.size.rise;
            down += (0.16 - gap).max(0.0);
        }
        let left = size.width + 0.03;
        let mut width = left;
        for (script, y, left) in [(under, down, left - lean), (over, -up, left)] {
            if let Some(script) = script {
                width = width.max(left + script.size.width + 0.04);
                base.add(script, left, y);
            }
        }
        base.size.width = width;
        base
    }

    fn limits(&self, base: &Item, under: Option<&Item>, over: Option<&Item>) -> Placed {
        let main = self.place(base);
        let size = main.size;
        let wide = |item: Option<&Item>| match item {
            Some(Item::Letters(letters)) => wide(&letters.text),
            _ => None,
        };
        let drawn = [wide(under), wide(over)];
        let parts = [under, over].map(|part| part.map(|part| self.place(part)));
        let mut width = size.width;
        for (part, drawn) in parts.iter().zip(&drawn) {
            if let Some(part) = part.as_ref().filter(|_| drawn.is_none()) {
                width = width.max(part.size.width);
            }
        }
        let mut placed = Placed::default();
        let left = (width - size.width) / 2.0;
        placed.add(main, left, 0.0);
        placed.size = Size { width, ..size };
        for (at, (part, drawn)) in parts.into_iter().zip(drawn).enumerate() {
            let Some(mut part) = part else { continue };
            let is_over = at == 1;
            if let Some(kind) = drawn {
                hide(&mut part);
                let start = if is_over {
                    -size.rise - 0.1
                } else {
                    size.depth + 0.1
                };
                let height = kind.draw(&mut placed, left, size.width, start, is_over);
                part.size = Size {
                    width: part.size.width.min(width),
                    rise: 0.0,
                    depth: 0.0,
                };
                let middle = (width - part.size.width) / 2.0;
                placed.add(part, middle, start);
                if is_over {
                    placed.size.rise = placed.size.rise.max(size.rise + 0.1 + height);
                } else {
                    placed.size.depth = placed.size.depth.max(size.depth + 0.1 + height);
                }
                continue;
            }
            let y = if is_over {
                -size.rise - 0.14 - part.size.depth
            } else {
                size.depth + 0.14 + part.size.rise
            };
            let middle = (width - part.size.width) / 2.0;
            placed.add(part, middle, y);
        }
        placed.size.width = width;
        placed
    }

    fn table(&self, table: &Table) -> Placed {
        let unit = table.size;
        let rows: Vec<Vec<_>> = table
            .rows
            .iter()
            .map(|row| row.iter().map(|cell| self.place(&cell.content)).collect())
            .collect();
        let nth = |list: &[f32], at: usize| {
            let space = list.get(at).or(list.last()).copied();
            space.unwrap_or(0.0) * unit
        };
        let has_line =
            |list: &[bool], at: usize| list.get(at).or(list.last()).copied().unwrap_or(false);
        // Wider ones are not of a real book.
        let clamp = |span: usize| span.clamp(1, 100);
        let columns = |row: &Vec<Cell>| row.iter().map(|cell| clamp(cell.span)).sum::<usize>();
        let count = table.rows.iter().map(columns).max().unwrap_or(0);
        let mut widths = vec![0.0_f32; count];
        for (row, cells) in table.rows.iter().zip(&rows) {
            let mut column = 0;
            for (cell, placed) in row.iter().zip(cells) {
                if clamp(cell.span) == 1 {
                    widths[column] = widths[column].max(placed.size.width);
                }
                column += clamp(cell.span);
            }
        }
        let mut lefts = Vec::with_capacity(count + 1);
        let mut left = if table.has_frame { 0.4 * unit } else { 0.0 };
        for (column, width) in widths.iter().enumerate() {
            lefts.push(left);
            left += width + nth(&table.column_spaces, column);
        }
        lefts.push(left);
        let ends: Vec<_> = lefts
            .iter()
            .zip(&widths)
            .map(|(left, width)| left + width)
            .collect();
        let mut right = ends.last().copied().unwrap_or(0.0);

        let mut placed = Placed::default();
        let mut top = if table.has_frame { 0.3 * unit } else { 0.0 };
        let mut borders = Vec::new();
        let mut all = Placed::default();
        let last = rows.len().saturating_sub(1);
        for (number, (row, cells)) in table.rows.iter().zip(rows).enumerate() {
            let tallest = |of: fn(&Size) -> f32, least: f32| {
                let sizes = cells.iter().filter(|cell| !cell.pieces.is_empty());
                sizes
                    .map(|cell| of(&cell.size))
                    .fold(least * unit, f32::max)
            };
            let rise = tallest(|size| size.rise, 0.68);
            let depth = tallest(|size| size.depth, 0.2);
            let mut column = 0;
            for (cell, content) in row.iter().zip(cells) {
                let end = column + clamp(cell.span) - 1;
                let space = ends[end] - lefts[column] - content.size.width;
                let x = lefts[column]
                    + match cell.align {
                        Align::Left => 0.0,
                        Align::Center => space / 2.0,
                        Align::Right => space,
                    };
                right = right.max(x + content.size.width);
                all.add(content, x.max(0.0), top + rise);
                column = end + 1;
            }
            top += rise + depth;
            if number < last {
                // Tall rows would seem one.
                let more = if rise + depth > 2.0 * unit {
                    0.3 * unit
                } else {
                    0.0
                };
                let space = nth(&table.row_spaces, number) + more;
                if has_line(&table.row_lines, number) {
                    borders.push(top + space / 2.0);
                }
                top += space;
            }
        }
        if table.has_frame {
            top += 0.3 * unit;
            right += 0.4 * unit;
        }
        let up = -top / 2.0 - AXIS;
        placed.add(all, 0.0, up);
        // Nobody could tell more lines than these apart.
        for column in 0..count.saturating_sub(1).min(1000) {
            if has_line(&table.column_lines, column) {
                let x = f32::midpoint(ends[column], lefts[column + 1]);
                placed.line(&[(x, up), (x, up + top)], LINE);
            }
        }
        for y in borders {
            placed.line(&[(0.0, up + y), (right, up + y)], LINE);
        }
        if table.has_frame {
            let (low, high) = (up, up + top);
            let corners = [
                (0.0, low),
                (right, low),
                (right, high),
                (0.0, high),
                (0.0, low),
            ];
            placed.line(&corners, LINE);
        }
        placed.size = Size {
            width: right,
            rise: -up,
            depth: up + top,
        };
        placed
    }
}

/// A bracket that can be tall, and what is under and over its side.
fn bracket(item: &Item) -> Option<(&Item, Option<&Item>, Option<&Item>)> {
    let Item::Scripts {
        base,
        under,
        over,
        are_limits: false,
    } = item
    else {
        return None;
    };
    let is_tall = matches!(&**base, Item::Letters(letters) if letters.can_stretch);
    is_tall.then_some((&**base, under.as_deref(), over.as_deref()))
}

/// How tall each bracket is over and under the middle of the line: as what is between
/// it and its pair. Without a pair, as the whole row.
fn halves(items: &[Item], all: &[Placed]) -> Vec<f32> {
    let half = |size: Size| (size.rise - AXIS).max(size.depth + AXIS);
    let mut halves = vec![0.0; items.len()];
    // The open ones, and the tallest thing after each one.
    let mut open: Vec<(usize, &str, f32)> = vec![(usize::MAX, "", 0.0)];
    let mut alone = Vec::new();
    let mut tallest: f32 = 0.0;
    for (at, (item, placed)) in items.iter().zip(all).enumerate() {
        let sign = operator(item).filter(|sign| sign.can_stretch);
        let Some(sign) = sign else {
            if !placed.pieces.is_empty() {
                let half = half(placed.size);
                tallest = tallest.max(half);
                if let Some((_, _, inside)) = open.last_mut() {
                    *inside = inside.max(half);
                }
            }
            continue;
        };
        const PAIRS: [(&str, &str); 8] = [
            ("(", ")"),
            ("[", "]"),
            ("{", "}"),
            ("⟨", "⟩"),
            ("〈", "〉"),
            ("\u{2329}", "\u{232a}"),
            ("⌊", "⌋"),
            ("⌈", "⌉"),
        ];
        let is_same = |text: &str| text == "|" || text == "‖" || text == "∥";
        let closes = |start: &str| {
            PAIRS.contains(&(start, &sign.text)) || is_same(start) && start == sign.text
        };
        if open.len() > 1 && open.last().is_some_and(|(_, start, _)| closes(start)) {
            let Some((start, _, inside)) = open.pop() else {
                continue;
            };
            halves[start] = inside;
            halves[at] = inside;
            if let Some((_, _, around)) = open.last_mut() {
                *around = around.max(inside);
            }
        } else if PAIRS.iter().any(|(start, _)| *start == sign.text) || is_same(&sign.text) {
            open.push((at, &sign.text, 0.0));
        } else {
            alone.push(at);
        }
    }
    alone.extend(open.iter().skip(1).map(|(at, _, _)| *at));
    for at in alone {
        halves[at] = tallest;
    }
    halves
}

fn hide(placed: &mut Placed) {
    for piece in &mut placed.pieces {
        if let Piece::Letters { is_hidden, .. } = piece {
            *is_hidden = true;
        }
    }
}

/// Signs as wide as what they go over.
#[derive(Clone, Copy)]
enum Wide {
    Line,
    Brace,
}

fn wide(text: &str) -> Option<Wide> {
    match text {
        "¯" | "‾" | "_" | "\u{304}" | "\u{305}" | "\u{332}" | "―" | "─" => Some(Wide::Line),
        "⏞" | "⏟" | "︷" | "︸" => Some(Wide::Brace),
        _ => None,
    }
}

impl Wide {
    /// Draws it from `y`, up or down, and gives its height.
    fn draw(self, placed: &mut Placed, left: f32, width: f32, y: f32, is_over: bool) -> f32 {
        let side = if is_over { -1.0 } else { 1.0 };
        match self {
            Self::Line => {
                placed.line(&[(left + 0.03, y), (left + width - 0.03, y)], LINE);
                LINE
            }
            Self::Brace => {
                let point = |x: f32, up: f32| (f64::from(left + x), f64::from(y + up * side));
                let middle = width / 2.0;
                let curve = 0.25_f32.min(width / 4.0);
                let mut path = BezPath::new();
                path.move_to(point(0.0, 0.0));
                path.quad_to(point(0.0, 0.13), point(curve, 0.13));
                path.line_to(point(middle - curve, 0.13));
                path.quad_to(point(middle, 0.13), point(middle, 0.28));
                path.quad_to(point(middle, 0.13), point(middle + curve, 0.13));
                path.line_to(point(width - curve, 0.13));
                path.quad_to(point(width, 0.13), point(width, 0.0));
                placed.shape(path, Some(LINE));
                0.3
            }
        }
    }
}

/// Changes a bracket for a drawing of it, `half` over and under the middle of the line,
/// if its letter is not tall enough.
fn stretch(letters: &Letters, placed: &mut Placed, half: f32) {
    let size = placed.size;
    let own = (size.rise - AXIS).max(size.depth + AXIS);
    // Fonts have these with too much space.
    let is_angle = ["⟨", "⟩", "〈", "〉", "\u{2329}", "\u{232a}"].contains(&&*letters.text);
    let half = if is_angle { half.max(0.5) } else { half };
    if half <= own * 1.12 && !is_angle || letters.is_hidden {
        return;
    }
    let (before, after) = letters.spaces();
    let half = half + 0.04;
    let (top, bottom) = (-AXIS - half, -AXIS + half);
    let height = 2.0 * half;
    let wide = (0.32 + height * 0.04).min(0.6);
    let mut path = BezPath::new();
    let mut line = Some(0.07);
    let at = |x: f32, y: f32| (f64::from(before + x), f64::from(y));
    let mut width = wide;
    let c = letters.text.chars().next().unwrap_or('|');
    let is_closed = matches!(c, ')' | ']' | '}' | '⟩' | '⌉' | '⌋' | '\u{232a}' | '〉');
    // The opening ones, and the others are the same from the other side.
    let side = |x: f32| if is_closed { wide - x } else { x };
    match c {
        '(' | ')' => {
            let (far, near) = (side(wide - 0.05), side(0.07));
            let inner = side(0.07 + 0.09 + height * 0.004);
            let pull = half * 0.45;
            path.move_to(at(far, top));
            path.curve_to(
                at(near, top + pull),
                at(near, bottom - pull),
                at(far, bottom),
            );
            path.line_to(at(side(wide - 0.02), bottom - 0.02));
            path.curve_to(
                at(inner, bottom - pull),
                at(inner, top + pull),
                at(side(wide - 0.02), top + 0.02),
            );
            path.close_path();
            line = None;
        }
        '{' | '}' => {
            let (near, stem, far) = (side(0.05), side(wide / 2.0), side(wide - 0.05));
            let curve = (half * 0.4).min(0.3);
            path.move_to(at(far, top));
            path.quad_to(at(stem, top), at(stem, top + curve));
            path.line_to(at(stem, -AXIS - curve));
            path.quad_to(at(stem, -AXIS), at(near, -AXIS));
            path.quad_to(at(stem, -AXIS), at(stem, -AXIS + curve));
            path.line_to(at(stem, bottom - curve));
            path.quad_to(at(stem, bottom), at(far, bottom));
        }
        '⟨' | '⟩' | '〈' | '〉' | '\u{2329}' | '\u{232a}' => {
            path.move_to(at(side(wide - 0.05), top));
            path.line_to(at(side(0.06), -AXIS));
            path.line_to(at(side(wide - 0.05), bottom));
        }
        '|' | '‖' | '∥' => {
            let count = if c == '|' { 1 } else { 2 };
            width = 0.12 + 0.16 * count as f32;
            for number in 0..count {
                let x = 0.14 + 0.18 * number as f32;
                path.move_to(at(x, top));
                path.line_to(at(x, bottom));
            }
            line = Some(LINE);
        }
        _ => {
            let (stem, far) = (side(0.12), side(wide - 0.05));
            if !matches!(c, '⌊' | '⌋') {
                path.move_to(at(far, top));
                path.line_to(at(stem, top));
            } else {
                path.move_to(at(stem, top));
            }
            path.line_to(at(stem, bottom));
            if !matches!(c, '⌈' | '⌉') {
                path.line_to(at(far, bottom));
            }
        }
    }
    hide(placed);
    placed.shape(path, line);
    placed.size = Size {
        width: width + before + after,
        rise: -top + 0.04,
        depth: bottom + 0.04,
    };
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_lengths() {
        assert_eq!(length("2em"), Some(2.0));
        assert_eq!(length("1ex"), Some(0.5));
        assert_eq!(length("-0.5em"), Some(-0.5));
        assert_eq!(length("1e30em"), Some(50.0));
        assert_eq!(length("thickmathspace"), Some(5.0 / 18.0));
        assert_eq!(length("wide"), None);
        assert_eq!(length(""), None);
    }

    #[test]
    fn knows_the_signs() {
        assert!(
            "=<→∈≤⊆"
                .chars()
                .all(|c| sign(&c.to_string()) == Sign::Relation)
        );
        assert!(
            "+−×⋅∪"
                .chars()
                .all(|c| sign(&c.to_string()) == Sign::Operation)
        );
        assert!(
            "([{|⟩⌋"
                .chars()
                .all(|c| sign(&c.to_string()) == Sign::Bracket)
        );
        assert!("∑∫⋃".chars().all(|c| sign(&c.to_string()) == Sign::Large));
        assert!(sign("det") == Sign::Other && sign("\u{2061}") == Sign::Unseen);
    }
}
