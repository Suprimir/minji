// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! The contents of a PDF and the links of its pages. Nothing here follows a link
//! or runs an action: it only says where they go.

use std::collections::{HashMap, HashSet};

use hayro::{
    hayro_interpret::util::TransformExt,
    hayro_syntax::{
        Pdf,
        object::{self, Array, Dict, MaybeRef, Name, Object, ObjectIdentifier},
        page::Page,
    },
    kurbo::{self, Point},
};

use super::{decode_text, text::Rect};
use crate::clean_text;

const MAX_HEADINGS: usize = 50_000;
const MAX_LEVEL: usize = 64;
const MAX_NAMES: usize = 200_000;
const MAX_LINKS: usize = 20_000;
/// The longest web address, in bytes.
const MAX_ADDRESS: usize = 8192;

/// A place in the document.
#[derive(Clone, Copy, Debug, PartialEq)]
#[non_exhaustive]
pub struct Place {
    /// Counts from zero.
    pub page: usize,
    /// In points from the top left corner of the page as it is seen.
    pub x: f32,
    pub y: f32,
}

/// A line of the contents of the document.
#[derive(Clone, Debug, PartialEq)]
#[non_exhaustive]
pub struct Heading {
    pub title: String,
    /// Zero for the main ones, one for those inside them, and so on.
    pub level: usize,
    /// Nothing if it does not say where it goes, or goes out of the document.
    pub place: Option<Place>,
}

/// A part of a page that goes somewhere when it is pressed.
#[derive(Clone, Debug, PartialEq)]
#[non_exhaustive]
pub struct Link {
    /// More than one if the link continues in another line.
    pub areas: Vec<Rect>,
    pub target: Target,
}

/// Where a link goes.
#[derive(Clone, Debug, PartialEq)]
#[non_exhaustive]
pub enum Target {
    Place(Place),
    /// An `http`, `https` or `mailto` address, as the document has it. Do not open
    /// it without asking: it can be misleading.
    Address(String),
}

/// What is needed to know where a link goes. It is read only once.
pub(super) struct Places {
    pages: HashMap<ObjectIdentifier, usize>,
    names: HashMap<Vec<u8>, Place>,
}

