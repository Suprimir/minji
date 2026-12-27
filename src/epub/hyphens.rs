// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! Words cut at the end of a line. Blitz can cut a word at a soft hyphen, but it does not
//! show it nor adds them where the book asks for `hyphens: auto`. Both are done here.

use std::collections::HashMap;

use anyrender::{AntiAliasing, Glyph, GlyphPixelSnap, PaintScene};
use blitz_dom::{
    BaseDocument, CopyStyleGetters, Node, NodeData, NodeId, local_name,
    node::TextLayout,
    util::{Color, ToColorColor},
};
use hypher::Lang;
use kurbo::Affine;
use parley::layout::PositionedLayoutItem;
use peniko::{Fill, FontData};
use skrifa::{FontRef, MetadataProvider};

use super::{css, limits::Budget};

const SOFT: char = '\u{ad}';
const MAX_RULES: usize = 2000;
/// Letters. As in Chromium, shorter words stay whole.
const SHORTEST: usize = 5;
/// Nobody reads these, or they show the text as it is.
const NOT_TEXT: [&str; 8] = [
    "style", "script", "svg", "math", "pre", "code", "textarea", "title",
];
/// These stay whole unless the book says otherwise.
const TITLES: [&str; 6] = ["h1", "h2", "h3", "h4", "h5", "h6"];

/// The soft hyphens added to a text.
#[derive(Clone, Debug, Default, PartialEq)]
pub(super) struct Added {
    /// Where each one goes in the text of the book, and what follows it in the new one.
    places: Vec<(usize, usize)>,
}

impl Added {
    pub fn is_empty(&self) -> bool {
        self.places.is_empty()
    }

    /// From a place in the text of the book to the same one in the new text.
    pub fn to_new(&self, at: usize) -> usize {
        let before = self.places.partition_point(|place| place.0 <= at);
        at + before * SOFT.len_utf8()
    }

    pub fn to_old(&self, at: usize) -> usize {
        let before = self.places.partition_point(|place| place.1 <= at);
        let next = self.places.get(before).map_or(usize::MAX, |place| place.0);
        (at - before * SOFT.len_utf8()).min(next)
    }

    /// The text of the book.
    pub fn remove(&self, new: &str) -> String {
        let mut old = String::with_capacity(new.len());
        let mut start = 0;
        for &(_, after) in &self.places {
            old.push_str(&new[start..after - SOFT.len_utf8()]);
            start = after;
        }
        old + &new[start..]
    }
}

/// Where the book wants words to be cut.
#[derive(Default)]
pub(super) struct Wishes {
    /// What some elements ask for, also for what is inside of them.
    wanted: HashMap<NodeId, bool>,
    /// That of the book, which its chapters can change.
    language: Option<Lang>,
}

impl Wishes {
    pub fn read(document: &BaseDocument, styles: &[String], language: Option<&str>) -> Self {
        Self {
            wanted: find_wanted(document, styles),
            language: language.and_then(find_language),
        }
    }
}

/// Adds soft hyphens where the book asks for them. If the reader does, as `is_default`
/// says, also in the rest of the text except the titles.
pub(super) fn add(
    document: &mut BaseDocument,
    wishes: &Wishes,
    is_default: bool,
) -> HashMap<NodeId, Added> {
    let Wishes { wanted, language } = wishes;
    let mut added = HashMap::new();
    if !is_default && !wanted.values().any(|is_wanted| *is_wanted) {
        return added;
    }
    let mut new_texts = Vec::new();
    let mut waiting = Vec::new();
    let root = document.try_root_element().map(|root| root.id);
    waiting.extend(root.map(|root| (root, is_default, *language)));
    while let Some((id, is_wanted, language)) = waiting.pop() {
        let Some(node) = document.get_node(id) else {
            continue;
        };
        match &node.data {
            NodeData::Text(text) => {
                if let Some(language) = language.filter(|_| is_wanted) {
                    let (new, places) = hyphenate(&text.content, language);
                    if !places.is_empty() {
                        new_texts.push((id, new));
                        added.insert(id, places);
                    }
                }
            }
            NodeData::Element(element) if !NOT_TEXT.contains(&&*element.name.local) => {
                let is_title = TITLES.contains(&&*element.name.local);
                // The reader decides over a book that does not want them.
                let own = wanted.get(&id).copied();
                let own = own.filter(|is_wanted| *is_wanted || !is_default);
                let is_wanted = own.unwrap_or(is_wanted && !is_title);
                let own = element.attr(local_name!("lang")).or_else(|| {
                    let mut all = element.attrs().iter();
                    let own = all.find(|attribute| &*attribute.name.local == "xml:lang")?;
                    Some(&own.value)
                });
                let language = own.map_or(language, find_language);
                let children = node.children.iter();
                waiting.extend(children.map(|&child| (child, is_wanted, language)));
            }
            _ => {}
        }
    }
    let mut mutator = document.mutate();
    for (id, text) in new_texts {
        mutator.set_node_text(id, &text);
    }
    added
}

