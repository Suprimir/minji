// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

use std::{
    cmp::Ordering,
    fs::File,
    io::{BufReader, Read, Seek, SeekFrom},
    path::Path,
};

use crate::{
    Area, Error, Image, archive::Archive, clean_text, image::Pixels, rar::Rar, xml::Element,
};

const MAX_PAGE_BYTES: u64 = 64 << 20;
/// Where almost every picture has already said its size.
const HEADER_BYTES: u64 = 16 << 10;
const MAX_INFO_BYTES: u64 = 1 << 20;

/// An open CBZ or CBR comic. Pages are read from the file only when asked for.
///
/// ```no_run
/// let mut comic = minji::Comic::open("comic.cbz")?;
/// // Decoded once, to draw it in several sizes.
/// let cover = comic.load(0)?;
/// let small = cover.draw(200, 200 * cover.height() / cover.width())?;
/// small.write_png(std::fs::File::create("small.png")?)?;
/// # Ok::<(), minji::Error>(())
/// ```
pub struct Comic<R> {
    files: Files<R>,
    pages: Vec<Page>,
    info: ComicInfo,
}

impl<R> std::fmt::Debug for Comic<R> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Comic")
            .field("info", &self.info)
            .field("pages", &self.pages.len())
            .finish_non_exhaustive()
    }
}

/// The content says which one it is, as the extension is often wrong.
enum Files<R> {
    Zip(Archive<R>),
    // It is much larger.
    Rar(Box<Rar>),
}

impl<R: Read + Seek> Files<R> {
    fn new(mut reader: R) -> Result<Self, Error>
    where
        R: Send + 'static,
    {
        let mut start = Vec::new();
        reader.seek(SeekFrom::Start(0))?;
        let count = Rar::SIGNATURE.len() as u64;
        reader.by_ref().take(count).read_to_end(&mut start)?;
        reader.seek(SeekFrom::Start(0))?;
        if start == Rar::SIGNATURE {
            Rar::new(reader).map(|rar| Self::Rar(Box::new(rar)))
        } else {
            Archive::new(reader).map(Self::Zip)
        }
    }

    fn names(&mut self) -> Result<Vec<(String, usize)>, Error> {
        match self {
            Self::Zip(zip) => zip.names(),
            Self::Rar(rar) => Ok(rar.names()),
        }
    }

    fn start(&mut self, entry: usize, count: u64) -> Result<Vec<u8>, Error> {
        match self {
            Self::Zip(zip) => zip.start(entry, count),
            Self::Rar(rar) => rar.start(entry, count),
        }
    }

    fn read(&mut self, entry: usize, limit: u64) -> Result<Vec<u8>, Error> {
        match self {
            Self::Zip(zip) => zip.read(entry, limit),
            Self::Rar(rar) => rar.read(entry, limit),
        }
    }
}

struct Page {
    name: String,
    entry: usize,
}

/// What the comic says about itself in its `ComicInfo.xml`, if it has one.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
#[non_exhaustive]
pub struct ComicInfo {
    /// The title of this number, without that of the series.
    pub title: Option<String>,
    /// Who wrote it.
    pub author: Option<String>,
    /// Whether pages go from right to left, as in manga.
    pub right_to_left: bool,
}

impl Comic<BufReader<File>> {
    /// Opens a comic from its file.
    pub fn open(path: impl AsRef<Path>) -> Result<Self, Error> {
        Self::new(BufReader::new(File::open(path)?))
    }
}