impl Places {
    pub(super) fn new(document: &Pdf) -> Self {
        let pages = document.pages().iter().enumerate();
        let mut places = Self {
            pages: pages
                .filter_map(|(index, page)| Some((page.raw().obj_id()?, index)))
                .collect(),
            names: HashMap::new(),
        };
        let mut names = HashMap::new();
        let Some(catalog) = catalog(document) else {
            return places;
        };
        // Since PDF 1.2 names are in a tree; before, in a dictionary.
        if let Some(old) = catalog.get::<Dict<'_>>(b"Dests") {
            for name in old.keys().take(MAX_NAMES) {
                if let Some(place) = old
                    .get::<Object<'_>>(&*name)
                    .and_then(|object| places.find(document, object))
                {
                    names.insert(name.to_vec(), place);
                }
            }
        }
        let tree = catalog
            .get::<Dict<'_>>(b"Names")
            .and_then(|names| names.get::<Dict<'_>>(b"Dests"));
        let mut waiting: Vec<_> = tree.into_iter().collect();
        let mut seen = HashSet::new();
        while let Some(node) = waiting.pop() {
            if names.len() >= MAX_NAMES || node.obj_id().is_some_and(|id| !seen.insert(id)) {
                continue;
            }
            if let Some(children) = node.get::<Array<'_>>(b"Kids") {
                let room = MAX_NAMES.saturating_sub(waiting.len());
                waiting.extend(children.filter_iter::<Dict<'_>>().take(room));
            }
            let Some(pairs) = node.get::<Array<'_>>(b"Names") else {
                continue;
            };
            let mut pairs = items(document, &pairs);
            while let (Some(name), Some(object)) = (pairs.next(), pairs.next()) {
                if let Some(name) = name.and_then(Object::into_string)
                    && let Some(place) = object.and_then(|object| places.find(document, object))
                {
                    names.insert(name.to_vec(), place);
                }
            }
        }
        places.names = names;
        places
    }

    /// The place that a destination describes: a name, a list with the page and
    /// the position, or a dictionary with that list (ISO 32000-1, 12.3.2).
    fn find(&self, document: &Pdf, destination: Object<'_>) -> Option<Place> {
        let list = match destination {
            Object::Name(name) => return self.names.get(&*name).copied(),
            Object::String(name) => return self.names.get(name.as_bytes()).copied(),
            Object::Dict(dict) => dict.get::<Array<'_>>(b"D")?,
            Object::Array(list) => list,
            _ => return None,
        };
        let page = list.raw_iter().next()?;
        let page = match page.as_obj_ref() {
            Some(id) => *self.pages.get(&id.into())?,
            // Only for other documents, but some use it for their own pages.
            None => usize::try_from(items(document, &list).next()??.into_i32()?).ok()?,
        };
        let target = document.pages().get(page)?;
        let mut rest = items(document, &list).skip(1);
        let kind = rest.next().flatten().and_then(Object::into_name);
        let numbers: Vec<_> = rest
            .take(4)
            .map(|number| number.and_then(Object::into_f32))
            .collect();
        let number = |index: usize| numbers.get(index).copied().flatten().map(f64::from);
        let (left, top) = match kind.as_deref() {
            Some(b"XYZ") => (number(0), number(1)),
            Some(b"FitH" | b"FitBH") => (None, number(0)),
            Some(b"FitV" | b"FitBV") => (number(0), None),
            Some(b"FitR") => (number(0), number(3)),
            _ => (None, None),
        };
        let (x, y) = if left.is_none() && top.is_none() {
            (0.0, 0.0)
        } else {
            let visible = target.intersected_crop_box();
            let corner = Point::new(left.unwrap_or(visible.x0), top.unwrap_or(visible.y1));
            let point = target.initial_transform(true).to_kurbo() * corner;
            let (width, height) = target.render_dimensions();
            (
                (point.x as f32).clamp(0.0, width),
                (point.y as f32).clamp(0.0, height),
            )
        };
        Some(Place { page, x, y })
    }

    /// Where a heading or a link goes.
    fn target(&self, document: &Pdf, item: &Dict<'_>) -> Option<Target> {
        if let Some(destination) = item.get::<Object<'_>>(b"Dest") {
            return self.find(document, destination).map(Target::Place);
        }
        let action = item.get::<Dict<'_>>(b"A")?;
        match action.get::<Name<'_>>(b"S").as_deref()? {
            b"GoTo" => {
                let destination = action.get::<Object<'_>>(b"D")?;
                self.find(document, destination).map(Target::Place)
            }
            b"URI" => {
                let address = action.get::<object::String<'_>>(b"URI")?;
                address_of(address.as_bytes()).map(Target::Address)
            }
            // The others open files, run programs or change the document.
            _ => None,
        }
    }
}

/// Every item of a list, with nothing in the place of those that cannot be read.
/// The iterator of hayro stops at the first of them.
fn items<'a>(
    document: &'a Pdf,
    list: &Array<'a>,
) -> impl Iterator<Item = Option<Object<'a>>> + use<'a> {
    list.raw_iter().map(|item| match item {
        MaybeRef::Ref(id) => document.xref().get(id.into()),
        MaybeRef::NotRef(object) => Some(object),
    })
}

fn catalog(document: &Pdf) -> Option<Dict<'_>> {
    document.xref().get(document.xref().root_id())
}

/// An address that a browser or a mail program could open.
fn address_of(bytes: &[u8]) -> Option<String> {
    let address = str::from_utf8(bytes).ok()?.trim();
    let (scheme, _) = address.split_once(':')?;
    let known = ["http", "https", "mailto"]
        .iter()
        .any(|known| scheme.eq_ignore_ascii_case(known));
    let clean = !address.chars().any(|c| c.is_control() || c.is_whitespace());
    (known && clean && address.len() <= MAX_ADDRESS).then(|| address.to_owned())
}

