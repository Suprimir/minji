// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! The small signs next to each letter that Japanese and Chinese use as others use
//! italics. The styles know them, but Blitz does not draw them.

use std::collections::HashSet;

use anyrender::{AntiAliasing, Glyph, GlyphPixelSnap, PaintScene};
use blitz_dom::{
    BaseDocument, CopyStyleGetters, Node, NodeData, NodeId, QualName, local_name, ns,
    util::{Color, ToColorColor},
};
use kurbo::{Affine, BezPath, Circle, Point, Shape as _, Stroke};
use parley::layout::PositionedLayoutItem;
use peniko::{Fill, FontData};
use skrifa::{
    FontRef, MetadataProvider,
    instance::{LocationRef, Size},
};
use style::values::{
    computed::text::TextEmphasisStyle,
    specified::text::{TextEmphasisPosition, TextEmphasisShapeKeyword as Shape},
};

use super::dom;

/// For elements inside of a line. The signs need some space over it.
pub(super) const CSS: &str = "[minji-emphasis]{line-height:1.7!important}";
const ATTRIBUTE: &str = "minji-emphasis";
/// The names that books give to it, which the styles do not know.
const NAMES: [&str; 2] = ["-epub-text-emphasis", "-webkit-text-emphasis"];
/// Those of a chapter.
const MAX_SIGNS: usize = 200_000;

/// Has to be called before reading a chapter.
pub(super) fn enable() {
    style_config::set_pref!("layout.css.text-emphasis.enabled", true);
}

/// Changes the names in a style sheet.
pub(super) fn rename(sheet: Vec<u8>) -> Vec<u8> {
    let find = |from: &[u8]| {
        let mut all = from.windows(NAMES[1].len()).enumerate();
        all.find_map(|(at, part)| {
            let name = NAMES
                .iter()
                .find(|name| part.starts_with(name.as_bytes()))?;
            Some((at, name.len()))
        })
    };
    let mut rest = sheet.as_slice();
    let mut renamed = Vec::new();
    while let Some((at, size)) = find(rest) {
        renamed.extend(&rest[..at]);
        renamed.extend(b"text-emphasis");
        rest = &rest[at + size..];
    }
    if renamed.is_empty() {
        return sheet;
    }
    renamed.extend(rest);
    renamed
}

/// The same for the styles inside of a chapter.
pub(super) fn rename_inside(document: &mut BaseDocument) {
    let is_named = |text: &str| NAMES.iter().any(|name| text.contains(name));
    let renamed = |text: &str| String::from_utf8(rename(text.as_bytes().to_vec())).ok();
    let mut sheets = Vec::new();
    let mut styles = Vec::new();
    for node in dom::elements(document) {
        if let Some(style) = node
            .attr(local_name!("style"))
            .filter(|text| is_named(text))
        {
            styles.push((node.id, renamed(style)));
        }
        if node
            .element_data()
            .is_some_and(|element| &*element.name.local == "style")
        {
            for &child in &node.children {
                if let Some(NodeData::Text(text)) = document.get_node(child).map(|node| &node.data)
                    && is_named(&text.content)
                {
                    sheets.push((node.id, child, renamed(&text.content)));
                }
            }
        }
    }
    for (element, style) in styles {
        if let Some(style) = style {
            let name = QualName::new(None, ns!(), local_name!("style"));
            document.mutate().set_attribute(element, name, &style);
        }
    }
    for (element, text, sheet) in sheets {
        if let Some(sheet) = sheet {
            document.mutate().set_node_text(text, &sheet);
            document.upsert_stylesheet_for_node(element);
        }
    }
}

/// Makes space for the signs, and says whether there are any. The styles have to be known.
pub(super) fn prepare(document: &mut BaseDocument) -> bool {
    let mut found = Vec::new();
    let mut has_any = false;
    for node in dom::elements(document).filter(|node| has_signs(node)) {
        has_any = true;
        let parent = node.parent.and_then(|parent| document.get_node(parent));
        let is_first = !parent.is_some_and(has_signs);
        let is_inside = node
            .display_style()
            .is_some_and(|kind| kind.is_inline_flow());
        if is_first && is_inside {
            found.push(node.id);
        }
    }
    for element in found {
        let name = QualName::new(None, ns!(), ATTRIBUTE.into());
        document.mutate().set_attribute(element, name, "");
    }
    has_any
}

fn has_signs(node: &Node) -> bool {
    let style = node.primary_styles();
    style.is_some_and(|style| {
        style.get_inherited_text().text_emphasis_style != TextEmphasisStyle::None
    })
}

