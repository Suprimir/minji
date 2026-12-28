// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! Cuts a chapter in pages. Blitz places it as one long strip, and here the strip is
//! cut where no line nor picture is broken.

use std::collections::HashMap;

use blitz_dom::{BaseDocument, NodeId};

use super::{css, dom, limits::Budget, math, vertical::Turn};
use crate::Rect;

const MAX_RULES: usize = 2000;
/// What would go after the last one is not shown.
const MAX_PAGES: usize = 100_000;
/// Differences smaller than this, in CSS pixels, come from rounding.
const SMALL: f32 = 1.0;

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(super) enum Break {
    #[default]
    Auto,
    /// Always a new page.
    Page,
    /// The same page, if possible.
    Avoid,
}

/// What an element asks for about the pages.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(super) struct Breaks {
    pub before: Break,
    pub after: Break,
    /// Its content should stay together.
    whole: bool,
}

impl Breaks {
    fn read(&mut self, declarations: &str) {
        for (name, value) in css::declarations(declarations) {
            let name = name.strip_prefix("-webkit-column-").unwrap_or(&name);
            let name = name.strip_prefix("page-").unwrap_or(name);
            let value = value.split('!').next().unwrap_or_default().trim();
            let value = match value.to_ascii_lowercase().as_str() {
                "always" | "all" | "page" | "column" | "left" | "right" | "recto" | "verso" => {
                    Break::Page
                }
                "avoid" | "avoid-page" | "avoid-column" => Break::Avoid,
                _ => Break::Auto,
            };
            match name {
                "break-before" => self.before = value,
                "break-after" => self.after = value,
                "break-inside" => self.whole = value == Break::Avoid,
                _ => {}
            }
        }
    }
}

/// The breaks that the book asks for. Blitz does not know these properties.
pub(super) fn find_breaks(document: &BaseDocument, styles: &[String]) -> HashMap<NodeId, Breaks> {
    let mut breaks: HashMap<NodeId, Breaks> = HashMap::new();
    for (names, whole, after) in [
        (
            &["h1", "h2", "h3", "h4", "h5", "h6"][..],
            true,
            Break::Avoid,
        ),
        (&["figure"], true, Break::Auto),
    ] {
        for element in dom::named(document, names) {
            let before = Break::Auto;
            breaks.insert(
                element,
                Breaks {
                    before,
                    after,
                    whole,
                },
            );
        }
    }
    let budget = Budget::new(document);
    let mut count = 0;
    for style in styles {
        css::rules(style, &mut |selectors, declarations| {
            if !declarations.contains("break-") || count == MAX_RULES || !budget.allows(selectors) {
                return;
            }
            count += 1;
            for element in dom::chosen(document, selectors) {
                breaks.entry(element).or_default().read(declarations);
            }
        });
    }
    for node in dom::elements(document) {
        let style = node.attr(blitz_dom::local_name!("style"));
        if let Some(style) = style.filter(|style| style.contains("break-")) {
            breaks.entry(node.id).or_default().read(style);
        }
    }
    breaks
}

/// A line or a picture. Places are always in CSS pixels, from the start of the strip.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Item {
    top: f32,
    bottom: f32,
    /// It should be in the same page as what is before.
    follows: bool,
}

/// Items at the same height, which cannot be separated.
#[derive(Debug, PartialEq)]
struct Row {
    top: f32,
    bottom: f32,
    follows: bool,
    /// It starts a page, which shows the strip from here.
    starts: Option<f32>,
    items: Vec<Item>,
}

/// What a page shows of the strip.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct Page {
    pub top: f32,
    pub bottom: f32,
}

/// Everything that is seen, and where the book asks for something about the pages.
#[derive(Default)]
struct Content {
    items: Vec<Item>,
    /// Where a page starts, and from where it shows the strip.
    starts: Vec<(f32, f32)>,
    /// What is under each place goes with what is above.
    joined: Vec<f32>,
    /// What is between the two places stays together.
    whole: Vec<(f32, f32)>,
    /// Where boxes with a border or a space inside start and end.
    opens: Vec<f32>,
    closes: Vec<f32>,
}

