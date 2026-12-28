// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! Text from top to bottom, with its lines from right to left, as in Japanese books.
//!
//! Blitz places the boxes, but it does not draw such text well, so it is drawn here. The
//! rest of Minji sees the chapter turned: as if the lines went from left to right, one
//! under another. [`Turn`] goes from one to the other.

use std::collections::HashSet;

use anyrender::{AntiAliasing, Glyph, GlyphPixelSnap, PaintScene};
use blitz_dom::{
    BaseDocument, CopyStyleGetters, Node, NodeId, local_name,
    node::{ListItemLayoutPosition, Marker, TextBrush, TextLayout},
    util::{Color, ToColorColor},
};
use kurbo::{Affine, Vec2};
use parley::{
    Layout,
    layout::{Cluster, PositionedLayoutItem, Run},
};
use peniko::Fill;
use skrifa::{FontRef, MetadataProvider};

use super::{css, dom, ruby};
use crate::Rect;

/// From the baseline to the middle of a square letter, as times its size.
const MIDDLE: f32 = 0.38;

/// Whether the book wants its text from top to bottom.
pub(super) fn is_wanted(document: &BaseDocument, styles: &[String]) -> bool {
    let mut wanted = [None, None];
    let roots = ["html", "body"].map(|name| dom::first_named(document, name));
    let read = |declarations: &str| {
        let all = css::declarations(declarations);
        let values = all.filter(|(name, _)| name.ends_with("writing-mode"));
        let value = values.last()?.1.to_ascii_lowercase();
        Some(value.starts_with("vertical-rl") || value.starts_with("tb-rl"))
    };
    for style in styles.iter().filter(|style| style.contains("writing-mode")) {
        css::rules(style, &mut |selectors, declarations| {
            let Some(is_vertical) = read(declarations) else {
                return;
            };
            let elements = dom::chosen(document, selectors);
            for (root, wanted) in roots.iter().zip(&mut wanted) {
                if root.is_some_and(|root| elements.contains(&root)) {
                    *wanted = Some(is_vertical);
                }
            }
        });
    }
    for (root, wanted) in roots.iter().zip(&mut wanted) {
        let node = root.and_then(|root| document.get_node(root));
        let style = node.and_then(|node| node.attr(local_name!("style")));
        *wanted = style.and_then(read).or(*wanted);
    }
    let [html, body] = wanted;
    body.or(html).unwrap_or(false)
}

/// Elements whose letters go together in the place of one, such as the two digits of a
/// day.
pub(super) fn find_combined(document: &mut BaseDocument, styles: &[String]) -> HashSet<NodeId> {
    let mut combined = HashSet::new();
    for style in styles.iter().filter(|style| style.contains("text-combine")) {
        css::rules(style, &mut |selectors, declarations| {
            let mut all = css::declarations(declarations);
            if all.any(|(name, value)| name.contains("text-combine") && !value.starts_with("none"))
            {
                combined.extend(dom::chosen(document, selectors));
            }
        });
    }
    // One digit is narrow, but it takes the height of a letter.
    for &element in &combined {
        let Some(node) = document.get_node(element) else {
            continue;
        };
        let around = (1.0 - ruby::width(&node.text_content())) / 2.0;
        if let [text] = node.children[..]
            && around > 0.0
            && around < 0.5
        {
            ruby::add_space(document, text, around, true, false);
            ruby::add_space(document, text, around, true, true);
        }
    }
    combined
}

/// How the places of the document are seen by the rest of Minji.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(super) struct Turn {
    /// Where the first line starts. Without it, nothing is turned.
    right: Option<f32>,
}

impl Turn {
    pub fn of(document: &BaseDocument) -> Self {
        let root = document.try_root_element();
        let right = root.filter(|root| is_vertical(root)).map(|root| {
            let layout = root.final_layout();
            layout.location.x + layout.size.width
        });
        Self { right }
    }

    /// Places of the document, turned.
    pub fn turned(self, bounds: Rect) -> Rect {
        let Some(right) = self.right else {
            return bounds;
        };
        Rect {
            left: bounds.top,
            top: right - bounds.right,
            right: bounds.bottom,
            bottom: right - bounds.left,
        }
    }

    /// The opposite.
    pub fn back(self, turned: Rect) -> Rect {
        let Some(right) = self.right else {
            return turned;
        };
        Rect {
            left: right - turned.bottom,
            top: turned.left,
            right: right - turned.top,
            bottom: turned.right,
        }
    }