/// The elements that say whether their words can be cut.
fn find_wanted(document: &BaseDocument, styles: &[String]) -> HashMap<NodeId, bool> {
    let mut wanted = HashMap::new();
    let budget = Budget::new(document);
    let mut count = 0;
    for style in styles.iter().filter(|style| style.contains("hyphen")) {
        css::rules(style, &mut |selectors, declarations| {
            let Some(is_wanted) = read(declarations) else {
                return;
            };
            if count == MAX_RULES || !budget.allows(selectors) {
                return;
            }
            count += 1;
            let elements = document.query_selector_all(selectors).unwrap_or_default();
            wanted.extend(elements.into_iter().map(|element| (element, is_wanted)));
        });
    }
    let own = document.query_selector_all("[style*=hyphens]");
    for element in own.unwrap_or_default() {
        let style = document.get_node(element);
        let style = style.and_then(|node| node.attr(local_name!("style")));
        if let Some(is_wanted) = style.and_then(read) {
            wanted.insert(element, is_wanted);
        }
    }
    wanted
}

/// Whether some declarations ask for cutting words, if they say something about it.
fn read(declarations: &str) -> Option<bool> {
    let names = ["", "-webkit-", "-epub-", "-moz-", "-ms-"].map(|start| format!("{start}hyphens"));
    css::declarations(declarations)
        .filter(|(name, _)| names.contains(name) || name == "adobe-hyphenate")
        .filter_map(|(_, value)| {
            let value = value.split('!').next().unwrap_or_default().trim();
            match &*value.to_ascii_lowercase() {
                "auto" => Some(true),
                "none" | "manual" => Some(false),
                _ => None,
            }
        })
        .last()
}

/// From a name such as `en-US`. Nothing if its words are cut without a sign, or if there
/// are no patterns for it.
fn find_language(name: &str) -> Option<Lang> {
    let code = name.trim().split(['-', '_']).next()?.to_ascii_lowercase();
    // Norwegian has two written forms.
    let code = if ["nb", "nn"].contains(&&*code) {
        "no"
    } else {
        &code
    };
    let language = Lang::from_iso(code.as_bytes().try_into().ok()?)?;
    language.hyphenation_character().map(|_| language)
}

fn hyphenate(text: &str, language: Lang) -> (String, Added) {
    let mut new = String::with_capacity(text.len() * 5 / 4);
    let mut added = Added::default();
    let is_letter =
        |c: char| c.is_alphabetic() || unicode_normalization::char::is_combining_mark(c);
    let mut start = 0;
    while start < text.len() {
        let rest = &text[start..];
        let end = rest.find(|c| !is_letter(c)).unwrap_or(rest.len());
        let word = &rest[..end];
        // The book already says where to cut some words.
        let is_cut = text[..start].ends_with(SOFT) || rest[end..].starts_with(SOFT);
        if !is_cut && word.chars().count() >= SHORTEST {
            let mut at = start;
            for part in hypher::hyphenate(word, language) {
                if at > start {
                    new.push(SOFT);
                    added.places.push((at, new.len()));
                }
                new.push_str(part);
                at += part.len();
            }
        } else {
            new.push_str(word);
        }
        start += end;
        let other = text[start..].chars().next();
        new.extend(other);
        start += other.map_or(0, char::len_utf8);
    }
    (new, added)
}

/// A hyphen at the end of a line.
pub(super) struct Hyphen {
    font: FontData,
    size: f32,
    variation: Vec<i16>,
    skew: Option<f32>,
    color: Color,
    glyph: u32,
    /// In pixels, from the start of the strip.
    left: f32,
    baseline: f32,
}