/// How the letters of an element are marked.
#[derive(Clone)]
struct Look {
    sign: Sign,
    color: Color,
    is_under: bool,
}

#[derive(Clone)]
enum Sign {
    Drawn(Shape, bool),
    Letter(char),
}

impl Look {
    fn read(document: &BaseDocument, element: NodeId, is_vertical: bool) -> Option<Self> {
        let node = document.get_node(element)?;
        let style = node.primary_styles()?;
        let sign = match style.get_inherited_text().text_emphasis_style.clone() {
            TextEmphasisStyle::None => return None,
            TextEmphasisStyle::Keyword { fill, shape } => Sign::Drawn(shape, fill.is_filled()),
            TextEmphasisStyle::String(text) => {
                Sign::Letter(text.chars().find(|c| !c.is_whitespace())?)
            }
        };
        let color = style.get_inherited_text().text_emphasis_color.clone();
        let color = color.resolve_to_absolute(&style.clone_color());
        let position = style.get_inherited_text().text_emphasis_position;
        let is_under = if position.contains(TextEmphasisPosition::AUTO) {
            // Chinese has them under its letters.
            !is_vertical && is_chinese(document, node)
        } else if is_vertical {
            position.contains(TextEmphasisPosition::LEFT)
        } else {
            position.contains(TextEmphasisPosition::UNDER)
        };
        // The readings are in their place.
        let mut next = Some(node);
        while let Some(node) = next {
            if !is_under
                && node
                    .element_data()
                    .is_some_and(|element| &*element.name.local == "ruby")
            {
                return None;
            }
            next = node.parent.and_then(|parent| document.get_node(parent));
        }
        Some(Self {
            sign,
            color: color.as_color_color(),
            is_under,
        })
    }
}

fn is_chinese(document: &BaseDocument, node: &Node) -> bool {
    let mut next = Some(node);
    while let Some(node) = next {
        if let Some(language) = node.attr(local_name!("lang")) {
            return language.to_ascii_lowercase().starts_with("zh");
        }
        next = node.parent.and_then(|parent| document.get_node(parent));
    }
    false
}

/// A sign in its place.
pub(super) struct Placed {
    look: Look,
    /// Its middle, in pixels from the start of the strip.
    middle: (f32, f32),
    /// The size of its square, in pixels.
    size: f32,
    /// To draw a letter of the book.
    font: Option<FontData>,
}

/// Places the signs with the present layout. `texts` are the elements with lines, and
/// where they start in CSS pixels. The letters of `combined` elements have one together.
pub(super) fn place(
    document: &BaseDocument,
    texts: impl Iterator<Item = (NodeId, (f32, f32))>,
    combined: &HashSet<NodeId>,
    is_vertical: bool,
) -> Vec<Placed> {
    let scale = document.viewport().scale();
    let mut placed = Vec::new();
    let mut known: Option<(NodeId, Option<Look>)> = None;
    for (block, (left, top)) in texts {
        let element = document.get_node(block).and_then(Node::element_data);
        let Some(text) = element.and_then(|element| element.inline_layout_data.as_ref()) else {
            continue;
        };
        for line in text.layout.lines() {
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
                let size = run.font_size();
                let baseline = top * scale + line.metrics().baseline;
                let mut right = left * scale + glyphs.offset();
                let mut clusters = run.visual_clusters().peekable();
                while let Some(cluster) = clusters.next() {
                    let start = right;
                    right += cluster.advance();
                    let id = cluster.style().brush.id;
                    let is_combined = is_vertical && combined.contains(&id);
                    if is_combined {
                        while let Some(next) = clusters.next_if(|next| next.style().brush.id == id)
                        {
                            right += next.advance();
                        }
                    }
                    if known.as_ref().is_none_or(|(known, _)| *known != id) {
                        known = Some((id, Look::read(document, id, is_vertical)));
                    }
                    let Some(look) = known.as_ref().and_then(|(_, look)| look.as_ref()) else {
                        continue;
                    };
                    let letter = text.text.get(cluster.text_range());
                    let letter = letter.and_then(|letter| letter.chars().next());
                    if !is_combined && !letter.is_some_and(takes_sign) {
                        continue;
                    }
                    if placed.len() == MAX_SIGNS {
                        return placed;
                    }
                    // Next to the square of the letter.
                    let away = if look.is_under {
                        0.12 + 0.25
                    } else {
                        -0.88 - 0.25
                    };
                    let is_letter = matches!(look.sign, Sign::Letter(_));
                    placed.push(Placed {
                        look: look.clone(),
                        middle: (f32::midpoint(start, right), baseline + size * away),
                        size: size / 2.0,
                        font: is_letter.then(|| run.font().clone()),
                    });
                }
            }
        }
    }
    placed
}

