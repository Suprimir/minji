// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

use std::{
    collections::HashMap,
    fmt::Write,
    panic::{AssertUnwindSafe, catch_unwind},
    sync::{Arc, Mutex, PoisonError},
};

use anyrender::{PaintScene, render_to_buffer};
use anyrender_vello_cpu::VelloCpuImageRenderer;
use blitz_dom::{
    Attribute, BaseDocument, DocumentConfig, NodeId, QualName, local_name, ns, util::Color,
};
use blitz_html::HtmlDocument;
use blitz_traits::{
    net::{Bytes, NetHandler, NetProvider, Request, Url},
    shell::{ColorScheme, Viewport},
};

use super::{
    initials,
    pages::{self, Breaks, Page},
};
use crate::{Error, Image, image::MAX_PIXELS, xml};

/// The address that stands for the root of the book.
const ROOT: &str = "epub://book/";
/// Without this name, the elements of an XML file mean nothing.
const XHTML: &str = "http://www.w3.org/1999/xhtml";
/// The space above and below the text, in CSS pixels.
const EDGE: f32 = 18.0;
/// A style sheet can ask for others, and those for fonts and pictures.
const MAX_ROUNDS: usize = 20;
const MAX_FILES: usize = 5000;
/// Everything that a chapter uses, together.
const MAX_BYTES: usize = 256 << 20;

/// The space and the letters to show a chapter with. Sizes are in CSS pixels.
#[derive(Clone, Debug, PartialEq)]
pub struct EpubLayout {
    pub width: f32,
    /// How much is seen at once. Pictures are never higher.
    pub height: f32,
    /// The space at the left and at the right.
    pub margin: f32,
    /// Pixels of the image for each CSS pixel, as in screens of high density.
    pub scale: f32,
    pub style: EpubStyle,
}

/// Who chooses the look of the text.
#[derive(Clone, Debug, PartialEq)]
#[non_exhaustive]
pub enum EpubStyle {
    /// The design of the book. Text without a size of its own has this one.
    Book { font_size: f32 },
    /// The same letter and colors in every book.
    Reader(ReaderStyle),
}

/// The letter and the colors that the reader prefers.
#[derive(Clone, Debug, PartialEq)]
pub struct ReaderStyle {
    pub font_size: f32,
    /// Without serifs, the small strokes at the ends of the letters.
    pub sans_serif: bool,
    /// The height of each line, as times the size of the letter.
    pub line_height: f32,
    /// Extra space between letters, as times their size.
    pub letter_spacing: f32,
    /// Red, green and blue.
    pub paper: [u8; 3],
    pub ink: [u8; 3],
}

impl Default for EpubLayout {
    fn default() -> Self {
        Self {
            width: 800.0,
            height: 1000.0,
            margin: 40.0,
            scale: 1.0,
            style: EpubStyle::default(),
        }
    }
}

impl Default for EpubStyle {
    fn default() -> Self {
        Self::Reader(ReaderStyle::default())
    }
}

impl Default for ReaderStyle {
    fn default() -> Self {
        Self {
            font_size: 20.0,
            sans_serif: false,
            line_height: 1.5,
            letter_spacing: 0.0,
            paper: [255, 255, 255],
            ink: [0, 0, 0],
        }
    }
}

impl EpubLayout {
    fn check(&self) -> Result<(), Error> {
        let mut values = vec![self.width, self.height, self.margin, self.scale];
        match &self.style {
            EpubStyle::Book { font_size } => values.push(*font_size),
            EpubStyle::Reader(style) => {
                values.extend([style.font_size, style.line_height, style.letter_spacing]);
            }
        }
        let fits = |side: f32| (1.0..=f32::from(u16::MAX)).contains(&(side * self.scale));
        if values
            .iter()
            .all(|value| value.is_finite() && *value >= 0.0)
            && fits(self.width)
            && fits(self.height)
            && self.margin * 2.0 < self.width
        {
            Ok(())
        } else {
            Err(Error::InvalidLayout)
        }
    }

    fn viewport(&self) -> Viewport {
        let pixels = |side: f32| (side * self.scale).round() as u32;
        let (width, height) = (pixels(self.width), pixels(self.height));
        Viewport::new(width, height, self.scale, ColorScheme::Light)
    }

    fn paper(&self) -> [u8; 3] {
        match &self.style {
            EpubStyle::Book { .. } => [255, 255, 255],
            EpubStyle::Reader(style) => style.paper,
        }
    }