    /// The same for the sizes of the sides of a box.
    pub fn sides(self, sides: Rect) -> Rect {
        if self.right.is_none() {
            return sides;
        }
        Rect {
            left: sides.top,
            top: sides.right,
            right: sides.bottom,
            bottom: sides.left,
        }
    }

    pub fn right(self) -> Option<f32> {
        self.right
    }
}

fn is_vertical(node: &Node) -> bool {
    let style = node.primary_styles();
    style.is_some_and(|style| style.writing_mode.is_vertical())
}

/// Draws text that Blitz has placed.
pub(super) struct Writer<'a> {
    pub document: &'a BaseDocument,
    pub combined: &'a HashSet<NodeId>,
    /// From turned places, in pixels, to the image.
    pub view: Affine,
    /// The pixels across the lines that are seen.
    pub seen: (f32, f32),
    pub is_vertical: bool,
    /// Only the letters that Blitz draws as if they were not bold.
    pub only_bold: bool,
}

impl Writer<'_> {
    /// The text of an element, whose lines start at `left` and `top`, in CSS pixels.
    pub fn write(&self, scene: &mut impl PaintScene, element: NodeId, (left, top): (f32, f32)) {
        let node = self.document.get_node(element).and_then(Node::element_data);
        let Some(text) = node.and_then(|node| node.inline_layout_data.as_deref()) else {
            return;
        };
        let scale = self.document.viewport().scale();
        let start = (left * scale, top * scale);
        self.write_lines(scene, &text.layout, &text.text, start);
        if let Some((marker, name)) = self.marker(element).filter(|_| self.is_vertical) {
            // As Blitz does in the other direction.
            let left = start.0 - marker.full_width() - 8.0 * scale;
            let first = |layout: &Layout<TextBrush>| {
                let line = layout.lines().next();
                line.map_or(0.0, |line| line.metrics().baseline)
            };
            let top = start.1 + first(&text.layout) - first(marker);
            self.write_lines(scene, marker, &name, (left, top));
        }
    }

    /// The dot or the number of an element of a list, if this is its first text.
    fn marker(&self, element: NodeId) -> Option<(&Layout<TextBrush>, String)> {
        let node = self.document.get_node(element)?;
        let item = |node: &Node| {
            node.element_data()
                .is_some_and(|e| e.list_item_data.is_some())
        };
        let parent = || {
            let parent = self.document.get_node(node.parent?)?;
            let is_element = |child: &&NodeId| {
                let child = self.document.get_node(**child);
                child.is_some_and(|child| child.element_data().is_some())
            };
            (parent.children.iter().find(is_element) == Some(&element)).then_some(parent)
        };
        let node = if item(node) { node } else { parent()? };
        let list = node.element_data()?.list_item_data.as_deref()?;
        let ListItemLayoutPosition::Outside(layout) = &list.position else {
            return None;
        };
        let name = match &list.marker {
            Marker::Char(c) => c.to_string(),
            Marker::String(name) => name.clone(),
        };
        Some((layout, name))
    }

    fn write_lines(
        &self,
        scene: &mut impl PaintScene,
        layout: &Layout<TextBrush>,
        text: &str,
        (left, top): (f32, f32),
    ) {
        for line in layout.lines() {
            let metrics = line.metrics();
            // Readings and accents can go out of their line.
            let spare = metrics.line_height;
            if top + metrics.block_max_coord + spare < self.seen.0
                || top + metrics.block_min_coord - spare > self.seen.1
            {
                continue;
            }
            let baseline = top + metrics.baseline;
            let mut last = None;
            for item in line.items() {
                let PositionedLayoutItem::GlyphRun(glyphs) = item else {
                    continue;
                };
                let run = glyphs.run();
                // It comes in several pieces if it has several styles.
                if last.replace(run.index()) == Some(run.index())
                    || self.only_bold && !run.synthesis().embolden()
                {
                    continue;
                }
                self.write_run(scene, run, text, (left + glyphs.offset(), baseline));
            }
        }
    }

    fn write_run(
        &self,
        scene: &mut impl PaintScene,
        run: &Run<'_, TextBrush>,
        text: &str,
        (mut left, baseline): (f32, f32),
    ) {
        let size = run.font_size();
        let font = run.font();
        let letters = FontRef::from_index(font.data.as_ref(), font.index).ok();
        let mut pen = Pen::new(run);
        let mut last = None;
        let mut clusters = run.visual_clusters().peekable();
        while let Some(cluster) = clusters.next() {
            let id = cluster.style().brush.id;
            let color = self.color(id);
            if last.is_none_or(|(last, _)| last != id) {
                last = Some((id, self.is_vertical && self.is_link(id)));
            }
            let is_link = last.is_some_and(|(_, is_link)| is_link);
            let start = left;
            left += cluster.advance();
            if is_link {
                let line = f64::from(baseline + size * 0.2);
                let height = f64::from(size / 16.0).max(1.0);
                let line = kurbo::Rect::new(start.into(), line, left.into(), line + height);
                let enabled = AntiAliasing::Enabled;
                scene.fill(Fill::NonZero, self.view, color, None, &line, enabled);
            }
            let mut glyphs = Vec::new();
            add_glyphs(&cluster, 0.0, &mut glyphs);
            if !self.is_vertical {
                let place = Affine::translate((f64::from(start), f64::from(baseline)));
                pen.draw(scene, self.view * place, color, &glyphs);
                continue;
            }
            // The middle of the letters, in the image.
            let center = |left: f32, right: f32| {
                let place = (f32::midpoint(left, right), baseline - size * MIDDLE);
                self.view * kurbo::Point::new(f64::from(place.0), f64::from(place.1))
            };
            if self.combined.contains(&id) {
                while let Some(next) = clusters.next_if(|next| next.style().brush.id == id) {
                    add_glyphs(&next, left - start, &mut glyphs);
                    left += next.advance();
                }
                let width = f64::from(left - start);
                let fits = (f64::from(size) * 1.1 / width).min(1.0);
                let place = Affine::translate(center(start, left).to_vec2())
                    * Affine::scale_non_uniform(fits, 1.0)
                    * Affine::translate((-width / 2.0, f64::from(size) * 0.36));
                pen.draw(scene, place, color, &glyphs);
                continue;
            }
            let c = text
                .get(cluster.text_range())
                .and_then(|text| text.chars().next());
            // The font can have another drawing for this direction.
            let is_drawn_for_it = |c: char| {
                let usual = letters.as_ref().and_then(|font| font.charmap().map(c));
                let own = glyphs.first().map(|glyph| glyph.id);
                usual.map(|usual| usual.to_u32()) != own
            };
            let is_upright = c.is_some_and(|c| match stands(c) {
                Stands::Always => true,
                Stands::IfDrawn => is_drawn_for_it(c),
                Stands::Never => false,
            });
            if is_upright {
                let width = cluster.glyphs().map(|glyph| glyph.advance).sum::<f32>();
                // It can have the space between letters.
                let width = width.min(size);
                let place = Affine::translate(center(start, start + width).to_vec2())
                    * Affine::translate((-f64::from(width) / 2.0, f64::from(size * MIDDLE)));
                pen.draw(scene, place, color, &glyphs);
            } else {
                let place = Affine::translate((f64::from(start), f64::from(baseline)));
                pen.draw(scene, self.view * place, color, &glyphs);
            }
        }
    }

    fn is_link(&self, element: NodeId) -> bool {
        let mut next = Some(element);
        while let Some(node) = next.and_then(|id| self.document.get_node(id)) {
            let element = node.element_data();
            if element.is_some_and(|element| &*element.name.local == "a")
                && node.attr(local_name!("href")).is_some()
            {
                return true;
            }
            next = node.parent;
        }
        false
    }

    fn color(&self, element: NodeId) -> Color {
        let style = self.document.get_node(element);
        let style = style.and_then(Node::primary_styles);
        style.map_or(Color::BLACK, |style| style.clone_color().as_color_color())
    }
}