/// Spaces and the signs of a text do not have another one, but those that are read do.
fn takes_sign(c: char) -> bool {
    c.is_alphanumeric()
        || "#%&*@§¶‰‱℃＃％＆＊＠〆〒".contains(c)
        || matches!(c, '\u{2190}'..='\u{22ff}' | '\u{25a0}'..='\u{27bf}')
}

impl Placed {
    /// Whether it can be seen in the strip between two places, in pixels.
    pub fn is_between(&self, top: f32, bottom: f32) -> bool {
        self.middle.1 + self.size > top && self.middle.1 - self.size < bottom
    }

    /// `view` goes from the strip to the image. The signs stay upright.
    pub fn draw(&self, scene: &mut impl PaintScene, view: Affine) {
        let middle = Point::new(self.middle.0.into(), self.middle.1.into());
        let size = f64::from(self.size);
        let place = Affine::translate((view * middle).to_vec2());
        let color = self.look.color;
        let enabled = AntiAliasing::Enabled;
        match self.look.sign {
            Sign::Letter(letter) => self.draw_letter(scene, place, letter),
            Sign::Drawn(shape, is_filled) => {
                let place = place * Affine::scale(size);
                let path = outline(shape);
                let line = Stroke::new(0.08_f64.max(0.8 / size));
                if is_filled && shape != Shape::DoubleCircle {
                    scene.fill(Fill::NonZero, place, color, None, &path, enabled);
                } else {
                    scene.stroke(&line, place, color, None, &path, enabled);
                }
                if shape == Shape::DoubleCircle {
                    let inside = Circle::new((0.0, 0.0), 0.2);
                    if is_filled {
                        scene.fill(Fill::NonZero, place, color, None, &inside, enabled);
                    } else {
                        scene.stroke(&line, place, color, None, &inside, enabled);
                    }
                }
            }
        }
    }

    fn draw_letter(&self, scene: &mut impl PaintScene, place: Affine, letter: char) {
        let Some(font) = &self.font else {
            return;
        };
        let Ok(letters) = FontRef::from_index(font.data.as_ref(), font.index) else {
            return;
        };
        let Some(glyph) = letters.charmap().map(letter) else {
            return;
        };
        let metrics = letters.glyph_metrics(Size::new(self.size), LocationRef::default());
        let width = metrics.advance_width(glyph).unwrap_or(self.size);
        let glyph = Glyph {
            id: glyph.to_u32(),
            x: -width / 2.0,
            y: self.size * 0.38,
        };
        scene.draw_glyphs(
            font,
            self.size,
            GlyphPixelSnap::None,
            &[],
            kurbo::Vec2::ZERO,
            Fill::NonZero,
            self.look.color,
            1.0,
            place,
            None,
            std::iter::once(glyph),
            AntiAliasing::Enabled,
        );
    }
}

/// The line around a sign, in a square of 1 with its middle at 0.
fn outline(shape: Shape) -> BezPath {
    let circle = |radius: f64| Circle::new((0.0, 0.0), radius).to_path(0.001);
    match shape {
        Shape::Dot => circle(0.2),
        Shape::Circle | Shape::DoubleCircle => circle(0.4),
        Shape::Triangle => {
            let mut path = BezPath::new();
            path.move_to((0.0, -0.38));
            path.line_to((0.43, 0.36));
            path.line_to((-0.43, 0.36));
            path.close_path();
            path
        }
        // As a drop that falls to the right.
        Shape::Sesame => {
            let mut path = BezPath::new();
            path.move_to((-0.3, -0.33));
            path.curve_to((0.0, -0.26), (0.36, 0.0), (0.33, 0.2));
            path.curve_to((0.31, 0.37), (0.11, 0.38), (0.02, 0.24));
            path.curve_to((-0.08, 0.08), (-0.14, -0.12), (-0.3, -0.33));
            path.close_path();
            path
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn changes_the_names() {
        let new = |old: &str| String::from_utf8(rename(old.as_bytes().to_vec())).unwrap();
        assert_eq!(
            new("a{-epub-text-emphasis-style:dot;-webkit-text-emphasis:open}"),
            "a{text-emphasis-style:dot;text-emphasis:open}"
        );
        assert_eq!(new("-epub-text-emphasis"), "-epub-text-emphasis");
        assert_eq!(new("a{b:c}"), "a{b:c}");
    }
}