    /// The rules that go after those of the book.
    fn css(&self) -> String {
        let mut css = format!(
            "body{{box-sizing:border-box!important;margin:0!important;\
             padding:{EDGE}px {}px!important}}\
             img,svg{{max-width:100%!important;max-height:{}px!important;object-fit:contain}}",
            self.margin,
            (self.height - 2.0 * EDGE - 4.0).max(1.0),
        );
        match &self.style {
            EpubStyle::Book { font_size } => {
                let _ = write!(css, ":root{{font-size:{font_size}px}}");
            }
            EpubStyle::Reader(style) => {
                let color = |[red, green, blue]: [u8; 3]| format!("rgb({red},{green},{blue})");
                let _ = write!(
                    css,
                    "html{{font-size:{size}px!important;background:{paper}!important}}\
                     body,p,li,dd,dt,div,blockquote{{font-size:1rem!important}}\
                     body,body *:not(svg *){{font-family:{font}!important;\
                     line-height:{line}!important;letter-spacing:{spacing}em!important;\
                     color:{ink}!important;background-color:transparent!important}}\
                     a[href]{{text-decoration:underline!important}}",
                    size = style.font_size,
                    paper = color(style.paper),
                    ink = color(style.ink),
                    font = if style.sans_serif {
                        "sans-serif"
                    } else {
                        "serif"
                    },
                    line = style.line_height,
                    spacing = style.letter_spacing,
                );
            }
        }
        css
    }
}

/// A chapter ready to be drawn, in pages or as one long strip.
pub struct EpubChapter {
    document: HtmlDocument,
    layout: EpubLayout,
    /// The element with our own rules.
    style: NodeId,
    /// The rules for the first letters, which do not change.
    initials: String,
    breaks: HashMap<NodeId, Breaks>,
    pages: Vec<Page>,
}

/// The files that Blitz asks for wait here, because the book can only be read from
/// outside. It never has access to the network nor to other files.
#[derive(Default)]
struct Requests(Mutex<Vec<(Request, Box<dyn NetHandler>)>>);

impl NetProvider for Requests {
    fn fetch(&self, _document: usize, request: Request, handler: Box<dyn NetHandler>) {
        let mut waiting = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        waiting.push((request, handler));
    }
}

impl Requests {
    fn take(&self) -> Vec<(Request, Box<dyn NetHandler>)> {
        std::mem::take(&mut self.0.lock().unwrap_or_else(PoisonError::into_inner))
    }
}

impl EpubChapter {
    /// `read` gives the content of a file from its path inside the book.
    pub(super) fn new(
        path: &str,
        bytes: &[u8],
        layout: &EpubLayout,
        read: impl FnMut(&str) -> Result<Vec<u8>, Error>,
    ) -> Result<Self, Error> {
        layout.check()?;
        guard(|| Self::load(path, bytes, layout, read))
    }

    fn load(
        path: &str,
        bytes: &[u8],
        layout: &EpubLayout,
        mut read: impl FnMut(&str) -> Result<Vec<u8>, Error>,
    ) -> Result<Self, Error> {
        let lower = path.to_lowercase();
        let is_picture = [".svg", ".png", ".jpg", ".jpeg", ".gif", ".webp"]
            .iter()
            .any(|end| lower.ends_with(end));
        let address = format!("{ROOT}{}", encode(path));
        let text = if is_picture {
            format!("<html><body><img src=\"{address}\"></body></html>")
        } else {
            xml::decode(bytes)
        };
        let requests = Arc::new(Requests::default());
        let config = DocumentConfig {
            base_url: Some(address.clone()),
            net_provider: Some(requests.clone()),
            viewport: Some(layout.viewport()),
            ..Default::default()
        };
        // Damaged books are read as browsers do with pages of the web.
        let is_xml = text.contains(XHTML) && xml::is_well_formed(&text);
        let mut document = if is_xml {
            HtmlDocument::from_xml(&text, config)
        } else {
            HtmlDocument::from_html(&text, config)
        };

        let unused = alternate_styles(&document, &address);
        let style = add_style(&mut document)?;
        let mut styles = own_styles(&document);
        let mut chapter = Self {
            document,
            layout: layout.clone(),
            style,
            initials: String::new(),
            breaks: HashMap::new(),
            pages: Vec::new(),
        };
        let (mut files, mut size) = (0, 0);
        let mut is_placed = false;
        for _ in 0..MAX_ROUNDS {
            chapter.document.handle_messages();
            let mut waiting = requests.take();
            // Placing the text is the slowest part, so the style sheets go first.
            if waiting.is_empty() {
                if is_placed {
                    chapter.document.resolve_at_time_origin();
                } else {
                    if styles.iter().any(|style| style.contains(":first-letter")) {
                        chapter.initials = initials::separate(&mut chapter.document, &styles);
                    }
                    chapter.breaks = pages::find_breaks(&chapter.document, &styles);
                    chapter.arrange();
                    is_placed = true;
                }
                waiting = requests.take();
                if waiting.is_empty() {
                    break;
                }
            }
            for (request, handler) in waiting {
                files += 1;
                let address = request.url.to_string();
                let is_style = request.headers.contains_key("accept");
                let content = if is_style && unused.contains(&request.url) {
                    None
                } else {
                    open(&address, &mut read)
                };
                match content {
                    Some(bytes) if files <= MAX_FILES && size + bytes.len() <= MAX_BYTES => {
                        size += bytes.len();
                        if is_style {
                            styles.push(xml::decode(&bytes));
                        }
                        handler.bytes(address, Bytes::from(bytes));
                    }
                    _ => handler.error(address, "not available".into()),
                }
            }
        }
        chapter.cut();
        Ok(chapter)
    }

