// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! Letters that fonts do not have: small capitals, which are then made from the large
//! ones, and tabs, which are drawn as a box.

use std::{
    collections::{HashMap, HashSet},
    sync::atomic::{AtomicBool, Ordering},
};

use blitz_dom::{
    Attribute, BaseDocument, CopyStyleGetters, Node, NodeData, NodeId, QualName, local_name, ns,
};
use parley::layout::PositionedLayoutItem;
use skrifa::{
    FontRef, MetadataProvider,
    instance::{LocationRef, Size},
    raw::TableProvider,
};
use style::computed_values::{
    font_variant_caps::T as Caps, text_transform::T as Transform, white_space_collapse::T as Spaces,
};

use super::dom;

/// As in browsers, small capitals have 0.7 times the size of the letter.
pub(super) const CSS: &str = "minji-small{font-size:0.7em!important;\
    font-variant-caps:normal!important;text-transform:uppercase!important}\
    minji-small[minji-real]{font-size:1em!important;font-variant-caps:inherit!important;\
    text-transform:inherit!important}\
    minji-tab{color:transparent!important}";
const SMALL: &str = "minji-small";
const REAL: &str = "minji-real";
/// Those of a chapter. The rest stay as they are.
const MAX_PIECES: usize = 20_000;
/// Those of a text. Blitz needs too much time for more in a paragraph.
const MAX_TOGETHER: usize = 2000;
/// Letters between the stops of a tab.
const TAB: f32 = 8.0;

/// Whether the last font seen had small capitals. The next one is usually the same, and a
/// chapter has to be placed again only if it is not.
static HAD_SMALL: AtomicBool = AtomicBool::new(false);

/// Has to be called before reading a chapter, to know every kind of capitals.
pub(super) fn enable() {
    style_config::set_pref!("layout.css.font-variant-caps.all-values.enabled", true);
}

/// The pieces that the texts are cut in.
#[derive(Default)]
pub(super) struct Letters {
    small: HashSet<NodeId>,
    /// The tabs, and the space added to each one, as times the size of the letter.
    tabs: HashMap<NodeId, f32>,
}

/// A part of a text that goes inside of an element.
struct Piece {
    start: usize,
    end: usize,
    is_tab: bool,
}

impl Letters {
    /// Separates the letters. The styles have to be known. Says if something has changed.
    pub fn prepare(document: &mut BaseDocument) -> (Self, bool) {
        let mut letters = Self::default();
        let mut found = Vec::new();
        let mut count = 0;
        let mut waiting = Vec::new();
        waiting.extend(document.try_root_element().map(|root| root.id));
        while let Some(id) = waiting.pop() {
            let Some(node) = document.get_node(id) else {
                continue;
            };
            if let NodeData::Text(text) = &node.data {
                let parent = node.parent.and_then(|parent| document.get_node(parent));
                let Some(style) = parent.and_then(Node::primary_styles) else {
                    continue;
                };
                let text = &text.content;
                let mut pieces = Vec::new();
                if style.clone_white_space_collapse() == Spaces::Preserve {
                    pieces.extend(text.match_indices('\t').map(|(at, _)| Piece {
                        start: at,
                        end: at + 1,
                        is_tab: true,
                    }));
                }
                let caps = style.get_font().font_variant_caps;
                let transform = style.clone_text_transform();
                if caps != Caps::Normal && !transform.contains(Transform::UPPERCASE) {
                    let is_all = matches!(caps, Caps::AllSmallCaps | Caps::AllPetiteCaps)
                        || transform.contains(Transform::LOWERCASE);
                    let is_title = transform.contains(Transform::CAPITALIZE);
                    if matches!(
                        caps,
                        Caps::SmallCaps
                            | Caps::PetiteCaps
                            | Caps::AllSmallCaps
                            | Caps::AllPetiteCaps
                    ) {
                        small(text, is_all, is_title, &mut pieces);
                    }
                }
                count += pieces.len();
                if !pieces.is_empty() && pieces.len() <= MAX_TOGETHER && count <= MAX_PIECES {
                    pieces.sort_by_key(|piece| piece.start);
                    found.push((id, text.clone(), pieces));
                }
                continue;
            }
            let Some(element) = node.element_data() else {
                continue;
            };
            if ["svg", "math", "script", "style", "title", "textarea"]
                .contains(&&*element.name.local)
            {
                continue;
            }
            waiting.extend(node.children.iter().rev());
        }
        let has_changed = !found.is_empty();
        for (node, text, pieces) in found {
            letters.separate(document, node, &text, &pieces);
        }
        (letters, has_changed)
    }

    fn separate(
        &mut self,
        document: &mut BaseDocument,
        node: NodeId,
        text: &str,
        pieces: &[Piece],
    ) {
        let mut mutator = document.mutate();
        let mut nodes = Vec::new();
        let mut at = 0;
        for piece in pieces {
            if piece.start > at {
                nodes.push(mutator.create_text_node(&text[at..piece.start]));
            }
            let name = if piece.is_tab { "minji-tab" } else { SMALL };
            let name = QualName::new(None, ns!(html), name.into());
            let element = mutator.create_element(name, Vec::<Attribute>::new());
            let inside = mutator.create_text_node(&text[piece.start..piece.end]);
            mutator.append_children(element, &[inside]);
            if piece.is_tab {
                self.tabs.insert(element, 0.0);
            } else {
                if HAD_SMALL.load(Ordering::Relaxed) {
                    let name = QualName::new(None, ns!(), REAL.into());
                    mutator.set_attribute(element, name, "");
                }
                self.small.insert(element);
            }
            nodes.push(element);
            at = piece.end;
        }
        mutator.insert_nodes_before(node, &nodes);
        mutator.set_node_text(node, &text[at..]);
    }

