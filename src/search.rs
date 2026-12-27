// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! Finds words in a text as a person would.

use std::ops::Range;

use unicode_normalization::UnicodeNormalization;

/// Every place where `query` is. It ignores capital letters, accents, line breaks and
/// the hyphens that cut a word at the end of a line.
pub(crate) fn find(text: &str, query: &str) -> Vec<Range<usize>> {
    let keep_hyphens = query.chars().any(|c| fold_dash(c) == '-');
    let query = Folded::new(query.trim(), true).text;
    if query.is_empty() {
        return Vec::new();
    }
    let page = Folded::new(text, keep_hyphens);
    page.text
        .match_indices(&query)
        .map(|(start, found)| page.origin(start).start..page.origin(start + found.len() - 1).end)
        .collect()
}

/// Text prepared to search in it, and where each part comes from.
struct Folded {
    text: String,
    /// The start of each part here and its range in the original.
    origins: Vec<(usize, Range<usize>)>,
}

impl Folded {
    fn new(original: &str, keep_hyphens: bool) -> Self {
        let mut folded = Self {
            text: String::with_capacity(original.len()),
            origins: Vec::with_capacity(original.len()),
        };
        let mut last = ' ';
        let mut letters = original.char_indices().peekable();
        while let Some((start, c)) = letters.next() {
            if c.is_whitespace() {
                let next = letters.peek().map_or(' ', |&(_, next)| next);
                // A line of Chinese or Japanese ends without a space.
                if !next.is_whitespace() && !(is_cjk(last) && is_cjk(next)) {
                    folded.push(' ', start..start + c.len_utf8());
                }
                continue;
            }
            let c = fold_dash(c);
            let end = letters.peek().map_or(original.len(), |&(next, _)| next);
            if c == '-' && last.is_alphabetic() && letters.next_if(|&(_, c)| c == '\n').is_some() {
                if keep_hyphens {
                    folded.push(c, start..end);
                }
                continue;
            }
            last = c;
            for part in std::iter::once(c).nfkd().flat_map(char::to_lowercase) {
                let part = match part {
                    '\u{300}'..='\u{36f}' => continue,
                    '‘' | '’' | '´' => '\'',
                    '“' | '”' => '"',
                    'ς' => 'σ',
                    other => other,
                };
                folded.push(part, start..end);
            }
        }
        folded
    }

    fn push(&mut self, c: char, origin: Range<usize>) {
        self.origins.push((self.text.len(), origin));
        self.text.push(c);
    }

    fn origin(&self, at: usize) -> Range<usize> {
        let after = self.origins.partition_point(|(start, _)| *start <= at);
        self.origins[after - 1].1.clone()
    }
}

fn fold_dash(c: char) -> char {
    match c {
        '\u{ad}' | '\u{2010}'..='\u{2015}' | '−' => '-',
        other => other,
    }
}

/// Chinese characters, Japanese syllables and their punctuation, which are
/// written without spaces. Korean uses them.
pub(crate) fn is_cjk(c: char) -> bool {
    matches!(c, '\u{3000}'..='\u{30ff}' | '\u{3400}'..='\u{9fff}' | '\u{f900}'..='\u{faff}'
        | '\u{ff00}'..='\u{ffef}' | '\u{20000}'..='\u{3ffff}')
}
