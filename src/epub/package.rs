// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! The file that describes the book, and its contents.

use std::collections::HashMap;

use super::path;
use crate::{EpubInfo, clean_text, xml::Element};

/// Books have a few titles, authors and identifiers. More are ignored.
const MAX_VALUES: usize = 50;

/// What the package file says, with every path from the root of the book.
#[derive(Debug, Default)]
pub(super) struct Package {
    pub(super) info: EpubInfo,
    /// The main one goes first.
    pub(super) identifiers: Vec<String>,
    /// The paths of the files.
    pub(super) items: Vec<String>,
    /// The place in `items` of each identifier.
    ids: HashMap<String, usize>,
    /// The parts in reading order.
    pub(super) spine: Vec<Part>,
    /// The size of the pages with a fixed design that do not say it.
    pub(super) page_size: Option<(f32, f32)>,
    /// The contents of EPUB 3 and of EPUB 2.
    pub(super) navigation: Option<usize>,
    pub(super) ncx: Option<usize>,
    /// The places where the cover can be, the best first.
    pub(super) covers: Vec<String>,
}

#[derive(Debug)]
pub(super) struct Part {
    /// A place in `items`.
    pub(super) item: usize,
    /// It is read in order with the others.
    pub(super) main: bool,
    /// It is one page with a fixed design, if it says something about it.
    pub(super) fixed: Option<bool>,
}

/// An entry of the contents, before knowing its chapter.
#[derive(Debug, PartialEq)]
pub(super) struct Entry {
    pub(super) title: String,
    pub(super) level: usize,
    pub(super) target: Option<(String, Option<String>)>,
}

impl Package {
    pub(super) fn parse(xml: &Element, base: &str) -> Self {
        let mut package = Self::default();
        let Some(root) = xml.find("package") else {
            return package;
        };
        let mut navigation = None;
        let mut cover = None;
        for item in elements(root, "manifest", "item") {
            let (Some(id), Some(href)) = (item.attribute("id"), item.attribute("href")) else {
                continue;
            };
            let Some((path, _)) = path::resolve(base, href) else {
                continue;
            };
            let at = package.items.len();
            if item.has("properties", "nav") {
                navigation = navigation.or(Some(at));
            }
            if item.has("properties", "cover-image") {
                cover = cover.or(Some(path.clone()));
            }
            if item.attribute("media-type") == Some("application/x-dtbncx+xml") {
                package.ncx = package.ncx.or(Some(at));
            }
            package.items.push(path);
            package.ids.entry(id.to_owned()).or_insert(at);
        }
        package.navigation = navigation;
        package.covers.extend(cover);

        let spine = root.child("spine");
        if let Some(at) = spine
            .and_then(|spine| spine.attribute("toc"))
            .and_then(|id| package.item(id))
        {
            package.ncx = Some(at);
        }
        package.spine = elements(root, "spine", "itemref")
            .filter_map(|item| {
                let at = package.item(item.attribute("idref")?)?;
                let is = |layout| item.has("properties", layout);
                Some(Part {
                    item: at,
                    main: item.attribute("linear") != Some("no"),
                    fixed: if is("rendition:layout-pre-paginated") {
                        Some(true)
                    } else {
                        is("rendition:layout-reflowable").then_some(false)
                    },
                })
            })
            .collect();

        if let Some(metadata) = root.child("metadata") {
            package.read_metadata(metadata, root.attribute("unique-identifier"), base);
        }
        package.info.right_to_left =
            spine.and_then(|spine| spine.attribute("page-progression-direction")) == Some("rtl");
        // The page with the cover, in EPUB 2.
        let guide = elements(root, "guide", "reference")
            .find(|item| item.attribute("type") == Some("cover"))
            .and_then(|item| path::resolve(base, item.attribute("href")?));
        package.covers.extend(guide.map(|(path, _)| path));
        package
    }

    fn item(&self, id: &str) -> Option<usize> {
        self.ids.get(id).copied()
    }

    fn read_metadata(&mut self, metadata: &Element, main: Option<&str>, base: &str) {
        // Old books put these inside another element.
        let all: Vec<_> = metadata.descendants().collect();
        let named = |name| {
            all.iter()
                .copied()
                .filter(move |element| element.name == name)
        };
        // In EPUB 3 a `meta` says something about another element.
        let detail = |element: &Element, property: &str| {
            let id = element.attribute("id")?;
            named("meta")
                .find(|meta| {
                    meta.attribute("property") == Some(property)
                        && meta
                            .attribute("refines")
                            .is_some_and(|about| about.trim_start_matches('#') == id)
                })
                .map(|meta| meta.text().trim().to_owned())
        };
        let value = |property: &str| {
            named("meta")
                .find(|meta| {
                    meta.attribute("property") == Some(property)
                        && meta.attribute("refines").is_none()
                })
                .map(|meta| meta.text().trim().to_owned())
        };

        let titles: Vec<_> = named("title").take(MAX_VALUES).collect();
        self.info.title = titles
            .iter()
            .find(|title| detail(title, "title-type").as_deref() == Some("main"))
            .and_then(|title| clean_text(&title.text()))
            .or_else(|| titles.iter().find_map(|title| clean_text(&title.text())));

        let creators: Vec<_> = named("creator").take(MAX_VALUES).collect();
        let is_author = |creator: &&&Element| {
            let role = creator
                .attribute("role")
                .map(str::to_owned)
                .or_else(|| detail(creator, "role"));
            role.is_none_or(|role| role == "aut")
        };
        let names = |creators: Vec<&&Element>| {
            let mut names: Vec<_> = creators
                .iter()
                .filter_map(|creator| clean_text(&creator.text()))
                .collect();
            names.dedup();
            clean_text(&names.join(", "))
        };
        self.info.author = names(creators.iter().filter(is_author).collect())
            .or_else(|| names(creators.iter().collect()));

        self.info.language = named("language").find_map(|language| clean_text(&language.text()));
        // Before EPUB 3, some books said it as the Kindle ones do.
        let old = |name: &str| {
            let meta = named("meta").find(|meta| meta.attribute("name") == Some(name))?;
            Some(meta.attribute("content")?.trim().to_owned())
        };
        self.info.fixed_layout = value("rendition:layout").as_deref() == Some("pre-paginated")
            || old("fixed-layout").as_deref() == Some("true");
        self.page_size = value("rendition:viewport")
            .and_then(|size| page_size(&size))
            .or_else(|| page_size(&old("original-resolution")?));

        let mut identifiers: Vec<_> = named("identifier").take(MAX_VALUES).collect();
        identifiers.sort_by_key(|identifier| identifier.attribute("id") != main);
        self.identifiers = identifiers
            .iter()
            .map(|identifier| identifier.text().trim().to_owned())
            .collect();

        // EPUB 2 gives the identifier of the picture; some books, its path.
        let cover = named("meta")
            .find(|meta| meta.attribute("name") == Some("cover"))
            .and_then(|meta| meta.attribute("content"));
        if let Some(cover) = cover {
            let path = match self.item(cover) {
                Some(at) => Some(self.items[at].clone()),
                None => path::resolve(base, cover).map(|(path, _)| path),
            };
            self.covers.extend(path);
        }
    }
}

