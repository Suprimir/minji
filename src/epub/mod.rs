// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

mod chapter;
mod css;
mod direction;
mod dom;
mod drawing;
mod emphasis;
mod fonts;
mod frames;
mod generated;
mod hyphens;
mod initials;
mod letters;
mod limits;
mod math;
mod package;
mod pages;
mod path;
mod protection;
mod references;
mod ruby;
mod tables;
mod text;
mod vertical;

use std::{
    collections::HashMap,
    fs::File,
    io::{BufReader, Read, Seek},
    path::Path,
};

pub use chapter::{EpubChapter, EpubLayout, EpubLink, EpubMark, EpubStyle, ReaderStyle};

use self::{chapter::Design, package::Package, protection::Method};
use crate::{Error, Image, archive::Archive, web_address, xml::Element};

/// The largest file of a book, once decompressed.
const MAX_FILE: u64 = 64 << 20;
/// The same for the files that describe the book.
const MAX_DESCRIPTION: u64 = 16 << 20;
/// More lines of contents than this are ignored.
const MAX_HEADINGS: usize = 50_000;

/// An open EPUB book. Its files are read only when asked for.
///
/// ```no_run
/// use minji::{Epub, EpubLayout, EpubTarget};
///
/// let mut book = Epub::open("book.epub")?;
/// for heading in book.contents() {
///     println!("{}{}", "  ".repeat(heading.level), heading.title);
/// }
/// let chapter = book.chapter(0, &EpubLayout::default())?;
/// for link in chapter.links() {
///     match book.link(0, &link.reference) {
///         Some(EpubTarget::Place(place)) => println!("to chapter {}", place.chapter),
///         Some(EpubTarget::Address(address)) => println!("to {address}"),
///         _ => {}
///     }
/// }
/// # Ok::<(), minji::Error>(())
/// ```
pub struct Epub<R> {
    archive: Archive<R>,
    /// The entry of each file, by the key of its name.
    files: HashMap<String, usize>,
    hidden: HashMap<String, Method>,
    identifiers: Vec<String>,
    info: EpubInfo,
    chapters: Vec<Chapter>,
    headings: Vec<EpubHeading>,
    covers: Vec<String>,
    page_size: Option<(f32, f32)>,
}

impl<R> std::fmt::Debug for Epub<R> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Epub")
            .field("info", &self.info)
            .field("chapters", &self.chapters.len())
            .finish_non_exhaustive()
    }
}

struct Chapter {
    path: String,
    key: String,
    main: bool,
    fixed: bool,
}

/// What the book says about itself.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
#[non_exhaustive]
pub struct EpubInfo {
    /// The main title.
    pub title: Option<String>,
    /// Several are separated by commas.
    pub author: Option<String>,
    /// As in `es` or `en-US`.
    pub language: Option<String>,
    /// Whether pages go from right to left, as in Arabic or manga.
    pub right_to_left: bool,
    /// Whether each chapter is a page with a fixed design, as in books of
    /// pictures. Some chapters can be different: see [`EpubChapter::is_fixed`].
    pub fixed_layout: bool,
}

/// A place in the book.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct EpubPlace {
    /// Counts from zero.
    pub chapter: usize,
    /// The `id` of an element of the chapter. Without it, the start.
    pub part: Option<String>,
}

/// A line of the contents of the book.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct EpubHeading {
    /// The text of the line.
    pub title: String,
    /// Zero for the main ones, one for those inside them, and so on.
    pub level: usize,
    /// Nothing if it does not say where it goes, or goes out of the book.
    pub place: Option<EpubPlace>,
}

/// Where a link goes.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum EpubTarget {
    /// Another place of the book.
    Place(EpubPlace),
    /// An `http`, `https` or `mailto` address, as the book has it. Do not open it
    /// without asking: it can be misleading.
    Address(String),
}

impl Epub<BufReader<File>> {
    /// Opens a book from its file.
    pub fn open(path: impl AsRef<Path>) -> Result<Self, Error> {
        Self::new(BufReader::new(File::open(path)?))
    }
}