/// Cuts the strip. `first` is where its content starts, and `height` how much fits in
/// a page. What goes over it by up to `spare` can still be seen. Of each of the
/// `readings` it needs its top and the middle of its letters.
pub(super) fn cut(
    document: &BaseDocument,
    breaks: &HashMap<NodeId, Breaks>,
    readings: impl Iterator<Item = (f32, f32)>,
    first: f32,
    height: f32,
    spare: f32,
) -> Vec<Page> {
    let mut content = Content::read(document, breaks);
    content.make_place(readings);
    content.cut(first, height, spare)
}

/// Where a box is in the strip. If the text is vertical, everything is turned, as
/// [`Turn`] says.
pub(super) struct Place {
    pub node: NodeId,
    pub bounds: Rect,
    /// Without its border and the space inside.
    pub inside: Rect,
    /// It has no other boxes inside.
    is_leaf: bool,
}

/// Every box of the chapter, without those that are not seen.
pub(super) fn places(document: &BaseDocument) -> Vec<Place> {
    let turn = Turn::of(document);
    let mut places = Vec::new();
    let mut waiting: Vec<(NodeId, f32, f32)> = Vec::new();
    waiting.extend(document.try_root_element().map(|root| (root.id, 0.0, 0.0)));
    while let Some((id, left, top)) = waiting.pop() {
        let Some(node) = document.get_node(id) else {
            continue;
        };
        let location = node.final_layout().location;
        let (left, top) = (left + location.x, top + location.y);
        let before = waiting.len();
        // Those out of the flow are among those of the element that places them.
        let is_in_flow = |child: &&NodeId| {
            let child = document.get_node(**child);
            !child.is_some_and(|child| child.is_out_of_flow())
        };
        waiting.extend(
            node.layout_children
                .borrow()
                .iter()
                .flatten()
                .filter(is_in_flow)
                .chain(node.hoisted_children.borrow().iter())
                .map(|child| (*child, left, top)),
        );
        let layout = node.final_layout();
        let bounds = turn.turned(Rect {
            left,
            top,
            right: left + layout.size.width,
            bottom: top + layout.size.height,
        });
        let (border, padding) = (&layout.border, &layout.padding);
        let sides = turn.sides(Rect {
            left: border.left + padding.left,
            top: border.top + padding.top,
            right: border.right + padding.right,
            bottom: border.bottom + padding.bottom,
        });
        places.push(Place {
            node: id,
            bounds,
            inside: Rect {
                left: bounds.left + sides.left,
                top: bounds.top + sides.top,
                right: bounds.right - sides.right,
                bottom: bounds.bottom - sides.bottom,
            },
            is_leaf: waiting.len() == before,
        });
    }
    places
}