/// The size of a page, as in `width=600, height=800` or `600x800`. Without numbers, as in
/// `width=device-width`, it is not that of a page.
pub(super) fn page_size(text: &str) -> Option<(f32, f32)> {
    let text = text.to_ascii_lowercase();
    let number = |text: &str| {
        let text = text.trim_start_matches(|letter: char| letter.is_whitespace() || letter == '=');
        let end = text.find(|letter: char| !letter.is_ascii_digit() && letter != '.');
        let side: f32 = text[..end.unwrap_or(text.len())].parse().ok()?;
        (1.0..=f32::from(u16::MAX)).contains(&side).then_some(side)
    };
    let after = |name| number(text.split_once(name)?.1);
    match (after("width"), after("height")) {
        (Some(width), Some(height)) => Some((width, height)),
        _ => {
            let (width, height) = text.split_once('x')?;
            Some((number(width)?, number(height)?))
        }
    }
}

fn elements<'a>(root: &'a Element, list: &str, name: &'a str) -> impl Iterator<Item = &'a Element> {
    root.child(list)
        .into_iter()
        .flat_map(Element::children)
        .filter(move |child| child.name == name)
}

/// The contents in the navigation document of EPUB 3.
pub(super) fn read_navigation(xml: &Element, base: &str) -> Vec<Entry> {
    let mut entries = Vec::new();
    let all = || xml.descendants().filter(|element| element.name == "nav");
    if let Some(list) = all()
        .find(|nav| nav.has("type", "toc"))
        .or_else(|| all().next())
        .and_then(|nav| nav.find("ol"))
    {
        read_list(list, 0, base, &mut entries);
    }
    entries
}

fn read_list(list: &Element, level: usize, base: &str, entries: &mut Vec<Entry>) {
    for item in list.children().filter(|child| child.name == "li") {
        let label = item.children().find(|child| child.name != "ol");
        let link = label.and_then(|label| {
            if label.name == "a" {
                Some(label)
            } else {
                label.find("a")
            }
        });
        // Pictures can take the place of the text.
        let title = label.and_then(|label| {
            clean_text(&label.text()).or_else(|| {
                std::iter::once(label)
                    .chain(label.descendants())
                    .find_map(|part| clean_text(part.attribute("alt").or(part.attribute("title"))?))
            })
        });
        let inner = match title {
            Some(title) => {
                let target = link
                    .and_then(|link| link.attribute("href"))
                    .and_then(|href| path::resolve(base, href));
                entries.push(Entry {
                    title,
                    level,
                    target,
                });
                level + 1
            }
            None => level,
        };
        for list in item.children().filter(|child| child.name == "ol") {
            read_list(list, inner, base, entries);
        }
    }
}

/// The contents in the NCX file of EPUB 2.
pub(super) fn read_ncx(xml: &Element, base: &str) -> Vec<Entry> {
    let mut entries = Vec::new();
    if let Some(map) = xml.find("navMap") {
        read_points(map, 0, base, &mut entries);
    }
    entries
}

fn read_points(parent: &Element, level: usize, base: &str, entries: &mut Vec<Entry>) {
    for point in parent.children().filter(|child| child.name == "navPoint") {
        let title = point
            .child("navLabel")
            .and_then(|label| clean_text(&label.text()));
        let inner = match title {
            Some(title) => {
                let target = point
                    .child("content")
                    .and_then(|content| content.attribute("src"))
                    .and_then(|source| path::resolve(base, source));
                entries.push(Entry {
                    title,
                    level,
                    target,
                });
                level + 1
            }
            None => level,
        };
        read_points(point, inner, base, entries);
    }
}

#[cfg(test)]
mod tests {
    use super::page_size;

    #[test]
    fn reads_the_size_of_a_page() {
        for (text, size) in [
            ("width=600, height=837", Some((600.0, 837.0))),
            ("Height = 80.5px;WIDTH=60px", Some((60.0, 80.5))),
            ("1072x1448", Some((1072.0, 1448.0))),
            ("width=device-width, initial-scale=1", None),
            ("width=device-width, height=device-height", None),
            ("width=0, height=9", None),
            ("width=600", None),
            ("", None),
        ] {
            assert_eq!(page_size(text), size, "{text}");
        }
    }
}
