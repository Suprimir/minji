// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! Large letters at the start of a paragraph. Blitz ignores `::first-letter`, so
//! those rules are applied here to an element made for each letter.

use blitz_dom::{Attribute, BaseDocument, NodeData, NodeId, QualName, local_name, ns};

const MAX_RULES: usize = 200;
const MAX_LETTERS: usize = 5000;
/// Which rules apply to a letter, by number.
const ATTRIBUTE: &str = "data-minji-initial";

/// A rule for the first letter of some elements.
#[derive(Debug, PartialEq)]
struct Rule {
    selector: String,
    declarations: String,
}

/// Separates the first letters that `styles` mention, and gives the rules for
/// them.
pub(super) fn separate(document: &mut BaseDocument, styles: &[String]) -> String {
    let mut rules = Vec::new();
    for style in styles {
        read(&without_comments(style), &mut rules);
    }
    let mut letters: Vec<(NodeId, String)> = Vec::new();
    let mut css = String::new();
    for (number, rule) in rules.iter().take(MAX_RULES).enumerate() {
        let Ok(elements) = document.query_selector_all(&rule.selector) else {
            continue;
        };
        for element in elements {
            if letters.len() == MAX_LETTERS {
                break;
            }
            let Some((text, start, end)) = find(document, element) else {
                continue;
            };
            // Another rule could have separated it before.
            let parent = document.get_node(text).and_then(|node| node.parent);
            let known = letters.iter_mut().rev().find(|(id, _)| Some(*id) == parent);
            if let Some((_, numbers)) = known {
                numbers.push_str(&format!(" {number}"));
            } else {
                letters.push((split(document, text, start, end), number.to_string()));
            }
        }
        css.push_str(&format!(
            "[{ATTRIBUTE}~=\"{number}\"]{{{}}}\n",
            rule.declarations
        ));
    }
    let mut mutator = document.mutate();
    for (letter, numbers) in letters {
        let name = QualName::new(None, ns!(), ATTRIBUTE.into());
        mutator.set_attribute(letter, name, &numbers);
    }
    css
}

/// The text with the first letter of an element, and where it is.
fn find(document: &BaseDocument, element: NodeId) -> Option<(NodeId, usize, usize)> {
    let mut waiting = vec![element];
    while let Some(id) = waiting.pop() {
        let node = document.get_node(id)?;
        match &node.data {
            NodeData::Text(text) => {
                if let Some((start, end)) = first_letter(&text.content) {
                    return Some((id, start, end));
                }
            }
            NodeData::Element(data) => {
                // Anything that is seen before the text leaves it without one.
                if ["img", "svg", "br", "table", "hr"].contains(&&*data.name.local) {
                    return None;
                }
                waiting.extend(node.children.iter().rev());
            }
            _ => {}
        }
    }
    None
}

/// The letter together with the signs around it, as in `“A`. Nothing if there are
/// only spaces.
fn first_letter(text: &str) -> Option<(usize, usize)> {
    let start = text.find(|c: char| !c.is_whitespace())?;
    let is_sign = |c: char| !c.is_alphanumeric() && !c.is_whitespace();
    let rest = &text[start..];
    let letter = rest.find(|c| !is_sign(c)).unwrap_or(rest.len());
    let size = rest[letter..]
        .chars()
        .next()
        .filter(|c| !c.is_whitespace())
        .map_or(0, char::len_utf8);
    let after = &rest[letter + size..];
    let signs = after.find(|c| !is_sign(c)).unwrap_or(after.len());
    Some((start, start + letter + size + signs))
}

/// Puts a part of a text inside a new element.
fn split(document: &mut BaseDocument, text: NodeId, start: usize, end: usize) -> NodeId {
    let content = match document.get_node(text).map(|node| &node.data) {
        Some(NodeData::Text(data)) => data.content.clone(),
        _ => String::new(),
    };
    let mut mutator = document.mutate();
    let name = QualName::new(None, ns!(html), local_name!("span"));
    let letter = mutator.create_element(name, Vec::<Attribute>::new());
    let inside = mutator.create_text_node(&content[start..end]);
    mutator.append_children(letter, &[inside]);
    if start > 0 {
        let before = mutator.create_text_node(&content[..start]);
        mutator.insert_nodes_before(text, &[before]);
    }
    mutator.insert_nodes_before(text, &[letter]);
    mutator.set_node_text(text, &content[end..]);
    letter
}

fn without_comments(css: &str) -> String {
    let mut output = String::with_capacity(css.len());
    let mut rest = css;
    while let Some((before, comment)) = rest.split_once("/*") {
        output.push_str(before);
        rest = comment.split_once("*/").map_or("", |(_, after)| after);
    }
    output + rest
}

/// Finds the rules for first letters, also inside the `@media` for screens.
fn read(css: &str, rules: &mut Vec<Rule>) {
    let mut rest = css;
    while let Some(at) = rest.find(['{', ';']) {
        let before = rest[..at].trim();
        if rest.as_bytes()[at] == b';' {
            rest = &rest[at + 1..];
            continue;
        }
        let (inside, after) = block(&rest[at + 1..]);
        rest = after;
        if let Some(condition) = before.strip_prefix("@media") {
            let condition = condition.trim();
            if ["screen", "all", "only screen"].contains(&condition) {
                read(inside, rules);
            }
        } else if !before.starts_with('@') && before.contains(":first-letter") {
            rules.extend(before.split(',').filter_map(|selector| {
                let selector = selector.trim().strip_suffix(":first-letter")?;
                let selector = selector.strip_suffix(':').unwrap_or(selector);
                let all = selector.is_empty() || selector.ends_with(char::is_whitespace);
                Some(Rule {
                    selector: format!("{selector}{}", if all { "*" } else { "" }),
                    declarations: inside.trim().to_owned(),
                })
            }));
        }
    }
}

/// Separates what is before the `}` that closes a block from what follows.
fn block(css: &str) -> (&str, &str) {
    let mut depth = 0;
    let mut quote = None;
    for (at, byte) in css.bytes().enumerate() {
        match (quote, byte) {
            (Some(open), _) if open == byte => quote = None,
            (Some(_), _) => {}
            (None, b'"' | b'\'') => quote = Some(byte),
            (None, b'{') => depth += 1,
            (None, b'}') if depth == 0 => return (&css[..at], &css[at + 1..]),
            (None, b'}') => depth -= 1,
            _ => {}
        }
    }
    (css, "")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_the_first_letter() {
        let letter = |text: &'static str| first_letter(text).map(|(start, end)| &text[start..end]);
        assert_eq!(letter("\n  Once"), Some("O"));
        assert_eq!(letter("“¿Ésta?"), Some("“¿É"));
        assert_eq!(letter("I’m"), Some("I’"));
        assert_eq!(letter("— No"), Some("—"));
        assert_eq!(letter(" \n"), None);
    }

    #[test]
    fn reads_the_rules() {
        let css = "@charset 'x'; a{b:c} /* p:first-letter{no:no} */
            p.x::first-letter, h1, .y:first-letter { content: '}'; float:left }
            @media screen { p:first-letter{a:b} } @media print { p:first-letter{no:no} }
            @font-face{src:url(x)} div :first-letter{c:d";
        let mut rules = Vec::new();
        read(&without_comments(css), &mut rules);
        let rules: Vec<_> = rules
            .iter()
            .map(|rule| (rule.selector.as_str(), rule.declarations.as_str()))
            .collect();
        assert_eq!(
            rules,
            [
                ("p.x", "content: '}'; float:left"),
                (".y", "content: '}'; float:left"),
                ("p", "a:b"),
                ("div *", "c:d"),
            ]
        );
    }
}