impl<R: Read + Seek> Epub<R> {
    /// Reads the description of the book, but none of its chapters.
    ///
    /// A book with DRM gives [`Error::Encrypted`].
    pub fn new(reader: R) -> Result<Self, Error> {
        let mut archive = Archive::new(reader)?;
        let names = archive.names()?;
        let mut files = HashMap::new();
        for (name, entry) in &names {
            files.entry(path::key(name)).or_insert(*entry);
        }
        let mut book = Self {
            archive,
            files,
            hidden: HashMap::new(),
            identifiers: Vec::new(),
            info: EpubInfo::default(),
            chapters: Vec::new(),
            headings: Vec::new(),
            covers: Vec::new(),
            page_size: None,
        };
        if let Ok(xml) = book.describe("META-INF/encryption.xml") {
            book.hidden = protection::methods(&xml);
        }
        let base = book.find_package(&names)?;
        let mut package = Package::parse(&book.describe(&base)?, &base);
        // Where Apple looked for it before EPUB 3.
        if let Ok(xml) = book.describe("META-INF/com.apple.ibooks.display-options.xml") {
            package.info.fixed_layout |= xml.descendants().any(|option| {
                option.attribute("name") == Some("fixed-layout") && option.text().trim() == "true"
            });
        }
        for part in &package.spine {
            let path = &package.items[part.item];
            let key = path::key(path);
            // The other chapters can still be read.
            if !book.files.contains_key(&key) {
                continue;
            }
            if book.hidden.get(&key) == Some(&Method::Unknown) {
                return Err(Error::Encrypted);
            }
            book.chapters.push(Chapter {
                path: path.clone(),
                key,
                main: part.main,
                fixed: part.fixed.unwrap_or(package.info.fixed_layout),
            });
        }
        if book.chapters.is_empty() {
            return Err(Error::NoPages);
        }
        book.read_contents(&package);
        book.info = package.info;
        book.identifiers = package.identifiers;
        book.covers = package.covers;
        book.page_size = package.page_size;
        Ok(book)
    }

    /// The file that describes the book. A few books do not say which it is.
    fn find_package(&mut self, names: &[(String, usize)]) -> Result<String, Error> {
        let declared = self
            .describe("META-INF/container.xml")
            .ok()
            .and_then(|xml| {
                let file = xml.find("rootfile")?.attribute("full-path")?;
                Some(path::resolve("", file)?.0)
            })
            .filter(|path| self.files.contains_key(&path::key(path)));
        declared
            .or_else(|| {
                names
                    .iter()
                    .map(|(name, _)| name)
                    .find(|name| name.to_lowercase().ends_with(".opf"))
                    .cloned()
            })
            .ok_or_else(|| Error::Damaged("the book has no package file".into()))
    }

    fn describe(&mut self, path: &str) -> Result<Element, Error> {
        self.read(path, MAX_DESCRIPTION)
            .map(|bytes| Element::parse(&bytes))
    }

    /// The contents are optional: bad ones must not hide the book.
    fn read_contents(&mut self, package: &Package) {
        let mut entries = Vec::new();
        for (item, read) in [
            (
                package.navigation,
                package::read_navigation as fn(&Element, &str) -> _,
            ),
            (package.ncx, package::read_ncx),
        ] {
            if entries.is_empty()
                && let Some(item) = item
            {
                let path = &package.items[item];
                if let Ok(xml) = self.describe(path) {
                    entries = read(&xml, path);
                }
            }
        }
        let chapters = self.chapters_by_key();
        self.headings = entries
            .into_iter()
            .take(MAX_HEADINGS)
            .map(|entry| EpubHeading {
                title: entry.title,
                level: entry.level,
                place: entry.target.and_then(|(path, part)| {
                    let chapter = *chapters.get(path::key(&path).as_str())?;
                    Some(EpubPlace { chapter, part })
                }),
            })
            .collect();
    }

    fn chapters_by_key(&self) -> HashMap<&str, usize> {
        // If a chapter is twice, the first one wins.
        let all = self.chapters.iter().enumerate().rev();
        all.map(|(at, chapter)| (chapter.key.as_str(), at))
            .collect()
    }

    fn read(&mut self, path: &str, limit: u64) -> Result<Vec<u8>, Error> {
        let key = path::key(path);
        let entry = *self
            .files
            .get(&key)
            .ok_or_else(|| Error::Damaged(format!("the book does not have {path:?}")))?;
        let mut bytes = self.archive.read(entry, limit)?;
        if let Some(&method) = self.hidden.get(&key) {
            protection::reveal(&mut bytes, method, &self.identifiers).ok_or(Error::Encrypted)?;
        }
        Ok(bytes)
    }

