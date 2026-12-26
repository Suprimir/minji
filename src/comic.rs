// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

use std::{
    cmp::Ordering,
    fs::File,
    io::{BufReader, Read, Seek},
    path::Path,
};

use quick_xml::{Reader, events::Event};
use zip::{ZipArchive, result::ZipError};

use crate::{Error, Image};

const MAX_ENTRIES: usize = 20_000;
const MAX_PAGE_BYTES: u64 = 64 << 20;
const MAX_INFO_BYTES: u64 = 1 << 20;
/// The longest title or author kept, in characters.
const MAX_FIELD: usize = 512;

/// An open CBZ comic. Pages are read from the file only when asked for.
pub struct Comic<R> {
    archive: ZipArchive<R>,
    pages: Vec<Page>,
    info: ComicInfo,
}

struct Page {
    name: String,
    entry: usize,
}

/// What the comic says about itself in its `ComicInfo.xml`, if it has one.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
#[non_exhaustive]
pub struct ComicInfo {
    pub title: Option<String>,
    pub author: Option<String>,
    /// Whether pages go from right to left, as in manga.
    pub right_to_left: bool,
}

impl Comic<BufReader<File>> {
    pub fn open(path: impl AsRef<Path>) -> Result<Self, Error> {
        Self::new(BufReader::new(File::open(path)?))
    }
}

impl<R: Read + Seek> Comic<R> {
    /// Lists the pages in reading order, without decoding any of them.
    pub fn new(reader: R) -> Result<Self, Error> {
        let mut archive = ZipArchive::new(reader)?;
        if archive.len() > MAX_ENTRIES {
            return Err(Error::TooLarge);
        }
        let mut pages = Vec::new();
        let mut info_entry = None;
        for entry in 0..archive.len() {
            let file = archive.by_index_data(entry)?;
            if !file.is_file() {
                continue;
            }
            // Many programs store UTF-8 names without marking them as such.
            let name = match std::str::from_utf8(file.name_raw()) {
                Ok(name) => name.to_owned(),
                Err(_) => file.name()?.into_owned(),
            }
            .replace('\\', "/");
            let base = name.rsplit('/').next().unwrap_or_default();
            if base.starts_with('.') || name.starts_with("__MACOSX/") {
                continue;
            }
            if base.eq_ignore_ascii_case("ComicInfo.xml") {
                info_entry = info_entry.or(Some(entry));
            } else if is_image(base) {
                pages.push(Page { name, entry });
            }
        }
        if pages.is_empty() {
            return Err(Error::NoPages);
        }
        pages.sort_by(|a, b| reading_order(&a.name, &b.name));
        // The information is optional: a bad one must not hide the comic.
        let info = info_entry
            .and_then(|entry| read_entry(&mut archive, entry, MAX_INFO_BYTES).ok())
            .map(|xml| ComicInfo::parse(&String::from_utf8_lossy(&xml)))
            .unwrap_or_default();
        Ok(Self {
            archive,
            pages,
            info,
        })
    }

    pub fn info(&self) -> &ComicInfo {
        &self.info
    }

    /// Always one or more.
    pub fn page_count(&self) -> usize {
        self.pages.len()
    }

    /// The name of a page inside the archive. Pages count from zero.
    pub fn page_name(&self, page: usize) -> Option<&str> {
        self.pages.get(page).map(|page| page.name.as_str())
    }

    /// Draws a page at its original size. Page zero is the cover.
    ///
    /// An error affects only this page; the others can still be drawn.
    pub fn page(&mut self, page: usize) -> Result<Image, Error> {
        let entry = self.pages.get(page).ok_or(Error::PageNotFound)?.entry;
        Image::decode(&read_entry(&mut self.archive, entry, MAX_PAGE_BYTES)?)
    }
}

/// Reads a whole entry; the archive checks its CRC when it ends.
fn read_entry<R: Read + Seek>(
    archive: &mut ZipArchive<R>,
    entry: usize,
    limit: u64,
) -> Result<Vec<u8>, Error> {
    if archive.by_index_data(entry)?.encrypted() {
        return Err(Error::Encrypted);
    }
    let file = archive.by_index(entry)?;
    // The declared size may be false, so it only serves to fail early.
    if file.size() > limit {
        return Err(Error::TooLarge);
    }
    let mut bytes = Vec::new();
    file.take(limit + 1).read_to_end(&mut bytes)?;
    if bytes.len() as u64 > limit {
        return Err(Error::TooLarge);
    }
    Ok(bytes)
}

fn is_image(name: &str) -> bool {
    name.rsplit_once('.').is_some_and(|(_, extension)| {
        ["png", "jpg", "jpeg", "webp", "gif"]
            .iter()
            .any(|known| extension.eq_ignore_ascii_case(known))
    })
}

