// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! Finds elements of a chapter. Blitz can do it too, but to go from an element to the
//! next one it counts all their siblings, which takes seconds with some thousands.

use blitz_dom::{BaseDocument, Node, NodeId, local_name};

use super::css;

/// Every element, in the order of the chapter.
pub(super) fn elements(document: &BaseDocument) -> impl Iterator<Item = &Node> {
    let mut waiting: Vec<_> = document.try_root_element().into_iter().collect();
    std::iter::from_fn(move || {
        let node = waiting.pop()?;
        let children = node.children.iter().rev();
        let children = children.filter_map(|&child| document.get_node(child));
        waiting.extend(children.filter(|child| child.is_element()));
        Some(node)
    })
}

/// The elements with one of these names.
pub(super) fn named(document: &BaseDocument, names: &[&str]) -> Vec<NodeId> {
    elements(document)
        .filter(|node| is_named(node, names))
        .map(|node| node.id)
        .collect()
}

pub(super) fn first_named(document: &BaseDocument, name: &str) -> Option<NodeId> {
    let mut all = elements(document);
    all.find(|node| is_named(node, &[name])).map(|node| node.id)
}

fn is_named(node: &Node, names: &[&str]) -> bool {
    let element = node.element_data();
    element.is_some_and(|element| names.contains(&&*element.name.local))
}

/// The language of an element, as in `en-US`.
pub(super) fn language<'a>(document: &'a BaseDocument, node: &'a Node) -> Option<&'a str> {
    let mut next = Some(node);
    while let Some(node) = next {
        if let Some(language) = node.attr(local_name!("lang")) {
            return Some(language);
        }
        next = node.parent.and_then(|parent| document.get_node(parent));
    }
    None
}

/// The elements that some selectors of the book choose. None if they are not valid.
pub(super) fn chosen(document: &BaseDocument, selectors: &str) -> Vec<NodeId> {
    // Those that look at other elements remember what they saw only if asked for all.
    if css::is_slow(selectors) {
        let all = document.query_selector_all(selectors);
        return all.map(|all| all.to_vec()).unwrap_or_default();
    }
    let Ok(selectors) = document.try_parse_selector_list(selectors) else {
        return Vec::new();
    };
    elements(document)
        .filter(|node| node.matches_selector_raw(&selectors))
        .map(|node| node.id)
        .collect()
}