    /// Uses the small capitals of the fonts that have them, and makes each tab as wide as
    /// it has to be. Says if the chapter has to be placed again.
    pub fn fit(&mut self, document: &mut BaseDocument) -> bool {
        if self.small.is_empty() && self.tabs.is_empty() {
            return false;
        }
        let mut fonts = HashMap::new();
        let mut seen = HashSet::new();
        let mut marks = Vec::new();
        let mut spaces = Vec::new();
        for node in dom::elements(document) {
            let text = node.element_data();
            let Some(text) = text.and_then(|element| element.inline_layout_data.as_ref()) else {
                continue;
            };
            for line in text.layout.lines() {
                // What the tabs before move the others.
                let mut moved = 0.0;
                for item in line.items() {
                    let PositionedLayoutItem::GlyphRun(glyphs) = item else {
                        continue;
                    };
                    let id = glyphs.style().brush.id;
                    let known = self.tabs.get(&id).copied();
                    let is_small = known.is_none() && self.small.contains(&id);
                    if !is_small && known.is_none() || !seen.insert(id) {
                        continue;
                    }
                    let run = glyphs.run();
                    let font = run.font();
                    let font = *fonts
                        .entry((font.data.id(), font.index))
                        .or_insert_with(|| Font::read(font.data.as_ref(), font.index));
                    if let Some(known) = known {
                        let size = run.font_size();
                        let start = glyphs.offset() + moved;
                        let stop = TAB * font.space * size;
                        // One that would be too small goes to the next stop.
                        let next = ((start + stop / 16.0) / stop).floor() + 1.0;
                        let own = glyphs.advance() - known * size;
                        let space = (next * stop - start - own) / size;
                        moved += (space - known) * size;
                        if (space - known).abs() > 0.001 && space.is_finite() {
                            spaces.push((id, space));
                        }
                        continue;
                    }
                    let node = document.get_node(id);
                    let is_marked = node.is_some_and(|node| node.attr(REAL.into()).is_some());
                    HAD_SMALL.store(font.has_small, Ordering::Relaxed);
                    if font.has_small != is_marked {
                        marks.push((id, font.has_small));
                    }
                }
            }
        }
        let has_changed = !marks.is_empty() || !spaces.is_empty();
        for (element, is_real) in marks {
            let name = QualName::new(None, ns!(), REAL.into());
            if is_real {
                document.mutate().set_attribute(element, name, "");
            } else {
                document.mutate().clear_attribute(element, name);
            }
        }
        for (element, space) in spaces {
            self.tabs.insert(element, space);
            let name = QualName::new(None, ns!(), local_name!("style"));
            let style = format!("letter-spacing:{space}em!important");
            document.mutate().set_attribute(element, name, &style);
        }
        has_changed
    }
}

/// What has to be known of a font.
#[derive(Clone, Copy)]
struct Font {
    /// Whether it has small capitals.
    has_small: bool,
    /// The width of a space, as times the size.
    space: f32,
}

impl Font {
    fn read(file: &[u8], index: u32) -> Self {
        let font = FontRef::from_index(file, index).ok();
        let space = font.as_ref().and_then(|font| {
            let space = font.charmap().map(' ')?;
            let widths = font.glyph_metrics(Size::new(1.0), LocationRef::default());
            widths.advance_width(space).filter(|width| *width > 0.0)
        });
        Self {
            has_small: font.is_some_and(has_small),
            space: space.unwrap_or(0.3),
        }
    }
}

fn has_small(font: FontRef<'_>) -> bool {
    let Ok(rules) = font.gsub().and_then(|rules| rules.feature_list()) else {
        return false;
    };
    let mut all = rules.feature_records().iter();
    all.any(|rule| rule.feature_tag().to_be_bytes() == *b"smcp")
}

/// The parts that are written with smaller letters. `is_all` also takes the large ones,
/// except the first ones of each word if `is_title`.
fn small(text: &str, is_all: bool, is_title: bool, pieces: &mut Vec<Piece>) {
    let mut start = None;
    let mut last = None;
    for (at, c) in text.char_indices() {
        let is_first = last.is_none_or(|c: char| !c.is_alphanumeric() && c != '\'' && c != '’');
        let has_other = |c: char| c.is_lowercase() && !c.to_uppercase().eq([c]);
        let is_small = (has_other(c) || is_all && c.is_uppercase()) && !(is_title && is_first);
        match start {
            None if is_small => start = Some(at),
            Some(from) if !is_small => {
                pieces.push(Piece {
                    start: from,
                    end: at,
                    is_tab: false,
                });
                start = None;
            }
            _ => {}
        }
        last = Some(c);
    }
    if let Some(start) = start {
        pieces.push(Piece {
            start,
            end: text.len(),
            is_tab: false,
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_the_letters_to_make_small() {
        let find = |text: &'static str, is_all, is_title| {
            let mut pieces = Vec::new();
            small(text, is_all, is_title, &mut pieces);
            let parts = pieces.iter().map(|piece| &text[piece.start..piece.end]);
            parts.collect::<Vec<_>>()
        };
        assert_eq!(
            find("The Élan of 12 x", false, false),
            ["he", "lan", "of", "x"]
        );
        assert_eq!(find("The end", true, false), ["The", "end"]);
        assert_eq!(find("it’s two", false, true), ["t", "s", "wo"]);
        assert!(find("山 12", true, false).is_empty());
    }
}