/// Compares folder by folder, with numbers by value: 2 goes before 10.
fn reading_order(a: &str, b: &str) -> Ordering {
    fn parts(name: &str) -> impl Iterator<Item = &str> {
        // Without the extension, "page.png" goes before "page 2.png".
        name.rsplit_once('.')
            .map_or(name, |(stem, _)| stem)
            .split('/')
    }
    let (mut left, mut right) = (parts(a), parts(b));
    loop {
        let order = match (left.next(), right.next()) {
            (Some(left), Some(right)) => natural_order(left, right),
            (None, None) => return a.cmp(b),
            (left, right) => left.is_some().cmp(&right.is_some()),
        };
        if order.is_ne() {
            return order;
        }
    }
}

fn natural_order(mut a: &str, mut b: &str) -> Ordering {
    loop {
        let (Some(left), Some(right)) = (a.chars().next(), b.chars().next()) else {
            return a.len().cmp(&b.len());
        };
        let order = if left.is_ascii_digit() && right.is_ascii_digit() {
            let (left, right) = (take_number(&mut a), take_number(&mut b));
            left.len().cmp(&right.len()).then(left.cmp(right))
        } else {
            a = &a[left.len_utf8()..];
            b = &b[right.len_utf8()..];
            left.to_lowercase().cmp(right.to_lowercase())
        };
        if order.is_ne() {
            return order;
        }
    }
}

/// Removes the digits at the start of `text` and returns them without zeros on
/// the left, so that a longer number is always a larger one.
fn take_number<'a>(text: &mut &'a str) -> &'a str {
    let end = text
        .find(|c: char| !c.is_ascii_digit())
        .unwrap_or(text.len());
    let (number, rest) = text.split_at(end);
    *text = rest;
    number.trim_start_matches('0')
}

impl ComicInfo {
    /// Keeps whatever was understood before the first error.
    fn parse(xml: &str) -> Self {
        let mut info = Self::default();
        let mut reader = Reader::from_str(xml.trim_start_matches('\u{feff}'));
        let mut path: Vec<String> = Vec::new();
        let mut text = String::new();
        while let Ok(event) = reader.read_event() {
            match event {
                Event::Start(tag) => {
                    path.push(tag.local_name().as_ref().to_owned());
                    text.clear();
                }
                Event::Text(part) => text.push_str(&part),
                Event::CData(part) => text.push_str(&part),
                Event::GeneralRef(entity) => match entity.resolve_char_ref() {
                    Ok(Some(character)) => text.push(character),
                    _ => text.push_str(match &*entity {
                        "amp" => "&",
                        "lt" => "<",
                        "gt" => ">",
                        "quot" => "\"",
                        "apos" => "'",
                        _ => "",
                    }),
                },
                Event::End(_) => {
                    if let [root, field] = path.as_slice()
                        && root == "ComicInfo"
                    {
                        info.set(field, &text);
                    }
                    path.pop();
                    text.clear();
                }
                Event::Eof => break,
                _ => {}
            }
        }
        info
    }

    fn set(&mut self, field: &str, text: &str) {
        let words: Vec<_> = text.split_whitespace().collect();
        let value: String = words.join(" ").chars().take(MAX_FIELD).collect();
        match field {
            "Title" => self.title = Some(value).filter(|value| !value.is_empty()),
            "Writer" => self.author = Some(value).filter(|value| !value.is_empty()),
            "Manga" => self.right_to_left = value.eq_ignore_ascii_case("YesAndRightToLeft"),
            _ => {}
        }
    }
}

impl From<ZipError> for Error {
    fn from(error: ZipError) -> Self {
        match error {
            ZipError::Io(error) => error.into(),
            error => Self::Damaged(error.to_string()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sorts_pages_as_a_reader_expects() {
        let expected = [
            "cover.jpg",
            "Vol 1/page.png",
            "Vol 1/page 2.png",
            "vol 1/Page 010.png",
            "Vol 1/page 10b.png",
            "Vol 1 extra/page 1.png",
            "Vol 2/page 1.png",
            "Vol 10/page 1.png",
            "Vol 10/page 99999999999999999999998.png",
            "Vol 10/page 99999999999999999999999.png",
            "Vol 10/ñandú.png",
        ];
        let mut names = expected;
        names.reverse();
        names.sort_by(|a, b| reading_order(a, b));
        assert_eq!(names, expected);
    }

    #[test]
    fn reads_the_information() {
        let info = ComicInfo::parse(
            "\u{feff}<?xml version=\"1.0\"?><ComicInfo><Title> Luz &amp;\n sombra &#233;</Title>\
             <Writer><![CDATA[Ana <3]]></Writer><Manga>YesAndRightToLeft</Manga>\
             <Pages><Page><Title>No</Title></Page></Pages></ComicInfo>",
        );
        assert_eq!(info.title.as_deref(), Some("Luz & sombra é"));
        assert_eq!(info.author.as_deref(), Some("Ana <3"));
        assert!(info.right_to_left);
    }

    #[test]
    fn ignores_other_or_broken_information() {
        let other = ComicInfo::parse("<Book><Title>No</Title></Book>");
        assert_eq!(other, ComicInfo::default());
        let cut = ComicInfo::parse("<ComicInfo><Title>Yes</Title><Writer>A</Wri");
        assert_eq!(cut.title.as_deref(), Some("Yes"));
        assert_eq!(cut.author, None);
    }
}