impl<R: Read + Seek> Comic<R> {
    /// Lists the pages in reading order, without decoding any of them.
    pub fn new(reader: R) -> Result<Self, Error>
    where
        R: Send + 'static,
    {
        let mut files = Files::new(reader)?;
        let mut pages = Vec::new();
        let mut info_entry = None;
        for (name, entry) in files.names()? {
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
            .and_then(|entry| files.read(entry, MAX_INFO_BYTES).ok())
            .map(|xml| ComicInfo::parse(&xml))
            .unwrap_or_default();
        Ok(Self { files, pages, info })
    }

    /// What the comic says about itself.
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

    /// The width and the height of a page, in pixels. It does not decode the page, so
    /// it takes much less, but a damaged one can still say its size.
    pub fn page_size(&mut self, page: usize) -> Result<(u32, u32), Error> {
        let entry = self.pages.get(page).ok_or(Error::PageNotFound)?.entry;
        let start = self.files.start(entry, HEADER_BYTES)?;
        // A photograph can have a lot of information before.
        Pixels::size(&start).or_else(|_| Pixels::size(&self.read(page)?))
    }

    /// The file of a page as it is in the comic: a PNG, JPEG, WebP or GIF, if it is not
    /// damaged.
    pub fn page_file(&mut self, page: usize) -> Result<Vec<u8>, Error> {
        self.read(page)
    }

    /// Draws a page at its original size. Page zero is the cover.
    ///
    /// An error affects only this page; the others can still be drawn.
    pub fn page(&mut self, page: usize) -> Result<Image, Error> {
        Image::decode(&self.read(page)?)
    }

    /// Decodes a page to draw it later in one or more sizes. Page zero is the cover.
    ///
    /// An error affects only this page; the others can still be drawn.
    pub fn load(&mut self, page: usize) -> Result<ComicPage, Error> {
        Pixels::decode(&self.read(page)?).map(ComicPage)
    }

    fn read(&mut self, page: usize) -> Result<Vec<u8>, Error> {
        let entry = self.pages.get(page).ok_or(Error::PageNotFound)?.entry;
        self.files.read(entry, MAX_PAGE_BYTES)
    }
}

/// A decoded page. In gray it takes a byte for each pixel, so keeping some is cheap.
pub struct ComicPage(Pixels);

impl ComicPage {
    /// In pixels, as in the file.
    pub fn width(&self) -> u32 {
        self.0.width
    }

    /// In pixels, as in the file.
    pub fn height(&self) -> u32 {
        self.0.height
    }

    /// The page at its original size.
    pub fn image(&self) -> Image {
        self.0.to_image()
    }

    /// The whole page with another size.
    pub fn draw(&self, width: u32, height: u32) -> Result<Image, Error> {
        let area = Area {
            x: 0,
            y: 0,
            width,
            height,
        };
        self.0.draw(width, height, area)
    }

    /// Only a part of what [`draw`](Self::draw) gives, which takes less. The parts fit
    /// together without a seam.
    pub fn draw_area(&self, width: u32, height: u32, area: Area) -> Result<Image, Error> {
        self.0.draw(width, height, area)
    }
}

impl std::fmt::Debug for ComicPage {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "ComicPage({}x{})", self.width(), self.height())
    }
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
    fn parse(xml: &[u8]) -> Self {
        let xml = Element::parse(xml);
        let field = |name| {
            let field = xml.child("ComicInfo")?.child(name)?;
            clean_text(&field.text())
        };
        Self {
            title: field("Title"),
            author: field("Writer"),
            right_to_left: field("Manga")
                .is_some_and(|manga| manga.eq_ignore_ascii_case("YesAndRightToLeft")),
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
             <Pages><Page><Title>No</Title></Page></Pages></ComicInfo>"
                .as_bytes(),
        );
        assert_eq!(info.title.as_deref(), Some("Luz & sombra é"));
        assert_eq!(info.author.as_deref(), Some("Ana <3"));
        assert!(info.right_to_left);
    }

    #[test]
    fn ignores_other_or_broken_information() {
        let other = ComicInfo::parse(b"<Book><Title>No</Title></Book>");
        assert_eq!(other, ComicInfo::default());
        let cut = ComicInfo::parse(b"<ComicInfo><Title>Yes</Title><Writer>A</Wri");
        assert_eq!(cut.title.as_deref(), Some("Yes"));
        assert_eq!(cut.author.as_deref(), Some("A"));
    }
}
