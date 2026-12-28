// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! The text that styles add before and after an element, when it is not written there: the
//! numbers of chapters and sections, and the quotes of each language. Blitz only knows the
//! one that is written, and only in the first elements of a line, not inside of them.

use std::collections::HashMap;

use blitz_dom::{BaseDocument, CopyStyleGetters, Node, NodeId, QualName, local_name, ns};
use style::{
    counter_style::CounterStyle,
    properties::ComputedValues,
    values::{
        generics::counters::{Content, ContentItem},
        specified::list::Quotes,
    },
};

use super::dom;

/// Each element gives its text in a variable, since there is no other way to say it.
pub(super) const CSS: &str = "[minji-before]::before{content:var(--minji-before)!important}\
    [minji-after]::after{content:var(--minji-after)!important}";
/// Of a number written with letters, and of all that one element adds.
const MAX_LETTERS: usize = 1000;
/// Counters with the same name, one inside of another.
const MAX_LEVELS: usize = 64;

/// Writes what is missing. The styles have to be known. Gives the new elements, and says
/// if something has changed.
pub(super) fn write(document: &mut BaseDocument, styles: &[String]) -> (Vec<NodeId>, bool) {
    let is_used = |style: &String| style.contains(":before") || style.contains(":after");
    let has_quotes = || dom::first_named(document, "q").is_some();
    if !styles.iter().any(is_used) && !has_quotes() {
        return (Vec::new(), false);
    }
    let mut state = State::default();
    let mut found = Vec::new();
    let mut waiting = Vec::new();
    waiting.extend(
        document
            .try_root_element()
            .map(|root| Visit::Enter(root.id)),
    );
    while let Some(visit) = waiting.pop() {
        let (Visit::Enter(id) | Visit::Leave(id)) = visit;
        let Some(node) = document.get_node(id) else {
            continue;
        };
        if let Visit::Enter(_) = visit {
            let Some(style) = node.primary_styles() else {
                continue;
            };
            if style.clone_display().is_none() {
                continue;
            }
            let parent = node.parent.unwrap_or(id);
            state.count(&style, parent);
            waiting.push(Visit::Leave(id));
            waiting.extend(node.children.iter().rev().map(|&child| Visit::Enter(child)));
        }
        let is_after = matches!(visit, Visit::Leave(_));
        let data = node.try_stylo_element_data().and_then(|data| data.get());
        // Blitz has the one after in the first place.
        let own = data.and_then(|data| {
            let all = data.styles.pseudos.as_array();
            all[usize::from(!is_after)].clone()
        });
        let is_deep = is_deep(document, node);
        if let Some(text) = own.and_then(|style| state.text(document, node, &style, is_deep)) {
            found.push((id, is_after, is_deep, text));
        }
        if is_after {
            state.leave(id);
        }
    }
    let has_changed = !found.is_empty();
    let mut added = Vec::new();
    for (element, is_after, is_deep, text) in found {
        if is_deep {
            let first = document.get_node(element);
            let first = first.and_then(|node| node.children.first().copied());
            let mut mutator = document.mutate();
            let name = QualName::new(None, ns!(html), "minji-text".into());
            let new = mutator.create_element(name, Vec::new());
            let text = mutator.create_text_node(&text);
            mutator.append_children(new, &[text]);
            match first {
                Some(first) if !is_after => mutator.insert_nodes_before(first, &[new]),
                _ => mutator.append_children(element, &[new]),
            }
            added.push(new);
            continue;
        }
        let side = if is_after { "after" } else { "before" };
        let own = document.get_node(element);
        let own = own.and_then(|node| node.attr(local_name!("style")));
        let own = own.unwrap_or_default();
        let style = format!("--minji-{side}:{};{own}", quoted(&text));
        let mut mutator = document.mutate();
        let name = QualName::new(None, ns!(), local_name!("style"));
        mutator.set_attribute(element, name, &style);
        let name = QualName::new(None, ns!(), format!("minji-{side}").into());
        mutator.set_attribute(element, name, "");
    }
    (added, has_changed)
}

/// Whether Blitz leaves out the text of an element: those of a line that are inside of
/// others.
fn is_deep(document: &BaseDocument, node: &Node) -> bool {
    let is_flow = |node: &Node| {
        let kind = node.display_style();
        kind.is_some_and(|kind| kind.is_inline_flow())
    };
    let parent = node.parent.and_then(|parent| document.get_node(parent));
    is_flow(node) && parent.is_some_and(is_flow)
}

enum Visit {
    Enter(NodeId),
    Leave(NodeId),
}