    /// What the book says about itself.
    pub fn info(&self) -> &EpubInfo {
        &self.info
    }

    /// Always one or more.
    pub fn chapter_count(&self) -> usize {
        self.chapters.len()
    }

    /// The name of the file of a chapter inside the book. Chapters count from zero.
    pub fn chapter_name(&self, chapter: usize) -> Option<&str> {
        Some(&self.chapters.get(chapter)?.path)
    }

    /// Whether a chapter is read in order with the others. Notes and answers can be
    /// apart: they are reached only from a link.
    pub fn is_main_chapter(&self, chapter: usize) -> bool {
        self.chapters
            .get(chapter)
            .is_some_and(|chapter| chapter.main)
    }

    /// The contents that the book offers to move around it, in order. Empty if it
    /// has none.
    pub fn contents(&self) -> &[EpubHeading] {
        &self.headings
    }

    /// Finds where a link of a chapter goes. Nothing if it goes to a file that is
    /// not a chapter, to a program or to a script.
    pub fn link(&self, chapter: usize, reference: &str) -> Option<EpubTarget> {
        if let Some(address) = web_address(reference) {
            return Some(EpubTarget::Address(address));
        }
        let (path, part) = path::resolve(&self.chapters.get(chapter)?.path, reference)?;
        let key = path::key(&path);
        let same = |chapter: &Chapter| chapter.key == key;
        let chapter = if same(&self.chapters[chapter]) {
            chapter
        } else {
            self.chapters.iter().position(same)?
        };
        Some(EpubTarget::Place(EpubPlace { chapter, part }))
    }

    /// Reads a chapter and places its text and pictures.
    ///
    /// What the chapter asks for from outside of the book is ignored.
    pub fn chapter(&mut self, chapter: usize, layout: &EpubLayout) -> Result<EpubChapter, Error> {
        let chapter = self.chapters.get(chapter).ok_or(Error::PageNotFound)?;
        let path = chapter.path.clone();
        let design = if chapter.fixed {
            Design::Fixed(self.page_size)
        } else {
            Design::Free
        };
        let bytes = self.read(&path, limits::MAX_CHAPTER)?;
        let language = self.info.language.clone();
        EpubChapter::new(&path, &bytes, design, language.as_deref(), layout, |file| {
            self.read(file, MAX_FILE)
        })
    }

    /// The picture of the cover, or nothing if the book does not say which it is.
    pub fn cover(&mut self) -> Result<Option<Image>, Error> {
        let mut problem = None;
        for path in self.covers.clone() {
            match self.picture(&path) {
                Ok(Some(image)) => return Ok(Some(image)),
                Ok(None) => {}
                Err(error) => problem = problem.or(Some(error)),
            }
        }
        // Many books without a declared cover start with a page that only has it.
        let first = self.chapters[0].path.clone();
        if let Ok(Some(image)) = self.picture(&first) {
            return Ok(Some(image));
        }
        problem.map_or(Ok(None), Err)
    }

    /// Draws a picture, or the only one of a page without text.
    fn picture(&mut self, path: &str) -> Result<Option<Image>, Error> {
        let bytes = self.read(path, MAX_FILE)?;
        let is_page = [".xhtml", ".html", ".htm", ".xml", ".svg"]
            .iter()
            .any(|end| path.to_lowercase().ends_with(end));
        if !is_page {
            return Image::decode(&bytes).map(Some);
        }
        let xml = Element::parse(&bytes);
        let page = xml.find("body").unwrap_or(&xml);
        let mut pictures = page.descendants().filter_map(|element| {
            let source = match element.name.as_str() {
                "img" => element.attribute("src"),
                "image" => element.attribute("href"),
                _ => None,
            }?;
            Some(path::resolve(path, source)?.0)
        });
        let picture = pictures.next();
        if pictures.next().is_some() || !page.text().trim().is_empty() {
            return Ok(None);
        }
        match picture {
            Some(picture) => Image::decode(&self.read(&picture, MAX_FILE)?).map(Some),
            None => Ok(None),
        }
    }
}
