// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! Text that goes to the other side inside of a line, as a name in English in a book in
//! Arabic. Blitz only looks at the direction of whole paragraphs, so the rest is said with
//! the signs of Unicode for it, which are not seen nor are part of the text.

use blitz_dom::{BaseDocument, Node, QualName, local_name, ns};

use super::dom;

/// Only for what goes inside of a line: in the others it could add one. `q` is not here
/// because its signs would replace the quotes.
pub(super) const CSS: &str = "\
    :is(a,abbr,b,bdi,big,cite,code,del,dfn,em,font,i,ins,kbd,mark,s,samp,small,span,strong,\
    sub,sup,time,u,var):not(:empty)[dir=ltr i]::before{content:\"\\2066\"}\
    :is(a,abbr,b,bdi,big,cite,code,del,dfn,em,font,i,ins,kbd,mark,s,samp,small,span,strong,\
    sub,sup,time,u,var):not(:empty)[dir=rtl i]::before{content:\"\\2067\"}\
    :is(a,abbr,b,bdi,big,cite,code,del,dfn,em,font,i,ins,kbd,mark,s,samp,small,span,strong,\
    sub,sup,time,u,var):not(:empty):is([dir=ltr i],[dir=rtl i])::after{content:\"\\2069\"}\
    bdo[dir=ltr i]::before{content:\"\\2066\\202d\"}\
    bdo[dir=rtl i]::before{content:\"\\2067\\202e\"}\
    bdo:is([dir=ltr i],[dir=rtl i])::after{content:\"\\202c\\2069\"}";

/// Decides the direction of what has to follow its own text, from its first letter.
pub(super) fn decide(document: &mut BaseDocument) {
    let mut found = Vec::new();
    for node in dom::elements(document) {
        let is_auto = match node.attr(local_name!("dir")) {
            Some(direction) => direction.trim().eq_ignore_ascii_case("auto"),
            None => is_named(node, "bdi"),
        };
        if is_auto {
            let is_rtl = is_rtl(document, node).unwrap_or(false);
            found.push((node.id, if is_rtl { "rtl" } else { "ltr" }));
        }
    }
    let mut mutator = document.mutate();
    for (id, direction) in found {
        let name = QualName::new(None, ns!(), local_name!("dir"));
        mutator.set_attribute(id, name, direction);
    }
}

fn is_named(node: &Node, name: &str) -> bool {
    let element = node.element_data();
    element.is_some_and(|element| &*element.name.local == name)
}

/// None without letters.
fn is_rtl(document: &BaseDocument, element: &Node) -> Option<bool> {
    let mut waiting = vec![element];
    while let Some(node) = waiting.pop() {
        if let Some(text) = node.text_data() {
            let mut letters = text.content.chars().filter(|letter| letter.is_alphabetic());
            if let Some(letter) = letters.next() {
                return Some(is_rtl_letter(letter));
            }
        }
        // These have their own.
        let is_apart = ["bdi", "script", "style", "textarea"];
        let is_apart = is_apart.iter().any(|name| is_named(node, name))
            || node.attr(local_name!("dir")).is_some();
        if node.id == element.id || !is_apart {
            let children = node.children.iter().rev();
            waiting.extend(children.filter_map(|&child| document.get_node(child)));
        }
    }
    None
}

/// The blocks of Unicode for Hebrew, Arabic and others that go from right to left.
fn is_rtl_letter(letter: char) -> bool {
    matches!(letter,
        '\u{590}'..='\u{8ff}' | '\u{fb1d}'..='\u{fdff}' | '\u{fe70}'..='\u{feff}'
        | '\u{10800}'..='\u{10fff}' | '\u{1e800}'..='\u{1efff}')
}
