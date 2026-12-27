// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! Reads the few things of a style sheet that Blitz leaves out.

/// Gives the selectors and the declarations of each rule, also of those inside the
/// `@media` for screens.
pub(super) fn rules(css: &str, found: &mut impl FnMut(&str, &str)) {
    read(&without_comments(css), found);
}

/// The name, in lowercase, and the value of each declaration.
pub(super) fn declarations(text: &str) -> impl Iterator<Item = (String, &str)> {
    text.split(';').filter_map(|declaration| {
        let (name, value) = declaration.split_once(':')?;
        Some((name.trim().to_ascii_lowercase(), value.trim()))
    })
}

fn read(css: &str, found: &mut impl FnMut(&str, &str)) {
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
            if ["screen", "all", "only screen"].contains(&condition.trim()) {
                read(inside, found);
            }
        } else if !before.starts_with('@') {
            found(before, inside.trim());
        }
    }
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