/// What every letter of a run shares.
struct Pen<'a> {
    run: &'a Run<'a, TextBrush>,
    variation: Vec<i16>,
    skew: Option<Affine>,
}

impl<'a> Pen<'a> {
    fn new(run: &'a Run<'a, TextBrush>) -> Self {
        let skew = |angle: f32| Affine::skew(-f64::from(angle.to_radians().tan()), 0.0);
        let coordinates = run.normalized_coords().iter();
        Self {
            run,
            variation: coordinates.map(|at| at.to_bits()).collect(),
            skew: run.synthesis().skew().map(skew),
        }
    }

    fn draw(&mut self, scene: &mut impl PaintScene, place: Affine, color: Color, glyphs: &[Glyph]) {
        scene.draw_glyphs(
            self.run.font(),
            self.run.font_size(),
            GlyphPixelSnap::None,
            &self.variation,
            bold(self.run),
            Fill::NonZero,
            color,
            1.0,
            place,
            self.skew,
            glyphs.iter().copied(),
            AntiAliasing::Enabled,
        );
    }
}

/// How much wider the letters are at each side, if they have to be bold and the font only
/// has the usual ones.
fn bold(run: &Run<'_, TextBrush>) -> Vec2 {
    let is_bold = run.synthesis().embolden();
    let size = if is_bold { run.font_size() / 68.0 } else { 0.0 };
    Vec2::new(size.into(), size.into())
}