impl Content {
    fn read(document: &BaseDocument, breaks: &HashMap<NodeId, Breaks>) -> Self {
        let mut content = Self::default();
        let scale = document.viewport().scale();
        let turn = Turn::of(document);
        for place in places(document) {
            let Some(node) = document.get_node(place.node) else {
                continue;
            };
            let Some(element) = node.element_data() else {
                continue;
            };
            let (top, bottom) = (place.bounds.top, place.bounds.bottom);
            // The space of the body is ours, and each page has it already.
            let is_body = &*element.name.local == "body";
            if !is_body && place.inside.top > top {
                content.opens.push(top);
            }
            if !is_body && place.inside.bottom < bottom || &*element.name.local == "table" {
                content.closes.push(bottom);
            }
            // The readings go with their letters, and formulas are in one piece.
            if &*element.name.local == "rt" || math::is_letters(node) {
                continue;
            }
            if let Some(text) = &element.inline_layout_data {
                let start = place.inside.top + text.block_offset;
                let count = text.layout.len();
                let is_empty = text.text.trim().is_empty() && text.layout.inline_boxes().len() == 0;
                for (number, line) in text.layout.lines().enumerate() {
                    if is_empty {
                        break;
                    }
                    let line = line.metrics();
                    content.items.push(Item {
                        top: start + line.block_min_coord / scale,
                        bottom: start + line.block_max_coord / scale,
                        // Neither the first line nor the last one are left alone.
                        follows: number > 0 && (number == 1 || number + 1 == count),
                    });
                }
            } else if place.is_leaf && bottom > top {
                content.items.push(Item {
                    top,
                    bottom,
                    follows: false,
                });
            }
            if let Some(breaks) = breaks
                .get(&place.node)
                // The titles of tables are placed apart.
                .filter(|_| node.is_or_contains_block() || &*element.name.local == "caption")
            {
                let margin = &node.final_layout().margin;
                let margin = turn.sides(Rect {
                    left: margin.left,
                    top: margin.top,
                    right: margin.right,
                    bottom: margin.bottom,
                });
                match breaks.before {
                    Break::Page => content.starts.push((top, top - margin.top.max(0.0))),
                    Break::Avoid => content.joined.push(top),
                    Break::Auto => {}
                }
                match breaks.after {
                    Break::Page => content.starts.push((bottom, f32::INFINITY)),
                    Break::Avoid => content.joined.push(bottom),
                    Break::Auto => {}
                }
                if breaks.whole {
                    content.whole.push((top, bottom));
                }
            }
        }
        content
    }

    /// The readings can go a little over the line of their letters. That space is of their
    /// line, and not of the one before.
    fn make_place(&mut self, readings: impl Iterator<Item = (f32, f32)>) {
        self.items.sort_by(|a, b| a.top.total_cmp(&b.top));
        for (top, middle) in readings {
            let after = self.items.partition_point(|item| item.top <= middle);
            let Some(at) = after.checked_sub(1) else {
                continue;
            };
            let line = self.items[at];
            // More than that is not a usual line.
            if top >= line.top || line.top - top > line.bottom - line.top {
                continue;
            }
            // The order is kept: it does not go over the start of others.
            let start = at.checked_sub(1).map_or(top, |last| {
                let last = &mut self.items[last];
                if last.bottom <= line.top + SMALL {
                    let start = top.max(f32::midpoint(last.top, last.bottom));
                    last.bottom = last.bottom.min(start);
                    start
                } else {
                    top.max(last.top)
                }
            });
            self.items[at].top = start;
        }
    }

    fn cut(mut self, first: f32, height: f32, spare: f32) -> Vec<Page> {
        let mut opens = std::mem::take(&mut self.opens);
        let mut closes = std::mem::take(&mut self.closes);
        opens.sort_by(f32::total_cmp);
        closes.sort_by(f32::total_cmp);
        let rows = self.rows(height);
        let first = rows.first().map_or(first, |row| first.min(row.top));
        let mut pages = pages(&rows, first, height, spare);
        // The borders of the boxes are between the rows, and go with their content.
        for page in &mut pages {
            let below = rows.partition_point(|row| row.top < page.bottom - SMALL);
            let end = rows.get(below).map_or(f32::INFINITY, |row| row.top);
            let end = end.min(page.top + height + spare);
            let close = closes.partition_point(|&place| place <= end + SMALL);
            if let Some(&place) = close.checked_sub(1).and_then(|at| closes.get(at))
                && place > page.bottom - SMALL
            {
                // The lines of a table are drawn half outside of it.
                page.bottom = (place + 2.0).min(end).max(page.bottom);
            }
            let above = rows.partition_point(|row| row.top < page.top - SMALL);
            let last = above.checked_sub(1).map_or(first, |row| rows[row].bottom);
            let start = last.max(page.top - spare).max(first);
            let open = opens.partition_point(|&place| place < start - SMALL);
            if let Some(&place) = opens.get(open) {
                page.top = page.top.min(place);
            }
        }
        pages
    }

