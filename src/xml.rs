// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! A small tree of an XML file, which keeps what it can of a damaged one.

use quick_xml::{
    Reader,
    escape::{resolve_html5_entity, unescape_with},
    events::{BytesStart, Event},
};

/// Elements inside others beyond this depth hang from the last one allowed.
const MAX_DEPTH: usize = 200;
const MAX_ELEMENTS: usize = 500_000;

/// Names do not have their prefix: `dc:title` is `title`.
#[derive(Debug, Default)]
pub(crate) struct Element {
    pub(crate) name: String,
    attributes: Vec<(String, String)>,
    nodes: Vec<Node>,
}

#[derive(Debug)]
enum Node {
    Element(Element),
    Text(String),
}

impl Element {
    /// Reads a file up to its first error. The result has no name, and contains
    /// the main element.
    pub(crate) fn parse(bytes: &[u8]) -> Self {
        let text = decode(bytes);
        let mut reader = Reader::from_str(&text);
        let config = reader.config_mut();
        config.check_end_names = false;
        config.allow_unmatched_ends = true;
        config.allow_dangling_amp = true;
        let mut open = vec![Self::default()];
        let mut count = 0;
        while let Ok(event) = reader.read_event() {
            match event {
                Event::Start(tag) => {
                    if count == MAX_ELEMENTS {
                        break;
                    }
                    count += 1;
                    if open.len() == MAX_DEPTH {
                        close(&mut open);
                    }
                    open.push(Self::new(&tag));
                }
                Event::Empty(tag) => {
                    if count == MAX_ELEMENTS {
                        break;
                    }
                    count += 1;
                    last(&mut open).nodes.push(Node::Element(Self::new(&tag)));
                }
                Event::End(tag) => {
                    // An end without its start is ignored, and closes those that
                    // were left open inside.
                    let name = tag.local_name();
                    let name: &str = name.as_ref();
                    if let Some(at) = open.iter().rposition(|element| element.name == name)
                        && at > 0
                    {
                        while open.len() > at {
                            close(&mut open);
                        }
                    }
                }
                Event::Text(text) => last(&mut open).push_text(&text),
                Event::CData(text) => last(&mut open).push_text(&text),
                Event::GeneralRef(entity) => {
                    if let Ok(Some(character)) = entity.resolve_char_ref() {
                        last(&mut open).push_text(character.encode_utf8(&mut [0; 4]));
                    } else if let Some(text) = resolve_html5_entity(&entity) {
                        last(&mut open).push_text(text);
                    }
                }
                Event::Eof => break,
                _ => {}
            }
        }
        while open.len() > 1 {
            close(&mut open);
        }
        open.pop().unwrap_or_default()
    }

    fn new(tag: &BytesStart) -> Self {
        let attributes = tag
            .attributes()
            .flatten()
            .map(|attribute| {
                let value = unescape_with(&attribute.value, resolve_html5_entity)
                    .map_or_else(|_| attribute.value.to_string(), |value| value.into_owned());
                (attribute.key.local_name().as_ref().to_owned(), value)
            })
            .collect();
        Self {
            name: tag.local_name().as_ref().to_owned(),
            attributes,
            nodes: Vec::new(),
        }
    }

    fn push_text(&mut self, more: &str) {
        if let Some(Node::Text(text)) = self.nodes.last_mut() {
            text.push_str(more);
        } else {
            self.nodes.push(Node::Text(more.to_owned()));
        }
    }

    pub(crate) fn attributes(&self) -> impl Iterator<Item = (&str, &str)> {
        let all = self.attributes.iter();
        all.map(|(name, value)| (name.as_str(), value.as_str()))
    }

    pub(crate) fn attribute(&self, name: &str) -> Option<&str> {
        self.attributes
            .iter()
            .find(|(key, _)| key == name)
            .map(|(_, value)| value.as_str())
    }

    /// Whether an attribute that is a list of words has this one.
    pub(crate) fn has(&self, attribute: &str, word: &str) -> bool {
        self.attribute(attribute)
            .is_some_and(|value| value.split_whitespace().any(|part| part == word))
    }

    pub(crate) fn children(&self) -> impl Iterator<Item = &Self> {
        self.nodes.iter().filter_map(|node| match node {
            Node::Element(element) => Some(element),
            Node::Text(_) => None,
        })
    }

    pub(crate) fn child(&self, name: &str) -> Option<&Self> {
        self.children().find(|child| child.name == name)
    }

    /// Every element inside this one, in the order of the file.
    pub(crate) fn descendants(&self) -> impl Iterator<Item = &Self> {
        let mut pending: Vec<_> = vec![self.children()];
        std::iter::from_fn(move || {
            while let Some(level) = pending.last_mut() {
                if let Some(element) = level.next() {
                    pending.push(element.children());
                    return Some(element);
                }
                pending.pop();
            }
            None
        })
    }

    pub(crate) fn find(&self, name: &str) -> Option<&Self> {
        self.descendants().find(|element| element.name == name)
    }

    /// All the text inside, without the elements.
    pub(crate) fn text(&self) -> String {
        let mut text = String::new();
        self.collect_text(&mut text);
        text
    }

