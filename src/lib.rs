// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! An engine that opens and draws PDF, EPUB and comic files.
//!
//! There is a type for each kind of file: [`Pdf`], [`Epub`] and [`Comic`]. All of them
//! draw an [`Image`], and [`Format::detect`] says which one a file needs.
//!
//! Pages and chapters count from zero. Places in a text are in bytes, as in any `&str`.
//! Drawing a missing page returns [`Error::PageNotFound`].
//!
//! A damaged file can take too much time or memory. Open those that you do not trust in
//! a separate process with limits.
//!
//! ```no_run
//! let mut comic = minji::Comic::open("comic.cbz")?;
//! let cover = comic.page(0)?;
//! println!("{} pages, cover {}x{}", comic.page_count(), cover.width(), cover.height());
//!
//! let document = minji::Pdf::open("document.pdf")?;
//! // At twice its size: 144 pixels for each inch.
//! let page = document.page(0, 2.0)?;
//! let text = document.text(0)?;
//! for found in text.find("minji") {
//!     println!("{:?}", text.bounds(found));
//! }
//! # Ok::<(), minji::Error>(())
//! ```

#![warn(missing_docs)]

mod archive;
mod comic;
mod epub;
mod error;
mod fonts;
mod image;
mod pdf;
mod rar;
mod resize;
mod search;
mod webp;
mod xml;

pub use comic::{Comic, ComicInfo, ComicPage};
pub use epub::{
    Epub, EpubChapter, EpubHeading, EpubInfo, EpubLayout, EpubLink, EpubMark, EpubPlace, EpubStyle,
    EpubTarget, ReaderStyle,
};
pub use error::Error;
pub use image::Image;
pub use pdf::{Area, Heading, Link, PageText, Pdf, PdfInfo, Place, Rect, Target, Word};

/// How far into a file the PDF header may start.
const PDF_HEADER_SEARCH: usize = 1024;

/// The container a file uses, judged by its content rather than its name.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum Format {
    /// A PDF document.
    Pdf,
    /// An EPUB book.
    Epub,
    /// A ZIP archive without the EPUB marker, such as a CBZ comic.
    Zip,
    /// A RAR archive, such as a CBR comic.
    Rar,
}

impl Format {
    /// Recognizes a file from its first bytes; 1 KiB or more is enough.
    ///
    /// An EPUB that does not store its `mimetype` entry first, as the
    /// specification requires, is reported as [`Format::Zip`].
    pub fn detect(head: &[u8]) -> Option<Self> {
        if head.starts_with(b"PK\x03\x04") {
            let epub = head
                .get(30..)
                .is_some_and(|name| name.starts_with(b"mimetypeapplication/epub+zip"));
            return Some(if epub { Self::Epub } else { Self::Zip });
        }
        if head.starts_with(b"Rar!\x1a\x07") {
            return Some(Self::Rar);
        }
        head[..head.len().min(PDF_HEADER_SEARCH)]
            .windows(5)
            .any(|bytes| bytes == b"%PDF-")
            .then_some(Self::Pdf)
    }
}

/// The longest title or author kept, in characters.
const MAX_FIELD: usize = 512;

/// A title or an author in one line, or nothing if there is no text.
fn clean_text(text: &str) -> Option<String> {
    let words: Vec<_> = text
        .split(|c: char| c.is_whitespace() || c.is_control())
        .filter(|word| !word.is_empty())
        .collect();
    let text: String = words.join(" ").chars().take(MAX_FIELD).collect();
    (!text.is_empty()).then_some(text)
}

/// The longest web address, in bytes.
const MAX_ADDRESS: usize = 8192;

/// The address if it is of a kind that can be offered to whoever reads.
fn web_address(text: &str) -> Option<String> {
    let address = text.trim();
    let (scheme, _) = address.split_once(':')?;
    let known = ["http", "https", "mailto"]
        .iter()
        .any(|known| scheme.eq_ignore_ascii_case(known));
    let clean = !address.chars().any(|c| c.is_control() || c.is_whitespace());
    (known && clean && address.len() <= MAX_ADDRESS).then(|| address.to_owned())
}

/// The examples of the README, to know that they work.
#[cfg(doctest)]
#[doc = include_str!("../README.md")]
struct Readme;

#[cfg(test)]
mod tests {
    use super::*;

    fn zip(first_entry: &[u8]) -> Vec<u8> {
        let mut file = b"PK\x03\x04".to_vec();
        file.resize(30, 0);
        file.extend(first_entry);
        file
    }

    #[test]
    fn recognizes_each_container() {
        assert_eq!(Format::detect(b"%PDF-1.7\n"), Some(Format::Pdf));
        assert_eq!(Format::detect(b"junk\n%PDF-1.4"), Some(Format::Pdf));
        assert_eq!(Format::detect(b"Rar!\x1a\x07\x01\x00"), Some(Format::Rar));
        assert_eq!(Format::detect(&zip(b"001.png")), Some(Format::Zip));
        assert_eq!(
            Format::detect(&zip(b"mimetypeapplication/epub+zip")),
            Some(Format::Epub)
        );
    }

    #[test]
    fn rejects_other_and_truncated_files() {
        for bytes in [&b""[..], b"PK", b"%PDF", b"Rar!", b"plain text"] {
            assert_eq!(Format::detect(bytes), None);
        }
        assert_eq!(Format::detect(b"PK\x03\x04"), Some(Format::Zip));
    }
}