/// Whether some letters of a text have to be made bold.
pub(super) fn has_bold(text: &TextLayout) -> bool {
    let mut lines = text.layout.lines();
    lines.any(|line| line.runs().any(|run| run.synthesis().embolden()))
}

fn add_glyphs(cluster: &Cluster<'_, TextBrush>, mut left: f32, glyphs: &mut Vec<Glyph>) {
    for glyph in cluster.glyphs() {
        glyphs.push(Glyph {
            id: glyph.id,
            x: left + glyph.x,
            y: -glyph.y,
        });
        left += glyph.advance;
    }
}

/// Whether a letter stays upright in vertical text.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Stands {
    Always,
    /// Only if the font has a drawing for it: if not, it is turned.
    IfDrawn,
    Never,
}

/// As in the annex 50 of Unicode, in a few ranges.
fn stands(c: char) -> Stands {
    match c {
        // Dashes, dots, quotes and brackets, and the long sound of Japanese.
        '\u{2010}'..='\u{2027}'
        | '\u{3008}'..='\u{3011}'
        | '\u{3014}'..='\u{301f}'
        | '\u{3030}'
        | '\u{30a0}'
        | '\u{30fc}'
        | '\u{ff08}'
        | '\u{ff09}'
        | '\u{ff0d}'
        | '\u{ff1a}'..='\u{ff1e}'
        | '\u{ff3b}'
        | '\u{ff3d}'
        | '\u{ff3f}'
        | '\u{ff5b}'..='\u{ff60}'
        | '\u{ffe3}' => Stands::IfDrawn,
        '\u{a9}'
        | '\u{ae}'
        | '\u{1100}'..='\u{11ff}'
        | '\u{203b}'
        | '\u{203c}'
        | '\u{2042}'
        | '\u{2047}'..='\u{2049}'
        | '\u{2100}'..='\u{218f}'
        | '\u{2460}'..='\u{24ff}'
        | '\u{25a0}'..='\u{27bf}'
        | '\u{2e80}'..='\u{a4cf}'
        | '\u{a960}'..='\u{a97f}'
        | '\u{ac00}'..='\u{d7ff}'
        | '\u{f900}'..='\u{faff}'
        | '\u{fe10}'..='\u{fe1f}'
        | '\u{fe30}'..='\u{fe6f}'
        | '\u{ff01}'..='\u{ff60}'
        | '\u{ffe0}'..='\u{ffe6}'
        | '\u{1f000}'..='\u{1faff}'
        | '\u{20000}'..='\u{3ffff}' => Stands::Always,
        _ => Stands::Never,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn turns_places() {
        let turn = Turn { right: Some(100.0) };
        let rect = |left, top, right, bottom| Rect {
            left,
            top,
            right,
            bottom,
        };
        // The first line, at the right.
        let line = turn.turned(rect(80.0, 10.0, 95.0, 60.0));
        assert_eq!(line, rect(10.0, 5.0, 60.0, 20.0));
        assert_eq!(turn.back(line), rect(80.0, 10.0, 95.0, 60.0));
        assert_eq!(
            turn.sides(rect(1.0, 2.0, 3.0, 4.0)),
            rect(2.0, 3.0, 4.0, 1.0)
        );
        assert_eq!(Turn::default().turned(line), line);
    }

    #[test]
    fn knows_which_letters_stand() {
        assert!("漢かカ、。".chars().all(|c| stands(c) == Stands::Always));
        assert!("「ー（…—".chars().all(|c| stands(c) == Stands::IfDrawn));
        assert!("aé1Я".chars().all(|c| stands(c) == Stands::Never));
    }
}