    /// Applies our rules and places everything.
    fn arrange(&mut self) {
        let css = format!("{}\n{}", self.initials, self.layout.css());
        self.document.set_viewport(self.layout.viewport());
        let text = self.document.mutate().last_child_id(self.style);
        if let Some(text) = text {
            self.document.mutate().set_node_text(text, &css);
        }
        self.document.upsert_stylesheet_for_node(self.style);
        self.document.resolve_at_time_origin();
    }

    fn cut(&mut self) {
        let height = (self.layout.height - 2.0 * EDGE).max(1.0);
        self.pages = pages::cut(&self.document, &self.breaks, EDGE, height, EDGE);
    }

    pub fn layout(&self) -> &EpubLayout {
        &self.layout
    }

    /// Places the same chapter again, which takes much less than opening it.
    pub fn set_layout(&mut self, layout: &EpubLayout) -> Result<(), Error> {
        layout.check()?;
        self.layout = layout.clone();
        guard(|| {
            self.arrange();
            self.cut();
            Ok(())
        })
    }

    /// The height of the whole strip, in CSS pixels.
    pub fn height(&self) -> f32 {
        let root = self.document.try_root_element();
        let height = root.map_or(0.0, |root| root.final_layout().size.height);
        // Some books say that the page is as high as the screen, and then go on.
        self.pages
            .last()
            .map_or(height, |page| height.max(page.bottom + EDGE))
    }

    /// At least one, even if the chapter is empty.
    pub fn page_count(&self) -> usize {
        self.pages.len()
    }

    /// Where a page starts in the strip, in CSS pixels.
    pub fn page_top(&self, page: usize) -> Option<f32> {
        self.pages.get(page).map(|page| page.top)
    }

    /// The page with what is at a place of the strip.
    pub fn page_at(&self, top: f32) -> usize {
        let next = self.pages.partition_point(|page| page.top <= top);
        next.saturating_sub(1)
    }

    /// Draws a page, with the size of the layout.
    pub fn draw_page(&mut self, page: usize) -> Result<Image, Error> {
        let page = *self.pages.get(page).ok_or(Error::PageNotFound)?;
        let (width, height) = self.layout.viewport().window_size;
        let scale = self.layout.scale;
        let edge = (EDGE * scale).round();
        let top = (page.top * scale).round();
        let mut rgba = self.paint(top - edge, width, height)?;
        // The space around the page must not show the end of others.
        let end = (page.bottom * scale).ceil() - top + edge;
        let paper = self.paint((self.height() * scale).ceil(), 1, 1)?;
        let row = width as usize * 4;
        let from = (edge as usize * row).min(rgba.len());
        let to = (end.max(0.0) as usize * row).clamp(from, rgba.len());
        for part in [0..from, to..rgba.len()] {
            for pixel in rgba[part].as_chunks_mut::<4>().0 {
                pixel.copy_from_slice(&paper);
            }
        }
        Ok(Image::from_rgba(width, height, rgba))
    }

