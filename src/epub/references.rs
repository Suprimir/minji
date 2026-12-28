// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! How large a vector picture is once each part that it uses is counted every time. With
//! masks that use others, a few lines are enough to never end, and the reader of these
//! pictures cannot be stopped.

use std::collections::HashMap;

use blitz_dom::{BaseDocument, NodeId};

use super::css;
use crate::xml::Element;

/// Elements, counting each one as many times as it is used.
const MAX_ELEMENTS: usize = 500_000;
/// Elements inside of others, or used by them.
const MAX_DEPTH: usize = 400;

#[derive(Default)]
struct Part {
    inside: Vec<usize>,
    /// The names of what it uses, and later their numbers.
    names: Vec<String>,
    uses: Vec<usize>,
}

#[derive(Default)]
struct Picture {
    parts: Vec<Part>,
    names: HashMap<String, usize>,
    /// What the style sheets inside make some parts use: the last selector of the rule and
    /// the names.
    rules: Vec<(String, Vec<String>)>,
    /// How rules can call each part.
    called: Vec<Vec<String>>,
}

/// Whether the file of a picture is too much.
pub(super) fn is_file_endless(xml: &[u8]) -> bool {
    let mut picture = Picture::default();
    let xml = Element::parse(xml);
    let mut waiting = vec![(&xml, None)];
    while let Some((element, parent)) = waiting.pop() {
        if element.name == "style" {
            picture.add_rules(&element.text());
        }
        let number = picture.add(&element.name, element.attributes(), parent);
        waiting.extend(element.children().map(|child| (child, Some(number))));
    }
    picture.goes_over()
}

/// The same with one that is written in the chapter.
pub(super) fn is_endless(document: &BaseDocument, svg: NodeId) -> bool {
    let mut picture = Picture::default();
    let mut waiting = vec![(svg, None)];
    while let Some((id, parent)) = waiting.pop() {
        let Some(node) = document.get_node(id) else {
            continue;
        };
        let Some(element) = node.element_data() else {
            continue;
        };
        if &*element.name.local == "style" {
            picture.add_rules(&node.text_content());
        }
        let attributes = element.attrs().iter();
        let attributes =
            attributes.map(|attribute| (&*attribute.name.local, attribute.value.as_str()));
        let number = picture.add(&element.name.local, attributes, parent);
        waiting.extend(node.children.iter().map(|&child| (child, Some(number))));
    }
    picture.goes_over()
}

impl Picture {
    fn add<'a>(
        &mut self,
        name: &str,
        attributes: impl Iterator<Item = (&'a str, &'a str)>,
        parent: Option<usize>,
    ) -> usize {
        let number = self.parts.len();
        let mut part = Part::default();
        let mut called = vec!["*".to_owned(), name.to_owned()];
        for (name, value) in attributes {
            match name {
                "id" => {
                    called.push(format!("#{value}"));
                    self.names.insert(value.to_owned(), number);
                }
                "class" => {
                    let classes = value.split_whitespace();
                    called.extend(classes.map(|class| format!(".{class}")));
                }
                "href" | "xlink:href" => {
                    let used = value.trim().strip_prefix('#');
                    part.names.extend(used.map(str::to_owned));
                }
                _ => part.names.extend(addresses(value)),
            }
        }
        self.parts.push(part);
        self.called.push(called);
        if let Some(parent) = parent {
            self.parts[parent].inside.push(number);
        }
        number
    }

    fn add_rules(&mut self, style: &str) {
        css::rules(style, &mut |selectors, declarations| {
            let names: Vec<_> = addresses(declarations).collect();
            if names.is_empty() {
                return;
            }
            // Looking only at the end of each one can count more, but never less.
            for selector in selectors.split(',') {
                let end = selector.split([' ', '>', '+', '~']).next_back();
                let end = end.unwrap_or_default();
                let end = &end[..end.find([':', '[']).unwrap_or(end.len())];
                let start = end.rfind(['.', '#']).unwrap_or(0);
                let last = if end.is_empty() { "*" } else { &end[start..] };
                self.rules.push((last.to_owned(), names.clone()));
            }
        });
    }

    /// Whether it has more elements than the limit.
    fn goes_over(mut self) -> bool {
        let mut rules: HashMap<String, Vec<String>> = HashMap::new();
        for (selector, names) in self.rules {
            rules.entry(selector).or_default().extend(names);
        }
        for (part, called) in self.parts.iter_mut().zip(&self.called) {
            let ruled = called.iter().filter_map(|name| rules.get(name)).flatten();
            let all = part.names.iter().chain(ruled);
            part.uses = all
                .filter_map(|name| self.names.get(name).copied())
                .collect();
        }
        if self.parts.iter().all(|part| part.uses.is_empty()) {
            return false;
        }
        let mut sizes = vec![None; self.parts.len()];
        size(&self.parts, 0, 0, &mut sizes) > MAX_ELEMENTS
    }
}

/// The elements of a part, with those that it uses.
fn size(parts: &[Part], number: usize, depth: usize, sizes: &mut [Option<usize>]) -> usize {
    if let Some(size) = sizes[number] {
        return size;
    }
    if depth > MAX_DEPTH {
        return usize::MAX;
    }
    // One that uses itself is not drawn again.
    sizes[number] = Some(1);
    let part = &parts[number];
    let mut total = 1_usize;
    for &other in part.inside.iter().chain(&part.uses) {
        total = total.saturating_add(size(parts, other, depth + 1, sizes));
    }
    sizes[number] = Some(total);
    total
}

/// The names in `url(#name)`.
fn addresses(value: &str) -> impl Iterator<Item = String> {
    value.split("url(").skip(1).filter_map(|rest| {
        let address = &rest[..rest.find(')')?];
        let address = address.trim().trim_matches(['"', '\'']).trim();
        address.strip_prefix('#').map(str::to_owned)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn nested(levels: usize, part: impl Fn(usize) -> String) -> Vec<u8> {
        let parts: String = (0..levels)
            .map(|level| format!("<mask id='m{level}'>{}</mask>", part(level + 1)))
            .collect();
        format!("<svg>{parts}<g mask='url(#m0)'/></svg>").into_bytes()
    }

    #[test]
    fn counts_what_is_used_many_times() {
        let twice = |level| format!("<g mask='url( \"#m{level}\" )'/>").repeat(2);
        assert!(!is_file_endless(&nested(10, twice)));
        assert!(is_file_endless(&nested(40, twice)));
        let links = |level| format!("<use xlink:href='#m{level}'/>").repeat(2);
        assert!(is_file_endless(&nested(40, links)));
        let rules = |level| {
            format!("<style>x, svg .a{level}:hover{{mask:url(#m{level})}}</style>")
                + &format!("<g class='b a{level}'/>").repeat(2)
        };
        assert!(!is_file_endless(&nested(5, rules)));
        assert!(is_file_endless(&nested(40, rules)));
        // Once each time, but too deep.
        let once = |level| format!("<g mask='url(#m{level})'/>");
        assert!(!is_file_endless(&nested(50, once)));
        assert!(is_file_endless(&nested(5000, once)));
    }

    #[test]
    fn accepts_a_part_that_uses_itself() {
        let same = |_| "<g mask='url(#m0)'/>".repeat(3);
        assert!(!is_file_endless(&nested(3, same)));
    }
}