#[derive(Default)]
struct State {
    /// The values of each counter, from the outside to the inside, with the element that
    /// ends each one.
    counters: HashMap<String, Vec<(NodeId, i32)>>,
    /// Those that some elements end.
    ends: HashMap<NodeId, Vec<String>>,
    /// Quotes inside of others.
    quotes: usize,
}

impl State {
    /// `parent` is the element in which new counters are.
    fn count(&mut self, style: &ComputedValues, parent: NodeId) {
        let counters = style.get_counters();
        for pair in counters.counter_reset.iter() {
            let value = if pair.is_reversed { 0 } else { pair.value };
            self.start(&pair.name.0, value, parent);
        }
        for pair in counters.counter_increment.iter() {
            let last = self.last(&pair.name.0, parent);
            *last = last.saturating_add(pair.value);
        }
        for pair in counters.counter_set.iter() {
            *self.last(&pair.name.0, parent) = pair.value;
        }
    }

    fn start(&mut self, name: &str, value: i32, parent: NodeId) {
        let all = self.counters.entry(name.to_owned()).or_default();
        let is_full = all.len() == MAX_LEVELS;
        match all.last_mut() {
            // A new one takes the place of that of an element at its side.
            Some(last) if last.0 == parent || is_full => last.1 = value,
            _ => {
                all.push((parent, value));
                self.ends.entry(parent).or_default().push(name.to_owned());
            }
        }
    }

    fn last(&mut self, name: &str, parent: NodeId) -> &mut i32 {
        if self.counters.get(name).is_none_or(Vec::is_empty) {
            self.start(name, 0, parent);
        }
        let all = self.counters.entry(name.to_owned()).or_default();
        if all.is_empty() {
            all.push((parent, 0));
        }
        let last = all.len() - 1;
        &mut all[last].1
    }

    fn leave(&mut self, element: NodeId) {
        for name in self.ends.remove(&element).into_iter().flatten() {
            if let Some(all) = self.counters.get_mut(&name) {
                all.pop();
            }
        }
    }

    /// The text before or after an element. If it is only what is written, just for those
    /// that Blitz leaves out.
    fn text(
        &mut self,
        document: &BaseDocument,
        node: &Node,
        style: &ComputedValues,
        is_deep: bool,
    ) -> Option<String> {
        let kind = style.clone_display();
        if kind.is_none() || is_deep && !kind.is_inline_flow() {
            return None;
        }
        let Content::Items(content) = &style.get_counters().content else {
            return None;
        };
        self.count(style, node.id);
        let items = content.items.get(..content.alt_start)?;
        let is_written = |item: &_| matches!(item, ContentItem::String(_) | ContentItem::Image(_));
        if !is_deep && items.iter().all(is_written) {
            return None;
        }
        let mut text = String::new();
        for item in items {
            match item {
                ContentItem::String(written) => text.push_str(written),
                ContentItem::Counter(name, kind) => {
                    let value = self.counters.get(&*name.0).and_then(|all| all.last());
                    text.push_str(&number(value.map_or(0, |value| value.1), kind));
                }
                ContentItem::Counters(name, between, kind) => {
                    let all = self.counters.get(&*name.0).filter(|all| !all.is_empty());
                    let all = all.map_or(vec![0], |all| all.iter().map(|value| value.1).collect());
                    let all: Vec<_> = all.into_iter().map(|value| number(value, kind)).collect();
                    text.push_str(&all.join(between));
                }
                ContentItem::OpenQuote => {
                    text.push_str(&quote(document, node, style, self.quotes, false));
                    self.quotes += 1;
                }
                ContentItem::CloseQuote if self.quotes > 0 => {
                    self.quotes -= 1;
                    text.push_str(&quote(document, node, style, self.quotes, true));
                }
                ContentItem::NoOpenQuote => self.quotes += 1,
                ContentItem::NoCloseQuote => self.quotes = self.quotes.saturating_sub(1),
                ContentItem::CloseQuote | ContentItem::Image(_) => {}
            }
        }
        let end = text.char_indices().nth(MAX_LETTERS).map(|(at, _)| at);
        text.truncate(end.unwrap_or(text.len()));
        Some(text).filter(|text| !is_deep || !text.is_empty())
    }
}