    fn rows(mut self, height: f32) -> Vec<Row> {
        self.items
            .retain(|item| item.top.is_finite() && item.bottom.is_finite() && item.bottom > 0.0);
        self.items.sort_by(|a, b| a.top.total_cmp(&b.top));
        let mut rows: Vec<Row> = Vec::new();
        for item in self.items {
            match rows.last_mut() {
                Some(row) if item.top < row.bottom - SMALL => {
                    row.bottom = row.bottom.max(item.bottom);
                    row.follows |= item.follows && item.top - row.top < SMALL;
                    row.items.push(item);
                }
                _ => rows.push(Row {
                    top: item.top,
                    bottom: item.bottom,
                    follows: item.follows,
                    starts: None,
                    items: vec![item],
                }),
            }
        }
        let from = |rows: &[Row], place: f32| rows.partition_point(|row| row.top < place - SMALL);
        for place in self.joined {
            let at = from(&rows, place);
            if let Some(row) = rows.get_mut(at) {
                row.follows = true;
            }
        }
        for (top, bottom) in self.whole {
            // What does not fit in a page is separated as usual.
            if bottom - top <= height {
                let end = from(&rows, bottom);
                let start = from(&rows, top + 2.0 * SMALL).min(end);
                for row in &mut rows[start..end] {
                    row.follows = true;
                }
            }
        }
        for (place, start) in self.starts {
            let at = from(&rows, place);
            if at > 0 && at < rows.len() {
                let start = start.max(rows[at - 1].bottom).min(rows[at].top);
                let other = rows[at].starts.unwrap_or(start);
                rows[at].starts = Some(start.min(other));
            }
        }
        rows
    }
}

fn pages(rows: &[Row], first: f32, height: f32, spare: f32) -> Vec<Page> {
    let mut pages = Vec::new();
    let mut at = 0;
    let mut top = first;
    while at < rows.len() && pages.len() < MAX_PAGES {
        // A space that leaves no place for what follows is not shown.
        if rows[at].bottom > top + height {
            top = rows[at].top;
        }
        let limit = top + height;
        if rows[at].bottom > limit + spare {
            top = split(&rows[at], top, height, &mut pages);
        }
        at += 1;
        continue_page(rows, &mut at, &mut top, height, &mut pages);
    }
    if pages.is_empty() {
        pages.push(Page {
            top: first,
            bottom: first + height,
        });
    }
    pages
}

/// Ends the page that starts at `top` and already has what is before the row `at`.
/// Leaves both in the start of the next page.
fn continue_page(rows: &[Row], at: &mut usize, top: &mut f32, height: f32, pages: &mut Vec<Page>) {
    let first = *at;
    let end = (first..rows.len())
        .find(|&row| rows[row].starts.is_some() || rows[row].bottom > *top + height)
        .unwrap_or(rows.len());
    let mut next = end;
    if rows.get(end).is_some_and(|row| row.starts.is_none()) {
        while next >= first && rows[next].follows {
            next -= 1;
        }
        // Everything asks to be together, so any place is as good.
        if next < first {
            next = end;
        }
    }
    pages.push(Page {
        top: *top,
        bottom: rows[next - 1].bottom,
    });
    *at = next;
    if let Some(row) = rows.get(next) {
        *top = row.starts.unwrap_or(row.top);
    }
}