    /// Draws a part of the strip, for continuous reading. The width is that of the
    /// layout, and `height` is in CSS pixels.
    pub fn draw(&mut self, top: f32, height: f32) -> Result<Image, Error> {
        let scale = self.layout.scale;
        let (width, _) = self.layout.viewport().window_size;
        let height = (height * scale).round();
        if !top.is_finite() || !(1.0..=f32::from(u16::MAX)).contains(&height) {
            return Err(Error::InvalidLayout);
        }
        let height = height as u32;
        let rgba = self.paint((top * scale).round(), width, height)?;
        Ok(Image::from_rgba(width, height, rgba))
    }

    /// The strip from `top`, with everything in pixels of the image.
    fn paint(&mut self, top: f32, width: u32, height: u32) -> Result<Vec<u8>, Error> {
        if u64::from(width) * u64::from(height) > MAX_PIXELS {
            return Err(Error::TooLarge);
        }
        let [red, green, blue] = self.layout.paper();
        let scale = f64::from(self.layout.scale);
        guard(|| {
            let document: &mut BaseDocument = &mut self.document;
            document.set_viewport_scroll(blitz_dom::Point {
                x: 0.0,
                y: f64::from(top) / scale,
            });
            Ok(render_to_buffer::<VelloCpuImageRenderer, _>(
                |scene| {
                    let page = kurbo::Rect::new(0.0, 0.0, f64::from(width), f64::from(height));
                    let paper = Color::from_rgb8(red, green, blue);
                    scene.fill(
                        peniko::Fill::NonZero,
                        kurbo::Affine::IDENTITY,
                        paper,
                        None,
                        &page,
                        anyrender::AntiAliasing::default(),
                    );
                    blitz_paint::paint_scene(scene, document, 1.0, width, height, 0, 0);
                },
                width,
                height,
            ))
        })
    }
}

/// The style sheets written inside the chapter.
fn own_styles(document: &BaseDocument) -> Vec<String> {
    let styles = document.query_selector_all("style").unwrap_or_default();
    styles
        .iter()
        .filter_map(|&style| Some(document.get_node(style)?.text_content()))
        .collect()
}

/// Styles to choose from, such as one for the night. Blitz would use them all.
fn alternate_styles(document: &BaseDocument, address: &str) -> Vec<Url> {
    let Ok(address) = Url::parse(address) else {
        return Vec::new();
    };
    let links = document.query_selector_all("link[rel~=alternate i]");
    links
        .unwrap_or_default()
        .iter()
        .filter_map(|&link| {
            let link = document.get_node(link)?.element_data()?;
            address.join(link.attr(local_name!("href"))?).ok()
        })
        .collect()
}

/// Adds an empty style sheet at the end of the others.
fn add_style(document: &mut BaseDocument) -> Result<NodeId, Error> {
    let place = ["head", "body", "html"]
        .iter()
        .find_map(|name| document.query_selector(name).ok().flatten())
        .ok_or_else(|| Error::Damaged("the chapter has no content".into()))?;
    let mut mutator = document.mutate();
    let name = QualName::new(None, ns!(html), local_name!("style"));
    let style = mutator.create_element(name, Vec::<Attribute>::new());
    let text = mutator.create_text_node(" ");
    mutator.append_children(style, &[text]);
    mutator.append_children(place, &[style]);
    Ok(style)
}

fn open(address: &str, read: &mut impl FnMut(&str) -> Result<Vec<u8>, Error>) -> Option<Vec<u8>> {
    if address.starts_with("data:") {
        let data = data_url::DataUrl::process(address).ok()?;
        return Some(data.decode_to_vec().ok()?.0);
    }
    let (path, _) = super::path::resolve("", address.strip_prefix(ROOT)?)?;
    let lower = path.to_lowercase();
    // Pages inside other pages could never end.
    if [".xhtml", ".html", ".htm"]
        .iter()
        .any(|end| lower.ends_with(end))
    {
        return None;
    }
    read(&path).ok()
}

/// Writes a path as part of an address.
fn encode(path: &str) -> String {
    let mut output = String::with_capacity(path.len());
    for byte in path.bytes() {
        if byte.is_ascii_alphanumeric() || b"/-._~".contains(&byte) {
            output.push(char::from(byte));
        } else {
            let _ = write!(output, "%{byte:02X}");
        }
    }
    output
}

/// Turns a panic into an error: Blitz can have one with a damaged chapter.
fn guard<T>(work: impl FnOnce() -> Result<T, Error>) -> Result<T, Error> {
    catch_unwind(AssertUnwindSafe(work))
        .unwrap_or_else(|_| Err(Error::Damaged("the chapter could not be processed".into())))
}