/// A quote with others outside of it.
fn quote(
    document: &BaseDocument,
    node: &Node,
    style: &ComputedValues,
    level: usize,
    is_end: bool,
) -> String {
    if let Quotes::QuoteList(all) = &style.get_list().quotes {
        let pair = all.0.get(level.min(all.0.len().saturating_sub(1)));
        return pair.map_or(String::new(), |pair| {
            let quote = if is_end { &pair.closing } else { &pair.opening };
            quote.to_string()
        });
    }
    let language = dom::language(document, node).unwrap_or_default();
    let language = language.split('-').next().unwrap_or_default();
    let pairs = match &*language.to_ascii_lowercase() {
        "es" | "it" | "ca" | "gl" | "eu" | "el" => ["«", "»", "“", "”"],
        "fr" | "no" | "nb" | "nn" | "fa" | "hy" => ["«", "»", "«", "»"],
        "ru" | "uk" | "be" => ["«", "»", "„", "“"],
        "de" | "cs" | "sk" | "sl" | "bg" | "is" | "lt" => ["„", "“", "‚", "‘"],
        "pl" | "ro" | "hu" => ["„", "”", "«", "»"],
        "da" | "sv" | "fi" => ["”", "”", "’", "’"],
        "ja" => ["「", "」", "『", "』"],
        _ => ["“", "”", "‘", "’"],
    };
    pairs[(level % 2) * 2 + usize::from(is_end)].to_owned()
}

/// A number as the book wants it, or in digits if it cannot be written so.
fn number(value: i32, kind: &CounterStyle) -> String {
    let name = match kind {
        CounterStyle::Name(name) => &*name.0,
        CounterStyle::None => return String::new(),
        CounterStyle::String(text) => return text.to_string(),
        CounterStyle::Symbols { .. } => "",
    };
    let lower = |text: Option<String>| text.map(|text| text.to_lowercase());
    let written = match name {
        "none" => Some(String::new()),
        "disc" => Some("•".to_owned()),
        "circle" => Some("◦".to_owned()),
        "square" => Some("▪".to_owned()),
        "decimal-leading-zero" if value < 0 => Some(format!("-{:02}", value.unsigned_abs())),
        "decimal-leading-zero" => Some(format!("{value:02}")),
        "upper-roman" => roman(value),
        "lower-roman" => lower(roman(value)),
        "upper-alpha" | "upper-latin" => alphabet(value, 'A'..='Z'),
        "lower-alpha" | "lower-latin" => alphabet(value, 'a'..='z'),
        // Without the sigma that only goes at the end of words.
        "lower-greek" => alphabet(value, ('α'..='ω').filter(|letter| *letter != 'ς')),
        _ => None,
    };
    written.unwrap_or_else(|| value.to_string())
}

fn roman(value: i32) -> Option<String> {
    const LETTERS: [(i32, &str); 13] = [
        (1000, "M"),
        (900, "CM"),
        (500, "D"),
        (400, "CD"),
        (100, "C"),
        (90, "XC"),
        (50, "L"),
        (40, "XL"),
        (10, "X"),
        (9, "IX"),
        (5, "V"),
        (4, "IV"),
        (1, "I"),
    ];
    if !(1..4000).contains(&value) {
        return None;
    }
    let mut rest = value;
    let mut text = String::new();
    for (size, letters) in LETTERS {
        while rest >= size {
            text.push_str(letters);
            rest -= size;
        }
    }
    Some(text)
}

/// A, B… Z, AA, AB…
fn alphabet(value: i32, letters: impl Iterator<Item = char>) -> Option<String> {
    let letters: Vec<_> = letters.collect();
    let mut rest = usize::try_from(value).ok().filter(|value| *value > 0)?;
    let mut text = Vec::new();
    while rest > 0 {
        text.push(letters[(rest - 1) % letters.len()]);
        rest = (rest - 1) / letters.len();
    }
    Some(text.iter().rev().collect())
}

/// As it is written in a style.
fn quoted(text: &str) -> String {
    let mut output = String::from("\"");
    for c in text.chars() {
        if matches!(c, '"' | '\\' | '<') || c.is_control() {
            output.push_str(&format!("\\{:x} ", u32::from(c)));
        } else {
            output.push(c);
        }
    }
    output.push('"');
    output
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn writes_numbers_with_letters() {
        assert_eq!(roman(1994).unwrap(), "MCMXCIV");
        assert_eq!(roman(0), None);
        let letters = |value| alphabet(value, 'a'..='z').unwrap();
        assert_eq!(
            [1, 26, 27, 52, 703].map(letters),
            ["a", "z", "aa", "az", "aaa"]
        );
        assert_eq!(alphabet(-1, 'a'..='z'), None);
    }

    #[test]
    fn writes_text_in_a_style() {
        assert_eq!(quoted("a\"b\\\n"), "\"a\\22 b\\5c \\a \"");
    }
}