/// The contents of the document, in order.
pub(super) fn contents(document: &Pdf, places: &Places) -> Vec<Heading> {
    let mut headings = Vec::new();
    let first = catalog(document)
        .and_then(|catalog| catalog.get::<Dict<'_>>(b"Outlines"))
        .and_then(|outlines| outlines.get::<Dict<'_>>(b"First"));
    let mut waiting: Vec<_> = first.into_iter().map(|first| (first, 0)).collect();
    // Damaged documents can have a heading inside itself.
    let mut seen = HashSet::new();
    while let Some((item, level)) = waiting.pop() {
        if item.obj_id().is_some_and(|id| !seen.insert(id)) {
            continue;
        }
        if headings.len() >= MAX_HEADINGS {
            break;
        }
        if let Some(next) = item.get::<Dict<'_>>(b"Next") {
            waiting.push((next, level));
        }
        if level < MAX_LEVEL
            && let Some(first) = item.get::<Dict<'_>>(b"First")
        {
            waiting.push((first, level + 1));
        }
        let title = item.get::<object::String<'_>>(b"Title");
        let Some(title) = title.and_then(|title| clean_text(&decode_text(title.as_bytes()))) else {
            continue;
        };
        let place = match places.target(document, &item) {
            Some(Target::Place(place)) => Some(place),
            _ => None,
        };
        headings.push(Heading {
            title,
            level,
            place,
        });
    }
    headings
}

/// The links of a page. If two are in the same place, the last one is on top.
pub(super) fn links(document: &Pdf, places: &Places, page: &Page<'_>) -> Vec<Link> {
    const HIDDEN: i32 = 1 << 1;
    const NO_VIEW: i32 = 1 << 5;
    let Some(annotations) = page.raw().get::<Array<'_>>(b"Annots") else {
        return Vec::new();
    };
    annotations
        .filter_iter::<Dict<'_>>()
        .filter(|item| item.get::<Name<'_>>(b"Subtype").as_deref() == Some(b"Link"))
        .filter(|item| item.get::<i32>(b"F").unwrap_or(0) & (HIDDEN | NO_VIEW) == 0)
        .filter_map(|item| {
            let areas = areas(page, &item);
            if areas.is_empty() {
                return None;
            }
            let target = places.target(document, &item)?;
            Some(Link { areas, target })
        })
        .take(MAX_LINKS)
        .collect()
}

fn areas(page: &Page<'_>, link: &Dict<'_>) -> Vec<Rect> {
    let numbers = |key: &[u8]| -> Vec<f64> {
        let list = link.get::<Array<'_>>(key);
        list.map_or_else(Vec::new, |list| {
            list.filter_iter::<f64>().take(8 * 1000).collect()
        })
    };
    let around = |points: &[f64]| {
        let mut points = points.as_chunks().0.iter().map(|&[x, y]| Point::new(x, y));
        let first = points.next().unwrap_or_default();
        points.fold(kurbo::Rect::from_points(first, first), |area, point| {
            area.union_pt(point)
        })
    };
    let rect = numbers(b"Rect");
    if rect.len() != 4 {
        return Vec::new();
    }
    let whole = around(&rect);
    // Four corners for each line of the link, valid only if they are inside.
    let corners = numbers(b"QuadPoints");
    let mut parts: Vec<_> = corners
        .as_chunks::<8>()
        .0
        .iter()
        .map(|part| around(part))
        .collect();
    let limit = whole.inflate(1.0, 1.0);
    if parts.is_empty() || parts.iter().any(|part| part.union(limit) != limit) {
        parts = vec![whole];
    }
    let (width, height) = page.render_dimensions();
    let visible = kurbo::Rect::new(0.0, 0.0, f64::from(width), f64::from(height));
    let transform = page.initial_transform(true).to_kurbo();
    parts
        .into_iter()
        .map(|part| transform.transform_rect_bbox(part).intersect(visible))
        .filter(|part| part.width() > 0.0 && part.height() > 0.0)
        .map(|part| Rect {
            left: part.x0 as f32,
            top: part.y0 as f32,
            right: part.x1 as f32,
            bottom: part.y1 as f32,
        })
        .collect()
}
