// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! Small readings over the letters, as in Japanese (`<ruby>`). Blitz writes them after
//! the letters, in the same line. Here they are taken out of the line, and later drawn
//! over it.

use std::collections::VecDeque;

use blitz_dom::{BaseDocument, NodeData, NodeId, QualName, local_name, ns};

/// Leaves each reading placed but not seen, and out of the way of the text.
pub(super) const CSS: &str = "rp,rtc{display:none!important}ruby,rb{display:inline!important}\
    html body ruby{line-height:1.7!important}\
    html body rt{display:block!important;position:absolute!important;visibility:hidden!important;\
    white-space:nowrap!important;letter-spacing:0!important;line-height:1!important;\
    text-indent:0!important}";
/// Those of a chapter. The rest are not shown.
const MAX_READINGS: usize = 50_000;

/// A reading, and the texts that it goes over.
pub(super) struct Reading {
    pub node: NodeId,
    pub base: Vec<NodeId>,
}

/// Longer texts with a reading can be cut in two lines.
const MAX_TOGETHER: usize = 8;

/// Finds the readings, and makes place for those longer than their letters.
pub(super) fn prepare(document: &mut BaseDocument, is_vertical: bool) -> Vec<Reading> {
    let mut readings: Vec<Reading> = Vec::new();
    for ruby in document.query_selector_all("ruby").unwrap_or_default() {
        if readings.len() > MAX_READINGS {
            break;
        }
        let mut found = Vec::new();
        let mut is_together = false;
        for (node, base) in pairs(document, ruby) {
            let letters = base.iter().filter_map(|&text| document.get_node(text));
            let letters: String = letters.map(|text| text.text_content()).collect();
            let length = letters.trim().chars().count();
            let reading = document.get_node(node);
            let reading = reading.map(|node| node.text_content()).unwrap_or_default();
            // The reading has half the size.
            let around = ((width(&reading) / 2.0 - width(&letters)) / 2.0).max(0.0);
            is_together |= around > 0.0 || (2..=MAX_TOGETHER).contains(&length);
            found.push((base.first().copied(), base.last().copied(), around));
            readings.push(Reading { node, base });
        }
        if !is_together {
            continue;
        }
        for (first, last, around) in found {
            if let Some(first) = first.filter(|_| around > 0.0) {
                add_space(document, first, around, is_vertical, false);
            }
            if let Some(last) = last.filter(|_| around > 0.0) {
                add_space(document, last, around, is_vertical, true);
            }
        }
        // A line can end here, but not inside.
        add_space(document, ruby, 0.0, is_vertical, true);
        let own = document.get_node(ruby);
        let own = own.and_then(|node| node.attr(local_name!("style")));
        let style = format!("{};white-space:nowrap!important", own.unwrap_or_default());
        document.mutate().set_attribute(ruby, style_name(), &style);
    }
    readings
}

fn style_name() -> QualName {
    QualName::new(None, ns!(), local_name!("style"))
}

/// Adds an empty box next to a text, of `size` times its size.
pub(super) fn add_space(
    document: &mut BaseDocument,
    text: NodeId,
    size: f32,
    is_vertical: bool,
    is_after: bool,
) {
    let mut mutator = document.mutate();
    let name = QualName::new(None, ns!(html), local_name!("span"));
    let space = mutator.create_element(name, Vec::new());
    let side = if is_vertical { "height" } else { "width" };
    let style = format!("display:inline-block!important;{side}:{size:.3}em!important");
    mutator.set_attribute(space, style_name(), &style);
    if is_after {
        mutator.insert_nodes_after(text, &[space]);
    } else {
        mutator.insert_nodes_before(text, &[space]);
    }
}

/// Each reading of a `<ruby>`, with the texts that it goes over.
fn pairs(document: &BaseDocument, ruby: NodeId) -> Vec<(NodeId, Vec<NodeId>)> {
    let mut pairs = Vec::new();
    // Several `<rb>` can come before their readings.
    let mut bases: VecDeque<Vec<NodeId>> = VecDeque::new();
    let mut is_new = true;
    let mut waiting = vec![ruby];
    while let Some(id) = waiting.pop() {
        let Some(node) = document.get_node(id) else {
            continue;
        };
        match &node.data {
            NodeData::Text(text) if !text.content.trim().is_empty() => {
                match bases.back_mut().filter(|_| !is_new) {
                    Some(base) => base.push(id),
                    None => bases.push_back(vec![id]),
                }
                is_new = false;
            }
            NodeData::Element(element) => match &*element.name.local {
                "rt" => {
                    pairs.extend(bases.pop_front().map(|base| (id, base)));
                    is_new = true;
                }
                "rp" | "rtc" => {}
                // One ruby inside of another is on its own.
                "ruby" if id != ruby => {}
                name => {
                    is_new |= name == "rb";
                    waiting.extend(node.children.iter().rev());
                }
            },
            _ => {}
        }
    }
    pairs
}

/// About how many times its size a text takes.
pub(super) fn width(text: &str) -> f32 {
    let wide = |c: char| if c < '\u{1100}' { 0.55 } else { 1.0 };
    text.trim().chars().map(wide).sum()
}
