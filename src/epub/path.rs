// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! Names of files inside a book, and the references between them.

use unicode_normalization::UnicodeNormalization;

/// Finds the file that `reference` names from `base`, and the part of it. Nothing
/// if it goes out of the book.
pub(super) fn resolve(base: &str, reference: &str) -> Option<(String, Option<String>)> {
    let reference = reference.trim();
    if has_scheme(reference) || reference.starts_with("//") {
        return None;
    }
    let (file, fragment) = match reference.split_once('#') {
        Some((file, fragment)) => (file, Some(decode(fragment)).filter(|part| !part.is_empty())),
        None => (reference, None),
    };
    let file = file.split('?').next().unwrap_or_default();
    if file.is_empty() {
        return Some((base.to_owned(), fragment));
    }
    let folder = match file.strip_prefix('/') {
        Some(_) => "",
        None => base.rsplit_once('/').map_or("", |(folder, _)| folder),
    };
    let mut parts: Vec<&str> = folder.split('/').filter(|part| !part.is_empty()).collect();
    let file = decode(file);
    for part in file.split(['/', '\\']) {
        match part {
            "" | "." => {}
            // Like browsers, it stays at the root.
            ".." => drop(parts.pop()),
            part => parts.push(part),
        }
    }
    Some((parts.join("/"), fragment))
}

/// Whether it starts like `http:` or `javascript:`.
fn has_scheme(reference: &str) -> bool {
    reference.split_once(':').is_some_and(|(scheme, _)| {
        scheme.starts_with(|c: char| c.is_ascii_alphabetic())
            && scheme
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, '+' | '-' | '.'))
    })
}

/// Turns `%20` into a space, and so on.
fn decode(text: &str) -> String {
    let bytes = text.as_bytes();
    let mut output = Vec::with_capacity(bytes.len());
    let digit = |at: usize| char::from(*bytes.get(at)?).to_digit(16);
    let mut at = 0;
    while at < bytes.len() {
        if bytes[at] == b'%'
            && let (Some(high), Some(low)) = (digit(at + 1), digit(at + 2))
        {
            output.push((high * 16 + low) as u8);
            at += 3;
        } else {
            output.push(bytes[at]);
            at += 1;
        }
    }
    String::from_utf8_lossy(&output).into_owned()
}

/// The same for names that differ only in capitals or in how accents are stored,
/// which many books mix.
pub(super) fn key(name: &str) -> String {
    name.nfc().flat_map(char::to_lowercase).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn follows_references() {
        let resolve = |reference| {
            resolve("OPS/text/a.xhtml", reference)
                .map(|(file, part)| (file, part.unwrap_or_default()))
        };
        let some = |file: &str, part: &str| Some((file.to_owned(), part.to_owned()));
        assert_eq!(resolve("b.xhtml#c1"), some("OPS/text/b.xhtml", "c1"));
        assert_eq!(resolve("#%C3%B1"), some("OPS/text/a.xhtml", "ñ"));
        assert_eq!(resolve("../img/a%20b.png?x"), some("OPS/img/a b.png", ""));
        assert_eq!(resolve("../../../../etc/passwd"), some("etc/passwd", ""));
        assert_eq!(resolve("/x/./y.css"), some("x/y.css", ""));
        assert_eq!(resolve("100%.png"), some("OPS/text/100%.png", ""));
        for outside in [
            "http://a.b/c",
            "file:///etc/passwd",
            "javascript:x",
            "//a.b/c",
        ] {
            assert_eq!(resolve(outside), None);
        }
    }

    #[test]
    fn compares_names() {
        assert_eq!(key("Capi\u{301}tulo.XHTML"), key("capítulo.xhtml"));
    }
}
