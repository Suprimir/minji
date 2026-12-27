// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

use std::{error, fmt, io};

/// Why a book could not be opened or a page could not be drawn.
#[derive(Debug)]
#[non_exhaustive]
pub enum Error {
    /// The file could not be read.
    Io(io::Error),
    /// The content is damaged or is not what it claims to be.
    Damaged(String),
    /// The content is protected with a password.
    Encrypted,
    /// The content goes over one of the limits that protect memory.
    TooLarge,
    /// The book has no page that Minji can draw.
    NoPages,
    /// The book has fewer pages than the one asked for.
    PageNotFound,
    /// The size or the letter asked for makes no sense.
    InvalidLayout,
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Io(error) => write!(f, "the file could not be read: {error}"),
            Self::Damaged(detail) => write!(f, "the content is damaged: {detail}"),
            Self::Encrypted => f.write_str("the content is protected with a password"),
            Self::TooLarge => f.write_str("the content is too large"),
            Self::NoPages => f.write_str("the book has no pages that can be drawn"),
            Self::PageNotFound => f.write_str("the book has no such page"),
            Self::InvalidLayout => f.write_str("the layout is not valid"),
        }
    }
}

impl error::Error for Error {
    fn source(&self) -> Option<&(dyn error::Error + 'static)> {
        match self {
            Self::Io(error) => Some(error),
            _ => None,
        }
    }
}

impl From<io::Error> for Error {
    /// Decoders report bad content as I/O errors too; keep the two apart.
    fn from(error: io::Error) -> Self {
        match error.kind() {
            io::ErrorKind::InvalidData
            | io::ErrorKind::InvalidInput
            | io::ErrorKind::UnexpectedEof => Self::Damaged(error.to_string()),
            _ => Self::Io(error),
        }
    }
}