impl Hyphen {
    /// Those of the lines of an element. `left` and `top` are where they start, in CSS
    /// pixels.
    pub fn find(
        document: &BaseDocument,
        text: &TextLayout,
        (left, top): (f32, f32),
        found: &mut Vec<Self>,
    ) {
        if !text.text.contains(SOFT) {
            return;
        }
        let scale = document.viewport().scale();
        let lines = text.layout.lines();
        // After the last one the word is over.
        for line in lines.take(text.layout.len().saturating_sub(1)) {
            let content = text.text.get(line.text_range()).unwrap_or_default();
            if !content.ends_with(SOFT) {
                continue;
            }
            let glyphs = line.items().filter_map(|item| match item {
                PositionedLayoutItem::GlyphRun(glyphs) => Some(glyphs),
                PositionedLayoutItem::InlineBox(_) => None,
            });
            let Some(glyphs) = glyphs.last().filter(|glyphs| !glyphs.run().is_rtl()) else {
                continue;
            };
            let run = glyphs.run();
            let font = run.font();
            let letters = FontRef::from_index(font.data.as_ref(), font.index).ok();
            let glyph = letters.and_then(|font| {
                let letters = font.charmap();
                letters.map('\u{2010}').or_else(|| letters.map('-'))
            });
            let node = document.get_node(glyphs.style().brush.id);
            let style = node.and_then(Node::primary_styles);
            let (Some(glyph), Some(style)) = (glyph, style) else {
                continue;
            };
            found.push(Self {
                font: font.clone(),
                size: run.font_size(),
                variation: run
                    .normalized_coords()
                    .iter()
                    .map(|at| at.to_bits())
                    .collect(),
                skew: run.synthesis().skew(),
                color: style.clone_color().as_color_color(),
                glyph: glyph.to_u32(),
                left: left * scale + glyphs.offset() + glyphs.advance(),
                baseline: top * scale + glyphs.baseline(),
            });
        }
    }

    /// Draws it in the strip from `top`, in pixels.
    pub fn draw(&self, scene: &mut impl PaintScene, top: f32) {
        let place = Affine::translate((f64::from(self.left), f64::from(self.baseline - top)));
        let skew = |angle: f32| Affine::skew(-f64::from(angle.to_radians().tan()), 0.0);
        let glyph = Glyph {
            id: self.glyph,
            x: 0.0,
            y: 0.0,
        };
        scene.draw_glyphs(
            &self.font,
            self.size,
            GlyphPixelSnap::Hinted,
            &self.variation,
            kurbo::Vec2::ZERO,
            Fill::NonZero,
            self.color,
            1.0,
            place,
            self.skew.map(skew),
            std::iter::once(glyph),
            AntiAliasing::Enabled,
        );
    }

    /// Whether it can be seen in the strip between two places, in pixels.
    pub fn is_between(&self, top: f32, bottom: f32) -> bool {
        self.baseline + self.size > top && self.baseline - self.size < bottom
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cuts_words() {
        let cut = |text, language| {
            let (new, added) = hyphenate(text, find_language(language).unwrap());
            assert_eq!(added.remove(&new), text);
            for (at, c) in text.char_indices() {
                let there = added.to_new(at);
                assert!(new[there..].starts_with(c));
                assert_eq!(added.to_old(there), at);
            }
            new.replace(SOFT, "-")
        };
        assert_eq!(
            cut("An extensive, wonderful day.", "en-US"),
            "An ex-ten-sive, won-der-ful day."
        );
        assert_eq!(cut("¿Señor murciélago?", "es"), "¿Se-ñor mur-cié-la-go?");
        assert_eq!(cut("", "es"), "");
        // This one is already cut.
        assert_eq!(cut("won\u{ad}derful", "en"), "won-derful");
        assert!(find_language("ja").is_none());
        assert!(find_language("english").is_none());
    }

    #[test]
    fn reads_who_wants_it() {
        assert_eq!(
            read("color:red; -webkit-hyphens : AUTO !important"),
            Some(true)
        );
        assert_eq!(read("hyphens:auto; hyphens:none"), Some(false));
        assert_eq!(read("color:auto; hyphens:0"), None);
    }
}