/// Cuts a row higher than a page, as with columns whose lines are not at the same
/// height. Gives where the last page starts, which can have more under the row.
fn split(row: &Row, mut top: f32, height: f32, pages: &mut Vec<Page>) -> f32 {
    while row.bottom > top + height && pages.len() < MAX_PAGES {
        let limit = top + height;
        let from = row
            .items
            .partition_point(|item| item.top <= top + height / 2.0);
        let to = row.items.partition_point(|item| item.top <= limit);
        // The place that breaks fewer items.
        let broken = |place: f32| {
            let before = &row.items[..to];
            let is_broken = |item: &&Item| item.top < place && item.bottom > place + SMALL;
            before.iter().filter(is_broken).count()
        };
        let next = row.items[from..to]
            .iter()
            .rev()
            .map(|item| item.top)
            .min_by_key(|&place| broken(place))
            .unwrap_or(limit);
        pages.push(Page { top, bottom: next });
        top = next;
    }
    top
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Lines of 10, each with its place and whether it follows the one before.
    fn lines(places: &[(f32, bool)]) -> Content {
        let item = |&(top, follows)| Item {
            top,
            bottom: top + 10.0,
            follows,
        };
        Content {
            items: places.iter().map(item).collect(),
            ..Content::default()
        }
    }

    fn cut(content: Content) -> Vec<(f32, f32)> {
        content
            .cut(0.0, 30.0, 5.0)
            .iter()
            .map(|page| (page.top, page.bottom))
            .collect()
    }

    #[test]
    fn cuts_between_lines() {
        let five = [0.0, 10.0, 20.0, 30.0, 40.0].map(|top| (top, false));
        assert_eq!(cut(lines(&five)), [(0.0, 30.0), (30.0, 50.0)]);
        // The space between pages is left out.
        let apart = [(5.0, false), (22.0, false), (90.0, false)];
        assert_eq!(
            cut(lines(&apart)),
            [(0.0, 15.0), (22.0, 32.0), (90.0, 100.0)]
        );
        assert_eq!(cut(lines(&[])), [(0.0, 30.0)]);
    }

    #[test]
    fn keeps_together_what_it_can() {
        let mut five = [0.0, 10.0, 20.0, 30.0, 40.0].map(|top| (top, false));
        five[3].1 = true;
        assert_eq!(cut(lines(&five)), [(0.0, 20.0), (20.0, 50.0)]);
        let all = five.map(|(top, _)| (top, true));
        assert_eq!(cut(lines(&all)), [(0.0, 30.0), (30.0, 50.0)]);
        let mut content = lines(&five);
        content.whole.push((10.0, 40.0));
        assert_eq!(cut(content), [(0.0, 10.0), (10.0, 40.0), (40.0, 50.0)]);
    }

    #[test]
    fn starts_pages_where_the_book_asks() {
        let mut content = lines(&[(0.0, false), (15.0, true), (40.0, false)]);
        content.starts = vec![
            (0.0, 0.0),
            (15.0, 12.0),
            (25.0, f32::INFINITY),
            (90.0, 90.0),
        ];
        assert_eq!(cut(content), [(0.0, 10.0), (12.0, 25.0), (40.0, 50.0)]);
    }

    #[test]
    fn shows_the_borders_with_their_content() {
        let mut content = lines(&[(0.0, false), (15.0, false), (40.0, false), (52.0, false)]);
        content.opens = vec![12.0, 37.0];
        content.closes = vec![28.0, 64.0, 90.0];
        assert_eq!(cut(content), [(0.0, 30.0), (37.0, 66.0)]);
    }

    #[test]
    fn cuts_what_is_higher_than_a_page() {
        // Two columns whose lines are not at the same height.
        let mut columns: Vec<_> = (0..8).map(|line| (line as f32 * 10.0, false)).collect();
        columns.extend((0..7).map(|line| (line as f32 * 10.0 + 5.0, false)));
        let pages = cut(lines(&columns));
        assert_eq!(pages.first().unwrap().0, 0.0);
        assert_eq!(pages.last().unwrap().1, 80.0);
        assert!(pages.windows(2).all(|two| two[0].1 == two[1].0));
        assert!(pages.iter().all(|(top, bottom)| bottom - top <= 30.0));

        let mut content = lines(&[(100.0, false)]);
        content.items.push(Item {
            top: 0.0,
            bottom: 70.0,
            follows: false,
        });
        let expected = [(0.0, 30.0), (30.0, 60.0), (60.0, 70.0), (100.0, 110.0)];
        assert_eq!(cut(content), expected);
    }

    #[test]
    fn reads_what_the_book_asks() {
        let mut breaks = Breaks::default();
        breaks.read("color:red; PAGE-break-before : Always !important; break-inside:avoid");
        breaks.read("-webkit-column-break-after:avoid");
        let expected = Breaks {
            before: Break::Page,
            after: Break::Avoid,
            whole: true,
        };
        assert_eq!(breaks, expected);
    }
}
