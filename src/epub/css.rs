// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! Reads the few things of a style sheet that Blitz leaves out.

/// Rules inside of others.
const MAX_DEPTH: usize = 8;

/// Gives the selectors and the declarations of each rule, also of those inside the
/// `@media` for screens.
pub(super) fn rules(css: &str, found: &mut impl FnMut(&str, &str)) {
    read(&without_comments(css), 0, found);
}

/// Whether some selectors look at the other elements for each one.
pub(super) fn is_slow(selectors: &str) -> bool {
    ["nth-", "~", ":has", "of-type", "last-", "only-"]
        .iter()
        .any(|part| selectors.contains(part))
}

/// The most selectors that a rule has, and how many are slow. Those of a rule inside of
/// another one multiply, and a missing `}` is enough to put one inside of another.
pub(super) fn cost(css: &str) -> (usize, usize) {
    let css = without_comments(css);
    let (mut most, mut slow) = (0, 0);
    let mut outside = vec![1_usize];
    let mut quote = None;
    let mut start = 0;
    for (at, byte) in css.bytes().enumerate() {
        match (quote, byte) {
            // A line break ends a text that was not closed.
            (Some(open), _) if open == byte || byte == b'\n' => quote = None,
            (Some(_), _) => {}
            (None, b'"' | b'\'') => quote = Some(byte),
            (None, b'{') => {
                let selectors = &css[start..at];
                let count = if selectors.trim_start().starts_with('@') {
                    1
                } else {
                    slow += usize::from(is_slow(selectors));
                    selectors.matches(',').count() + 1
                };
                let all = outside.last().map_or(1, |all| all.saturating_mul(count));
                most = most.max(all);
                outside.push(all);
                start = at + 1;
            }
            (None, b'}') => {
                if outside.len() > 1 {
                    outside.pop();
                }
                start = at + 1;
            }
            (None, b';') => start = at + 1,
            _ => {}
        }
    }
    (most, slow)
}

/// The name, in lowercase, and the value of each declaration.
pub(super) fn declarations(text: &str) -> impl Iterator<Item = (String, &str)> {
    text.split(';').filter_map(|declaration| {
        let (name, value) = declaration.split_once(':')?;
        Some((name.trim().to_ascii_lowercase(), value.trim()))
    })
}

fn read(css: &str, depth: usize, found: &mut impl FnMut(&str, &str)) {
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
            let is_screen = ["screen", "all", "only screen"].contains(&condition.trim());
            if is_screen && depth < MAX_DEPTH {
                read(inside, depth + 1, found);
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
            // A line break ends a text that was not closed.
            (Some(open), _) if open == byte || byte == b'\n' => quote = None,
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
    fn counts_what_rules_cost() {
        assert_eq!(
            cost("a,b{c:d} e ~ f{} /* x,y{ */ @media x, y{g,h,i{j:k}}"),
            (3, 1)
        );
        assert_eq!(cost("a,b{ c,d,e{ x:'{'; f,g{}} } h{}"), (12, 0));
        assert_eq!(cost(&"a,b{".repeat(500)).0, usize::MAX);
        assert_eq!(cost("x{y:'z\n} a,b{ c,d{").0, 4);
    }
}