    fn collect_text(&self, output: &mut String) {
        for node in &self.nodes {
            match node {
                Node::Element(element) => element.collect_text(output),
                Node::Text(text) => output.push_str(text),
            }
        }
    }
}

/// The most tags open at once, and the most attributes in one. It is quick, but it can
/// count too many: HTML does not need to close every tag.
pub(crate) fn measure(text: &str) -> (usize, usize) {
    const ALONE: [&str; 9] = ["br", "img", "hr", "meta", "link", "p", "li", "input", "col"];
    let (mut depth, mut deepest, mut attributes) = (0_usize, 0, 0);
    for tag in text.split('<').skip(1) {
        let tag = &tag[..tag.find('>').unwrap_or(tag.len())];
        attributes = attributes.max(tag.split_ascii_whitespace().count());
        let name_end = tag
            .find(|c: char| !c.is_ascii_alphanumeric())
            .unwrap_or(tag.len());
        let name = &tag[..name_end];
        if tag.starts_with('/') {
            depth = depth.saturating_sub(1);
        } else if !name.is_empty()
            && !tag.ends_with('/')
            && !ALONE.iter().any(|alone| name.eq_ignore_ascii_case(alone))
        {
            depth += 1;
            deepest = deepest.max(depth);
        }
    }
    (deepest, attributes)
}

/// Whether a file follows the rules of XML from start to end.
pub(crate) fn is_well_formed(text: &str) -> bool {
    let mut reader = Reader::from_str(text);
    let mut depth = 0_usize;
    let mut is_empty = true;
    loop {
        match reader.read_event() {
            Ok(Event::Start(tag)) => {
                depth += 1;
                is_empty = false;
                if tag.attributes().any(|attribute| attribute.is_err()) {
                    return false;
                }
            }
            Ok(Event::Empty(tag)) if tag.attributes().any(|attribute| attribute.is_err()) => {
                return false;
            }
            Ok(Event::End(_)) => depth = depth.saturating_sub(1),
            Ok(Event::Eof) => return depth == 0 && !is_empty,
            Ok(_) => {}
            Err(_) => return false,
        }
    }
}

/// The document itself is always open.
fn last(open: &mut [Element]) -> &mut Element {
    open.last_mut().expect("the document is open")
}

fn close(open: &mut Vec<Element>) {
    if let Some(element) = open.pop() {
        last(open).nodes.push(Node::Element(element));
    }
}

/// UTF-8 and UTF-16 as XML says. Old books that declare another encoding, or a
/// false one, are read as Latin-1.
pub(crate) fn decode(bytes: &[u8]) -> String {
    let utf16 = |bytes: &[u8], join: fn([u8; 2]) -> u16| {
        let units: Vec<_> = bytes.as_chunks().0.iter().map(|&pair| join(pair)).collect();
        String::from_utf16_lossy(&units)
    };
    match bytes {
        [0xFF, 0xFE, rest @ ..] => utf16(rest, u16::from_le_bytes),
        [0xFE, 0xFF, rest @ ..] => utf16(rest, u16::from_be_bytes),
        [0xEF, 0xBB, 0xBF, rest @ ..] => String::from_utf8_lossy(rest).into_owned(),
        _ => match std::str::from_utf8(bytes) {
            Ok(text) => text.to_owned(),
            Err(_) => bytes.iter().map(|&byte| char::from(byte)).collect(),
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_names_attributes_and_text() {
        let xml = Element::parse(
            b"\xEF\xBB\xBF<?xml version='1.0'?><!DOCTYPE a><p:a xml:lang='es' k='1 &amp; 2 '>\
              Uno&nbsp;<b>dos &#233;</b><![CDATA[<3]]><c/></p:a>",
        );
        let a = xml.child("a").unwrap();
        assert_eq!(a.attribute("lang"), Some("es"));
        assert!(a.has("k", "2") && !a.has("k", "3"));
        assert_eq!(a.text(), "Uno\u{a0}dos é<3");
        let names: Vec<_> = xml.descendants().map(|e| e.name.as_str()).collect();
        assert_eq!(names, ["a", "b", "c"]);
    }

    #[test]
    fn keeps_what_it_can_of_a_damaged_file() {
        let xml = Element::parse(b"<a><b>one</i><c>two</b>R&D &what; three</a></a><d>x<");
        assert_eq!(xml.child("a").unwrap().text(), "onetwoR&D  three");
        assert_eq!(xml.find("d").unwrap().text(), "x");
        assert_eq!(Element::parse(b"").text(), "");
    }

    #[test]
    fn limits_the_depth() {
        let xml = Element::parse("<a>".repeat(100_000).as_bytes());
        assert_eq!(xml.descendants().count(), 100_000);
    }

    #[test]
    fn reads_other_encodings() {
        let mut utf16 = vec![0xFF, 0xFE];
        utf16.extend("<a>ñ</a>".encode_utf16().flat_map(u16::to_le_bytes));
        assert_eq!(Element::parse(&utf16).text(), "ñ");
        assert_eq!(Element::parse(b"<a>\xF1</a>").text(), "ñ");
    }
}
